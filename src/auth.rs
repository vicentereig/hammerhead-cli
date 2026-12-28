use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::Query,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use rand::distr::{Alphanumeric, SampleString};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

use crate::Dashboard;

const READ_SCOPES: [&str; 2] = ["activity:read", "route:read"];

#[derive(Serialize, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Session {
    credentials: Credentials,
    pub access_token: String,
    refresh_token: Option<String>,
    expires_at: u64,
    #[serde(default)]
    scopes: Scopes,
}

#[derive(Default, Serialize, Deserialize)]
enum Scopes {
    #[default]
    Unknown,
    Requested(String),
    Granted(String),
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Session {
    pub(crate) fn require_scope(&self, scope: &str) -> Result<()> {
        let allowed = match &self.scopes {
            Scopes::Granted(value) | Scopes::Requested(value) => {
                value.split_ascii_whitespace().any(|s| s == scope)
            }
            // Older versions only requested the two default read scopes.
            Scopes::Unknown => READ_SCOPES.contains(&scope),
        };
        ensure!(
            allowed,
            "Missing {scope} permission. Run hammerhead auth login{} and approve it in the browser",
            if scope.ends_with(":write") {
                format!(" --scope {scope}")
            } else {
                String::new()
            }
        );
        Ok(())
    }

    pub fn needs_refresh(&self) -> bool {
        self.expires_at <= now() + 60
    }
}

impl Dashboard {
    pub(crate) fn session(&self) -> Result<Option<Session>> {
        match self.entry.get_password() {
            Ok(raw) => Ok(Some(
                serde_json::from_str(&raw)
                    .context("Unreadable session. Run hammerhead auth login")?,
            )),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub fn status(&self) -> Result<&'static str> {
        Ok(match self.session()? {
            None => "Signed out",
            Some(s) if !s.needs_refresh() => "Signed in locally",
            Some(s) if s.refresh_token.is_some() => "Refresh due on next request",
            Some(_) => "Session expiring or expired. Run hammerhead auth login",
        })
    }

    pub fn saved_credentials(&self) -> Result<Credentials> {
        Ok(self
            .session()?
            .context("Signed out. Run hammerhead auth login")?
            .credentials)
    }

    pub fn scope_status(&self) -> Result<String> {
        Ok(match self.session()?.map(|s| s.scopes) {
            None => "Signed out".into(),
            Some(Scopes::Unknown) => "Scopes unknown (legacy session)".into(),
            Some(Scopes::Requested(value)) => format!("Scopes requested (unconfirmed): {value}"),
            Some(Scopes::Granted(value)) => format!("Scopes granted: {value}"),
        })
    }

    pub fn logout(&self) -> Result<()> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Unlink the account and remove its imported routes and workouts on Hammerhead.
    pub async fn deauthorize(&self) -> Result<()> {
        let mut session = self
            .session()?
            .context("Signed out. Run hammerhead auth login")?;
        if session.needs_refresh() {
            session = self.refresh(session).await?;
        }
        let response = self
            .http
            .post(format!("{}/auth/oauth/deauthorize", self.base))
            .form(&[
                ("client_id", &session.credentials.client_id),
                ("client_secret", &session.credentials.client_secret),
                ("token", &session.access_token),
            ])
            .send()
            .await?;
        ensure!(
            response.status().is_success(),
            "Deauthorization failed ({})",
            response.status()
        );
        self.logout()
            .context("Account unlinked but could not clear Keychain. Run hammerhead auth logout")
    }

    async fn exchange(
        &self,
        credentials: Credentials,
        fields: &[(&str, &str)],
        previous: Option<&str>,
        scopes: Scopes,
    ) -> Result<Session> {
        let mut form = fields.to_vec();
        form.push(("client_id", &credentials.client_id));
        form.push(("client_secret", &credentials.client_secret));
        let response = self
            .http
            .post(format!("{}/auth/oauth/token", self.base))
            .form(&form)
            .send()
            .await?;
        let status = response.status();
        if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            response.error_for_status_ref()?;
        }
        ensure!(
            status.is_success(),
            "OAuth exchange failed ({status}). Check the client credentials and registered redirect URI, then run hammerhead auth login"
        );
        let tokens: Tokens = response
            .json()
            .await
            .context("Invalid OAuth token response")?;
        ensure!(
            !tokens.access_token.is_empty() && tokens.expires_in > 0,
            "Invalid access token or lifetime"
        );
        Ok(Session {
            credentials,
            access_token: tokens.access_token,
            refresh_token: tokens
                .refresh_token
                .filter(|s| !s.is_empty())
                .or_else(|| previous.map(str::to_owned)),
            expires_at: now().saturating_add(tokens.expires_in),
            scopes: tokens.scope.map(Scopes::Granted).unwrap_or(scopes),
        })
    }

