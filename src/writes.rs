use crate::{Dashboard, validate_date, validate_id};
use anyhow::{Context, Result, ensure};
use reqwest::{
    Method, StatusCode,
    multipart::{Form, Part},
};
use serde_json::Value;
use std::{fs, path::Path};

#[derive(Clone, Copy)]
enum Resource {
    Route,
    Workout,
}

impl Resource {
    fn spec(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Self::Route => (
                "routes",
                "route:write",
                &["gpx", "fit", "tcx", "kml", "kmz"],
            ),
            Self::Workout => ("workouts", "workout:write", &["fit", "zwo"]),
        }
    }
}

impl Dashboard {
    pub async fn upload_route(&self, file: &Path) -> Result<Value> {
        self.upload(Resource::Route, None, file, None).await
    }

    pub async fn update_route(&self, id: &str, file: &Path) -> Result<Value> {
        self.upload(Resource::Route, Some(id), file, None).await
    }

    pub async fn delete_route(&self, id: &str) -> Result<()> {
        self.delete(Resource::Route, id).await
    }

    pub async fn upload_workout(&self, file: &Path, planned_date: Option<&str>) -> Result<Value> {
        self.upload(Resource::Workout, None, file, planned_date)
            .await
    }

    pub async fn update_workout(
        &self,
        id: &str,
        file: &Path,
        planned_date: Option<&str>,
    ) -> Result<Value> {
        self.upload(Resource::Workout, Some(id), file, planned_date)
            .await
    }

    pub async fn delete_workout(&self, id: &str) -> Result<()> {
        self.delete(Resource::Workout, id).await
    }

    async fn upload(
        &self,
        resource: Resource,
        id: Option<&str>,
        file: &Path,
        planned_date: Option<&str>,
    ) -> Result<Value> {
        let (kind, scope, extensions) = resource.spec();
        let base = format!("{}/api/{kind}", self.base);
        let (method, url, expected) = match id {
            Some(id) => {
                validate_id(id)?;
                (Method::PUT, format!("{base}/{id}/file"), StatusCode::OK)
            }
            None => (Method::POST, format!("{base}/file"), StatusCode::CREATED),
        };
        if let Some(date) = planned_date {
            validate_date(date)?;
        }
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .context("Expected a UTF-8 filename")?;
        ensure!(!name.chars().any(char::is_control), "Invalid filename");
        let ext = file
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        ensure!(
            extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)),
            "Unsupported file for {kind}. Expected {}",
            extensions.join(", ")
        );
        ensure!(file.is_file(), "Expected a regular file");
        let bytes = fs::read(file).context("Cannot read upload file")?;
        ensure!(!bytes.is_empty(), "Cannot upload an empty file");
        let response = self
            .authorized(scope, || {
                let part = Part::bytes(bytes.clone())
                    .file_name(name.to_owned())
                    .mime_str("application/octet-stream")
                    .expect("valid static MIME type");
                let mut request = self
                    .http
                    .request(method.clone(), &url)
                    .multipart(Form::new().part("file", part));
                if let Some(date) = planned_date {
                    request = request.query(&[("plannedDate", date)]);
                }
                request
            })
            .await
            .context(
                "Upload failed. If the result is uncertain, check the account before retrying",
            )?;
        ensure!(
            response.status() == expected,
            "Unexpected upload status {}. Check the account before retrying",
            response.status()
        );
        let result: Value = response
            .json()
            .await
            .context("Invalid upload response. Check the account before retrying")?;
        ensure!(
            result["id"].as_str().is_some_and(|s| !s.is_empty()),
            "Missing upload ID. Check the account before retrying"
        );
        Ok(result)
    }

    async fn delete(&self, resource: Resource, id: &str) -> Result<()> {
        validate_id(id)?;
        let (kind, scope, _) = resource.spec();
        let response = self
            .authorized(scope, || {
                self.http.delete(format!("{}/api/{kind}/{id}", self.base))
            })
            .await?;
        ensure!(
            response.status() == StatusCode::NO_CONTENT,
            "Unexpected delete status {}",
            response.status()
        );
        Ok(())
    }

    pub async fn push_metrics(&self, metrics: Value) -> Result<Value> {
        let fields = metrics
            .as_object()
            .context("Expected a JSON metrics object")?;
        ensure!(!fields.is_empty(), "No metrics provided");
        for (key, value) in fields {
            let valid = match key.as_str() {
                "weightInKilograms" => value.is_number(),
                "maxHr" | "restingHr" | "powerFtp" => value.is_i64(),
                "heartRateZones" | "powerZones" => value
                    .as_array()
                    .is_some_and(|zones| zones.iter().all(valid_zone)),
                _ => false,
            };
            ensure!(
                valid,
                "Unknown or invalid metric. Check metric names, types and zone bounds"
            );
        }
        let response = self
            .authorized("metrics:write", || {
                self.http
                    .post(format!("{}/api/metrics", self.base))
                    .json(&metrics)
            })
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "Unexpected metrics status {}",
            response.status()
        );
        Ok(response.json().await?)
    }
}

fn valid_zone(zone: &Value) -> bool {
    matches!((zone["min"].as_i64(),zone["max"].as_i64()),(Some(lo),Some(hi)) if lo<hi)
        && zone.get("name").is_none_or(Value::is_string)
        && zone.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "min" | "max" | "name"))
        })
}
