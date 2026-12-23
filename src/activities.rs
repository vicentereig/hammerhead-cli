use crate::{Dashboard, validate_id};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, fs, io::ErrorKind, path::Path};

#[derive(Default)]
pub struct ActivityWatch {
    seen: Option<HashSet<String>>,
}

#[derive(Debug)]
struct PageTotalsChanged;

impl std::fmt::Display for PageTotalsChanged {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Activity totals changed during the scan")
    }
}

impl std::error::Error for PageTotalsChanged {}

impl ActivityWatch {
    pub fn should_retry(error: &anyhow::Error) -> bool {
        error.is::<PageTotalsChanged>()
            || error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                e.is_timeout()
                    || e.is_connect()
                    || e.is_body()
                    || e.status().is_some_and(|s| s.is_server_error() || s == 429)
            })
    }

    pub async fn poll(&mut self, api: &Dashboard) -> Result<Vec<Value>> {
        let activities = api.scan_activities().await?;
        let initialized = self.seen.is_some();
        let seen = self.seen.get_or_insert_with(HashSet::new);
        Ok(activities
            .into_iter()
            .filter_map(|(id, summary)| (seen.insert(id) && initialized).then_some(summary))
            .collect())
    }
}

#[derive(Default, Debug, Serialize)]
pub struct SyncReport {
    pub downloaded: usize,
    pub skipped: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    data: Vec<Value>,
    current_page: u32,
    total_pages: u32,
    total_items: u64,
    per_page: u32,
}

impl Dashboard {
    async fn scan_activities(&self) -> Result<Vec<(String, Value)>> {
        let mut activities = Vec::new();
        let mut ids = HashSet::new();
        let mut totals = None;
        let mut rows = 0u64;
        // Bound the scan even if a server continually advertises more pages.
        for number in 1..=10_000 {
            let page: Page = serde_json::from_value(self.list("activities", number, 100).await?)
                .with_context(|| format!("Invalid activity page {number}"))?;
            let metadata = (page.total_pages, page.total_items);
            if *totals.get_or_insert(metadata) != metadata {
                return Err(PageTotalsChanged.into());
            }
            ensure!(
                page.current_page == number && (1..=100).contains(&page.per_page),
                "Inconsistent activity pagination on page {number}"
            );
            ensure!(
                page.data.len() <= page.per_page as usize
                    && (!page.data.is_empty() || (page.total_items == 0 && page.total_pages <= 1)),
                "Invalid size for activity page {number}"
            );
            rows += page.data.len() as u64;
            ensure!(rows <= page.total_items, "Too many activity records");
            for summary in page.data {
                let id = summary["id"]
                    .as_str()
                    .context("Missing or invalid activity ID")?;
                validate_id(id)?;
                if ids.insert(id.to_owned()) {
                    activities.push((id.to_owned(), summary));
                }
            }
            if number >= page.total_pages {
                ensure!(
                    rows == page.total_items && (page.total_pages != 0 || rows == 0),
                    "Incomplete activity scan"
                );
                return Ok(activities);
            }
            ensure!(rows < page.total_items, "Invalid activity pagination");
        }
        anyhow::bail!("Activity scan exceeded 10000 pages")
    }

    pub async fn sync_activities(&self, directory: &Path) -> Result<SyncReport> {
        let activities = self.scan_activities().await?;
        prepare_directory(directory)?;
        let mut report = SyncReport::default();
        let mut failures = Vec::new();
        for (id, _) in activities {
            let output = directory.join(format!("{id}.fit"));
            match output.symlink_metadata() {
                Ok(metadata) => {
                    ensure!(
                        metadata.is_file(),
                        "Refusing non-regular file {}",
                        output.display()
                    );
                    report.skipped += 1;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    match self.download(&id, &output).await {
                        Ok(()) => report.downloaded += 1,
                        Err(error) => {
                            // Skip individual broken rides, but stop on session, disk or rate-limit errors.
                            let per_ride = error.is::<crate::InvalidFit>()
                                || error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                                    e.url().is_some_and(|url| url.path().ends_with("/file"))
                                        && (e.is_body()
                                            || e.status().is_some_and(|s| {
                                                s == 404 || s == 410 || s.is_server_error()
                                            }))
                                });
                            failures.push(format!("{id}: {error:#}"));
                            if !per_ride {
                                break;
                            }
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        ensure!(
            failures.is_empty(),
            "Sync incomplete. Downloaded {}, skipped {}, failed {}. {}",
            report.downloaded,
            report.skipped,
            failures.len(),
            failures.join("\n")
        );
        Ok(report)
    }
}

fn prepare_directory(directory: &Path) -> Result<()> {
    ensure!(!directory.as_os_str().is_empty(), "Missing sync directory");
    let mut path = std::path::PathBuf::new();
    for component in directory.components() {
        path.push(component);
        // macOS exposes temporary storage through these system aliases.
        #[cfg(target_os = "macos")]
        if path != directory && (path == Path::new("/var") || path == Path::new("/tmp")) {
            continue;
        }
        match path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => fs::create_dir(&path)?,
            Ok(metadata) => {
                ensure!(
                    metadata.is_dir(),
                    "Refusing unsafe directory {}",
                    path.display()
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