    fn save_session(&self, session: &Session) -> Result<()> {
        self.entry
            .set_password(&serde_json::to_string(session)?)
            .context("Could not save credentials in Keychain")
    }

    pub(crate) async fn refresh(&self, session: Session) -> Result<Session> {
        let token = session
            .refresh_token
            .context("No refresh token. Run hammerhead auth login")?;
        let refreshed = self
            .exchange(
                session.credentials,
                &[("grant_type", "refresh_token"), ("refresh_token", &token)],
                Some(&token),
                session.scopes,
            )
            .await?;
        self.save_session(&refreshed)?;
        Ok(refreshed)
    }

    pub async fn login(
        &self,
        credentials: Credentials,
        port: u16,
        open: impl FnOnce(Url),
    ) -> Result<()> {
        self.login_with_scopes(credentials, port, &[], open).await
    }

    pub async fn login_with_scopes(
        &self,
        credentials: Credentials,
        port: u16,
        scopes: &[String],
        open: impl FnOnce(Url),
    ) -> Result<()> {
        ensure!(
            !credentials.client_id.is_empty() && !credentials.client_secret.is_empty(),
            "Missing API client ID or secret"
        );
        let mut requested = READ_SCOPES.to_vec();
        for scope in scopes {
            if !requested.contains(&scope.as_str()) {
                ensure!(
                    matches!(
                        scope.as_str(),
                        "route:write" | "workout:write" | "metrics:write"
                    ),
                    "Unsupported Hammerhead scope: {scope}"
                );
                requested.push(scope);
            }
        }
        let requested = requested.join(" ");
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .context("Cannot listen for OAuth on loopback. Check that the port is free")?;
        let host = listener.local_addr()?.to_string();
        let redirect = format!("http://{host}/callback");
        let state = Alphanumeric.sample_string(&mut rand::rng(), 48);
        let mut url = Url::parse(&format!("{}/auth/oauth/authorize", self.base))?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &credentials.client_id),
            ("redirect_uri", &redirect),
            ("scope", &requested),
            ("state", &state),
        ]);

        let (tx, mut rx) = mpsc::channel(1);
        let callback = move |headers: HeaderMap, Query(query): Query<Callback>| {
            let valid =
                headers.get("host").is_some_and(|v| v == host.as_str()) && query.state == state;
            let tx = tx.clone();
            async move {
                let headers = [
                    ("cache-control", "no-store"),
                    ("referrer-policy", "no-referrer"),
                ];
                if !valid {
                    return (
                        StatusCode::BAD_REQUEST,
                        headers,
                        "Invalid callback. Return to the original login.",
                    );
                }
                let result = match (query.code, query.error) {
                    (Some(code), None) if !code.is_empty() => Ok(code),
                    (None, Some(_)) => Err(anyhow::anyhow!(
                        "Hammerhead authorization denied or cancelled"
                    )),
                    _ => {
                        return (
                            StatusCode::BAD_REQUEST,
                            headers,
                            "Invalid authorization response.",
                        );
                    }
                };
                let _ = tx.try_send(result);
                (
                    StatusCode::OK,
                    headers,
                    "Return to the terminal to check the login result.",
                )
            }
        };
        let app = Router::new().route("/callback", get(callback));
        open(url);
        let code = timeout(Duration::from_secs(180), async {
            let (done, answer) = tokio::sync::oneshot::channel();
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = done.send(rx.recv().await);
                })
                .await?;
            answer.await?.context("Callback server stopped")?
        })
        .await
        .context("Login timed out. Run hammerhead auth login again")??;
        let session = self
            .exchange(
                credentials,
                &[
                    ("grant_type", "authorization_code"),
                    ("redirect_uri", &redirect),
                    ("code", &code),
                ],
                None,
                Scopes::Requested(requested),
            )
            .await?;
        for scope in scopes.iter().filter(|s| s.ends_with(":write")) {
            session.require_scope(scope)?;
        }
        self.save_session(&session)
    }
}
