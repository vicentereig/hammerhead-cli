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
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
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

    pub fn logout(&self) -> Result<()> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    async fn exchange(
        &self,
        credentials: Credentials,
        fields: &[(&str, &str)],
        previous: Option<String>,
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
        let session = Session {
            credentials,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token.filter(|s| !s.is_empty()).or(previous),
            expires_at: now().saturating_add(tokens.expires_in),
        };
        self.entry
            .set_password(&serde_json::to_string(&session)?)
            .context("Could not save credentials in Keychain")?;
        Ok(session)
    }

    pub(crate) async fn refresh(&self, session: Session) -> Result<Session> {
        let token = session
            .refresh_token
            .context("No refresh token. Run hammerhead auth login")?;
        self.exchange(
            session.credentials,
            &[("grant_type", "refresh_token"), ("refresh_token", &token)],
            Some(token.clone()),
        )
        .await
    }

    pub async fn login(
        &self,
        credentials: Credentials,
        port: u16,
        open: impl FnOnce(Url),
    ) -> Result<()> {
        ensure!(
            !credentials.client_id.is_empty() && !credentials.client_secret.is_empty(),
            "Missing API client ID or secret"
        );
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
            ("scope", "activity:read route:read"),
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
        self.exchange(
            credentials,
            &[
                ("grant_type", "authorization_code"),
                ("redirect_uri", &redirect),
                ("code", &code),
            ],
            None,
        )
        .await?;
        Ok(())
    }
}
