pub mod activities;
mod auth;
pub mod webhooks;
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
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("hammerhead-cli/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { http, base, entry })
    }

    async fn read(&self, path: &str) -> Result<Response> {
        let mut session = self
            .session()?
            .context("Signed out. Run hammerhead auth login")?;
        let refreshing = session.needs_refresh();
        if refreshing {
            session = self.refresh(session).await?;
        }
        let fetch = |token: &str| {
            self.http
                .get(format!("{}/api/{path}", self.base))
                .bearer_auth(token)
                .send()
        };
        let mut response = fetch(&session.access_token).await?;
        if response.status() == StatusCode::UNAUTHORIZED && !refreshing {
            session = self.refresh(session).await?;
            response = fetch(&session.access_token).await?;
        }
        match response.status() {
            StatusCode::UNAUTHORIZED => bail!("Session rejected. Run hammerhead auth login"),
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

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !matches!(id, "" | "." | "..")
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Invalid activity ID"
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
