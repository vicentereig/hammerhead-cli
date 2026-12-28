mod common;

use common::FIT;
use hammerhead_cli::{Credentials, Dashboard};
use reqwest::{Client, Url};
use serde_json::json;
use std::{collections::HashMap, fs, time::Duration};
use wiremock::{Mock, MockBuilder, MockServer, Request, ResponseTemplate, matchers::*};

async fn signed_in() -> (Dashboard, MockServer) {
    let server = MockServer::start().await;
    let entry =
        keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    let api = Dashboard::new(format!("{}/v1", server.uri()), entry).unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/auth/oauth/token"))
        .and(body_string_contains("code=synthetic"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token":"test-access","refresh_token":"test-refresh","expires_in":3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    let scopes = ["route:write", "workout:write", "metrics:write"].map(String::from);
    let (tx, rx) = tokio::sync::oneshot::channel::<Url>();
    let login = api.login_with_scopes(
        Credentials {
            client_id: "test-client".into(),
            client_secret: "test-secret".into(),
        },
        0,
        &scopes,
        |url| tx.send(url).unwrap(),
    );
    let browser = async {
        let url = rx.await.unwrap();
        let query = url.query_pairs().collect::<HashMap<_, _>>();
        let mut requested = query["scope"].split_whitespace().collect::<Vec<_>>();
        requested.sort_unstable();
        assert_eq!(
            requested,
            [
                "activity:read",
                "metrics:write",
                "route:read",
                "route:write",
                "workout:write"
            ]
        );
        let redirect = &query["redirect_uri"];
        assert!(redirect.starts_with("http://127.0.0.1:"));
        let response = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(redirect.as_ref())
            .query(&[("code", "synthetic"), ("state", query["state"].as_ref())])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(login, browser).0.unwrap();
    })
    .await
    .unwrap();
    server.verify().await;
    server.reset().await;
    (api, server)
}

fn endpoint(verb: &str, resource: &str) -> MockBuilder {
    Mock::given(method(verb))
        .and(path(format!("/v1/api/{resource}")))
        .and(header("authorization", "Bearer test-access"))
}

// Compare the entire single part, including binary bytes and its closing boundary.
fn file_part(name: &'static str, bytes: &'static [u8]) -> impl Fn(&Request) -> bool {
    move |request| {
        let Some(boundary) = request
            .headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("multipart/form-data; boundary="))
        else {
            return false;
        };
        let Some(split) = request.body.windows(4).position(|w| w == b"\r\n\r\n") else {
            return false;
        };
        let Ok(headers) = std::str::from_utf8(&request.body[..split]) else {
            return false;
        };
        let disposition =
            format!(r#"Content-Disposition: form-data; name="file"; filename="{name}""#);
        headers.starts_with(&format!("--{boundary}\r\n"))
            && headers.lines().any(|line| line == disposition)
            && request.body[split + 4..].strip_prefix(bytes)
                == Some(format!("\r\n--{boundary}--\r\n").as_bytes())
    }
}

#[tokio::test]
async fn create_replace_and_delete_route() {
    let (api, server) = signed_in().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("loop.gpx");
    const GPX: &[u8] = b"<gpx><trk><name>Loop</name></trk></gpx>";
    fs::write(&file, GPX).unwrap();
    for (verb, path, status) in [("POST", "routes/file", 201), ("PUT", "routes/r1/file", 200)] {
        endpoint(verb, path)
            .and(file_part("loop.gpx", GPX))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({"id":"r1","name":verb})),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    endpoint("DELETE", "routes/r1")
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        api.upload_route(&file).await.unwrap(),
        json!({"id":"r1","name":"POST"})
    );
    assert_eq!(
        api.update_route("r1", &file).await.unwrap(),
        json!({"id":"r1","name":"PUT"})
    );
    api.delete_route("r1").await.unwrap();
}

#[tokio::test]
async fn upload_unscheduled_workout_then_schedule_on_leap_day_and_delete() {
    let (api, server) = signed_in().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("intervals.fit");
    fs::write(&file, FIT).unwrap();
    let date = "2028-02-29";
    let created = json!({"id":"w1"});
    let updated = json!({"id":"w1","plannedDate":date});
    endpoint("POST", "workouts/file")
        .and(file_part("intervals.fit", FIT))
        .and(|r: &Request| r.url.query_pairs().next().is_none())
        .respond_with(ResponseTemplate::new(201).set_body_json(&created))
        .expect(1)
        .mount(&server)
        .await;
    endpoint("PUT", "workouts/w1/file")
        .and(file_part("intervals.fit", FIT))
        .and(query_param("plannedDate", date))
        .respond_with(ResponseTemplate::new(200).set_body_json(&updated))
        .expect(1)
        .mount(&server)
        .await;
    endpoint("DELETE", "workouts/w1")
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(api.upload_workout(&file, None).await.unwrap(), created);
    assert_eq!(
        api.update_workout("w1", &file, Some(date)).await.unwrap(),
        updated
    );
    api.delete_workout("w1").await.unwrap();
}

#[tokio::test]
async fn push_partial_metrics_and_read_dated_activity_page() {
    let (api, server) = signed_in().await;
    let metrics = json!({"powerFtp":230,"heartRateZones":[{"min":100,"max":130}]});
    let result = json!({"powerFtp":230,"maxHr":180,"heartRateZones":[{"min":100,"max":130}]});
    endpoint("POST", "metrics")
        .and(header("content-type", "application/json"))
        .and(body_json(&metrics))
        .respond_with(ResponseTemplate::new(200).set_body_json(&result))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(api.push_metrics(metrics).await.unwrap(), result);
    let page = json!({"data":[{"id":"a1"}],"totalItems":11});
    endpoint("GET", "activities")
        .and(query_param("page", "2"))
        .and(query_param("perPage", "10"))
        .and(query_param("startDate", "2026-01-03"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&page))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        api.list_activities(2, 10, Some("2026-01-03"))
            .await
            .unwrap(),
        page
    );
}

#[tokio::test]
async fn forbidden_delete_does_not_refresh_or_retry() {
    let (api, server) = signed_in().await;
    endpoint("DELETE", "routes/other")
        .respond_with(ResponseTemplate::new(403))
        .expect(1)
        .mount(&server)
        .await;
    assert!(api.delete_route("other").await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn ambiguous_upload_failure_is_never_replayed() {
    let (api, server) = signed_in().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ride.fit");
    fs::write(&file, FIT).unwrap();
    endpoint("POST", "workouts/file")
        .and(query_param("plannedDate", "2027-03-01"))
        .respond_with(
            ResponseTemplate::new(504).set_body_json(json!({"message":"gateway timeout"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert!(api.upload_workout(&file, Some("2027-03-01")).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn reject_invalid_inputs_before_sending_requests() {
    let (api, server) = signed_in().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ride.fit");
    let unsupported = dir.path().join("ride.txt");
    fs::write(&file, FIT).unwrap();
    fs::write(&unsupported, FIT).unwrap();
    assert!(api.upload_route(&unsupported).await.is_err());
    assert!(api.upload_workout(&unsupported, None).await.is_err());
    assert!(api.update_route("../other", &file).await.is_err());
    assert!(api.delete_workout("..").await.is_err());
    assert!(api.upload_workout(&file, Some("2027-02-29")).await.is_err());
    assert!(
        api.list_activities(1, 10, Some("2026-13-01"))
            .await
            .is_err()
    );
    assert!(
        api.push_metrics(json!({"powerZones":[{"min":200,"max":100}]}))
            .await
            .is_err()
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}
