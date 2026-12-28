pub mod activities;
mod auth;
pub mod webhooks;
mod writes;
pub use auth::Credentials;

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, StatusCode, redirect};
use serde_json::Value;
use std::{io::Write, path::Path, time::Duration};

pub struct Dashboard {
    http: Client,
    base: String,
    entry: keyring::Entry,
}

impl Dashboard {
    pub fn new(base: String, entry: keyring::Entry) -> Result<Self> {
        let http = Client::builder()
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("hammerhead-cli/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { http, base, entry })
    }

    async fn read(&self, path: &str) -> Result<Response> {
        let scope = if path.starts_with("routes?") {
            "route:read"
        } else {
            "activity:read"
        };
        self.authorized(scope, || self.http.get(format!("{}/api/{path}", self.base)))
            .await
    }

    // Only retry an explicit authentication rejection. A lost response could
    // mean that a route was created even though the client never received an ID.
    async fn authorized(
        &self,
        scope: &str,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<Response> {
        let mut session = self
            .session()?
            .context("Signed out. Run hammerhead auth login")?;
        session.require_scope(scope)?;
        let refreshing = session.needs_refresh();
        if refreshing {
            session = self.refresh(session).await?;
            session.require_scope(scope)?;
        }
        let fetch = |token: &str| build().bearer_auth(token).send();
        let mut response = fetch(&session.access_token).await?;
        if response.status() == StatusCode::UNAUTHORIZED && !refreshing {
            session = self.refresh(session).await?;
            session.require_scope(scope)?;
            response = fetch(&session.access_token).await?;
        }
        match response.status() {
            StatusCode::UNAUTHORIZED => bail!("Session rejected. Run hammerhead auth login"),
            StatusCode::FORBIDDEN if scope.ends_with(":write") => {
                bail!(
                    "Access denied. Check client permissions and run hammerhead auth login --reuse-client --scope {scope}"
                )
            }
            StatusCode::FORBIDDEN => {
                bail!("Access denied. Check the permissions granted during hammerhead auth login")
            }
            status if status.is_client_error() || status.is_server_error() => {
                Ok(response.error_for_status()?)
            }
            status if !status.is_success() => bail!("Hammerhead API returned {status}"),
            _ => Ok(response),
        }
    }

    pub async fn list(&self, resource: &str, page: u32, per_page: u8) -> Result<Value> {
        ensure!(
            matches!(resource, "activities" | "routes"),
            "Invalid resource"
        );
        let path = format!("{resource}?page={page}&perPage={per_page}");
        Ok(self.read(&path).await?.json().await?)
    }

    pub async fn list_activities(
        &self,
        page: u32,
        per_page: u8,
        start_date: Option<&str>,
    ) -> Result<Value> {
        let Some(date) = start_date else {
            return self.list("activities", page, per_page).await;
        };
        validate_date(date)?;
        let path = format!("activities?page={page}&perPage={per_page}&startDate={date}");
        Ok(self.read(&path).await?.json().await?)
    }

    pub async fn activity(&self, id: &str) -> Result<Value> {
        validate_id(id)?;
        Ok(self.read(&format!("activities/{id}")).await?.json().await?)
    }

    pub async fn download(&self, id: &str, output: &Path) -> Result<()> {
        validate_id(id)?;
        ensure!(!output.try_exists()?, "Output already exists");
        let mut response = self.read(&format!("activities/{id}/file")).await?;
        let mut file = tempfile::NamedTempFile::new_in(output.parent().unwrap_or(Path::new(".")))?;
        while let Some(chunk) = response.chunk().await? {
            file.write_all(&chunk)?;
        }
        validate_fit(file.as_file_mut()).context(InvalidFit)?;
        file.persist_noclobber(output)?;
        Ok(())
    }
}

fn validate_date(date: &str) -> Result<()> {
    ensure!(
        date.len() == 10
            && date
                .parse::<chrono::NaiveDate>()
                .is_ok_and(|d| d.to_string() == date),
        "Expected a calendar date in YYYY-MM-DD format"
    );
    Ok(())
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !matches!(id, "" | "." | "..")
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Invalid resource ID"
    );
    Ok(())
}

#[derive(Debug)]
struct InvalidFit;

impl std::fmt::Display for InvalidFit {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Invalid FIT download")
    }
}

// Each member of a chained FIT file declares its data length excluding header and trailing CRC.
fn validate_fit(file: &mut std::fs::File) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let size = file.metadata()?.len();
    let mut offset = 0;
    loop {
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 12];
        file.read_exact(&mut header)
            .context("Incomplete FIT header")?;
        ensure!(&header[8..] == b".FIT", "Response is not a FIT file");
        let header_len = u64::from(header[0]);
        let data_len = u64::from(u32::from_le_bytes(header[4..8].try_into()?));
        offset += header_len + data_len + 2;
        ensure!(
            header_len >= 12 && data_len > 0 && offset <= size,
            "Invalid FIT file length"
        );
        if offset == size {
            return Ok(());
        }
    }
}
