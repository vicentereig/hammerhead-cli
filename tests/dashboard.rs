mod common;
use common::FIT;
use hammerhead_cli::{Credentials, Dashboard};
use reqwest::{Client, Url};
use serde_json::json;
use std::{collections::HashMap, process::Command, time::Duration};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

fn client(server: &MockServer) -> Dashboard {
    let entry =
        keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    Dashboard::new(format!("{}/v1", server.uri()), entry).unwrap()
}

// Act as the browser on a real loopback socket. No rider account or OS credentials.
async fn consent(api: &Dashboard, result: &str) -> anyhow::Result<()> {
    consent_with_scopes(api, result, &[], "activity:read route:read").await
}

async fn consent_with_scopes(
    api: &Dashboard,
    result: &str,
    scopes: &[String],
    expected: &str,
) -> anyhow::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Url>();
    let login = async {
        let credentials = Credentials {
            client_id: "test-client".into(),
            client_secret: "test-secret".into(),
        };
        let open = |url| tx.send(url).unwrap();
        if scopes.is_empty() {
            api.login(credentials, 0, open).await
        } else {
            api.login_with_scopes(credentials, 0, scopes, open).await
        }
    };
    let browser = async {
        let url = rx.await.unwrap();
        assert_eq!(url.path(), "/v1/auth/oauth/authorize");
        assert!(!url.as_str().contains("test-secret"));
        let query = url.query_pairs().collect::<HashMap<_, _>>();
        assert_eq!(query["client_id"], "test-client");
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["scope"], expected);
        let state = &query["state"];
        assert!(state.len() >= 32);
        let redirect = &query["redirect_uri"];
        assert!(redirect.starts_with("http://127.0.0.1:"));
        assert!(redirect.ends_with("/callback"));
        let http = Client::builder().no_proxy().build().unwrap();
        for bad in [
            "code=bad".to_string(),
            "state=invalid&code=bad".into(),
            format!("state={state}&code=x&code=y"),
        ] {
            assert_eq!(
                http.get(format!("{redirect}?{bad}"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                400
            );
        }
        let response = http
            .get(format!("{redirect}?state={state}&{result}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(!response.text().await.unwrap().contains(result));
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(login, browser).0
    })
    .await
    .unwrap()
}

async fn signed_in(server: &MockServer, ttl: u64) -> Dashboard {
    let api = client(server);
    Mock::given(method("POST"))
        .and(path("/v1/auth/oauth/token"))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string_contains("client_id=test-client"))
        .and(body_string_contains("client_secret=test-secret"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=good%2Bcode"))
        .and(body_string_contains(
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token":"original", "refresh_token":"refresh-one", "expires_in":ttl
        })))
        .expect(1)
        .mount(server)
        .await;
    consent(&api, "code=good%2Bcode").await.unwrap();
    api
}

#[tokio::test]
async fn login_denial_does_not_replace_session_and_logout_is_local() {
    let server = MockServer::start().await;
    let api = signed_in(&server, 3600).await;
    assert!(
        consent(&api, "error=access_denied")
            .await
            .unwrap_err()
            .to_string()
            .contains("denied")
    );
    assert_eq!(api.status().unwrap(), "Signed in locally");
    let saved = api.saved_credentials().unwrap();
    assert_eq!(saved.client_id, "test-client");
    assert_eq!(saved.client_secret, "test-secret");
    assert_eq!(
        api.scope_status().unwrap(),
        "Scopes requested (unconfirmed): activity:read route:read"
    );
    api.logout().unwrap();
    api.logout().unwrap();
    assert_eq!(api.status().unwrap(), "Signed out");
    assert!(api.saved_credentials().is_err());
    assert!(api.list("routes", 1, 10).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn partial_grant_rejects_missing_write_without_replacing_saved_session() {
    let server = MockServer::start().await;
    let api = signed_in(&server, 3600).await;
    let previous = api.scope_status().unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/auth/oauth/token"))
        .and(body_string_contains("code=partial"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token":"partial", "expires_in":30,
            "scope":"activity:read route:read route:write"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let error = consent_with_scopes(
        &api,
        "code=partial",
        &["route:write".into(), "workout:write".into()],
        "activity:read route:read route:write workout:write",
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("hammerhead auth login --scope workout:write")
    );
    assert_eq!(api.status().unwrap(), "Signed in locally");
    assert_eq!(api.scope_status().unwrap(), previous);
}

#[tokio::test]
async fn refresh_preserves_requested_scopes_until_server_reports_grants() {
    let server = MockServer::start().await;
    let api = client(&server);
    for (field, body) in [
        (
            "code=scoped",
            json!({"access_token":"first","refresh_token":"one","expires_in":30}),
        ),
        (
            "refresh_token=one",
            json!({"access_token":"second","refresh_token":"two","expires_in":30}),
        ),
        (
            "refresh_token=two",
            json!({"access_token":"third","expires_in":3600,"scope":"route:read"}),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/token"))
            .and(body_string_contains(field))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/api/metrics"))
        .and(header("authorization", "Bearer second"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    let expected = "activity:read route:read metrics:write";
    consent_with_scopes(
        &api,
        "code=scoped",
        &[
            "route:read".into(),
            "metrics:write".into(),
            "metrics:write".into(),
        ],
        expected,
    )
    .await
    .unwrap();
    let requested = format!("Scopes requested (unconfirmed): {expected}");
    assert_eq!(api.scope_status().unwrap(), requested);
    let metrics = json!({"powerFtp":200});
    api.push_metrics(metrics.clone()).await.unwrap();
    assert_eq!(api.scope_status().unwrap(), requested);
    let error = api.push_metrics(metrics).await.unwrap_err();
    assert!(error.to_string().contains("--scope metrics:write"));
    assert_eq!(api.scope_status().unwrap(), "Scopes granted: route:read");
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

#[tokio::test]
async fn legacy_session_keeps_read_access_and_unknown_scopes_after_refresh() {
    let server = MockServer::start().await;
    let entry =
        keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    entry
        .set_password(
            &json!({
                "credentials":{"client_id":"test-client","client_secret":"test-secret"},
                "access_token":"old","refresh_token":"first","expires_at":0
            })
            .to_string(),
        )
        .unwrap();
    let api = Dashboard::new(format!("{}/v1", server.uri()), entry).unwrap();
    assert!(api.scope_status().unwrap().contains("unknown"));
    Mock::given(method("POST"))
        .and(path("/v1/auth/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token":"new","expires_in":3600})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/api/routes"))
        .and(header("authorization", "Bearer new"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":[]})))
        .expect(1)
        .mount(&server)
        .await;
    api.list("routes", 1, 10).await.unwrap();
    assert!(api.scope_status().unwrap().contains("unknown"));
    let error = api.delete_route("legacy").await.unwrap_err();
    assert!(error.to_string().contains("--scope route:write"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn deauthorize_posts_refreshed_access_token_and_clears_only_on_success() {
    for status in [403, 307, 200] {
        let server = MockServer::start().await;
        let api = signed_in(&server, 30).await;
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/token"))
            .and(body_string_contains("refresh_token=refresh-one"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token":"new+token","expires_in":3600})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/deauthorize"))
            .and(header("content-type", "application/x-www-form-urlencoded"))
            .and(body_string(
                "client_id=test-client&client_secret=test-secret&token=new%2Btoken",
            ))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("location", "/unexpected")
                    .set_body_string("test-secret"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let result = api.deauthorize().await;
        if status == 200 {
            result.unwrap();
            assert_eq!(api.status().unwrap(), "Signed out");
            assert!(api.deauthorize().await.is_err());
        } else {
            let error = result.unwrap_err();
            assert!(!format!("{error:#}").contains("test-secret"));
            assert_eq!(api.status().unwrap(), "Signed in locally");
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn refreshes_before_expiry_then_retries_unauthorized_once_with_rotated_token() {
    let server = MockServer::start().await;
    let api = signed_in(&server, 30).await;
    for (before, after, access) in [("one", "two", "second"), ("two", "three", "third")] {
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains(format!(
                "refresh_token=refresh-{before}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token":access,"refresh_token":format!("refresh-{after}"),"expires_in":3600
            })))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v1/api/activities"))
        .and(query_param("page", "2"))
        .and(query_param("perPage", "15"))
        .and(header("authorization", "Bearer second"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":[{"id":"a.1"}]})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        api.list("activities", 2, 15).await.unwrap()["data"][0]["id"],
        "a.1"
    );
    for (access, status) in [("second", 401), ("third", 200)] {
        Mock::given(method("GET"))
            .and(path("/v1/api/routes"))
            .and(header("authorization", format!("Bearer {access}")))
            .respond_with(ResponseTemplate::new(status).set_body_json(json!({"data":[]})))
            .expect(1)
            .mount(&server)
            .await;
    }
    assert_eq!(api.list("routes", 1, 10).await.unwrap()["data"], json!([]));
}

#[tokio::test]
async fn reads_details_and_writes_only_new_fit_files() {
    let server = MockServer::start().await;
    let api = signed_in(&server, 3600).await;
    Mock::given(method("GET"))
        .and(path("/v1/api/activities/a.1"))
        .and(header("authorization", "Bearer original"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"name":"Sierra"})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(api.activity("a.1").await.unwrap()["name"], "Sierra");
    assert!(api.activity("../routes").await.is_err());
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("ride.fit");
    let chained = [FIT, FIT].concat();
    for (id, body) in [
        ("bad", b"<html>error</html>".as_slice()),
        ("truncated", &FIT[..FIT.len() - 1]),
        ("a.1", &chained),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/v1/api/activities/{id}/file")))
            .and(header("authorization", "Bearer original"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
    }
    assert!(api.download("bad", &output).await.is_err());
    assert!(api.download("truncated", &output).await.is_err());
    assert!(!output.exists());
    api.download("a.1", &output).await.unwrap();
    assert!(api.download("a.1", &output).await.is_err());
    assert_eq!(std::fs::read(&output).unwrap(), chained);
}

#[tokio::test]
async fn failed_exchange_never_prints_response_or_follows_redirects() {
    for status in [400, 307] {
        let server = MockServer::start().await;
        let api = client(&server);
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/token"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("location", "/unexpected")
                    .set_body_string("test-secret"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let error = consent(&api, "code=private").await.unwrap_err();
        assert!(!format!("{error:#}").contains("test-secret"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert_eq!(api.status().unwrap(), "Signed out");
    }
}

#[test]
fn binary_name_and_pagination() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_hammerhead"))
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("Usage: hammerhead ")
    );
    for args in [
        ["activities", "list", "--page", "0"],
        ["routes", "list", "--per-page", "101"],
    ] {
        assert_eq!(run(&args).status.code(), Some(2));
    }
}

#[tokio::test]
async fn watch_retries_temporary_token_exchange_failures_only() {
    use hammerhead_cli::activities::ActivityWatch;
    for (status, retry) in [(429, true), (503, true), (400, false)] {
        let server = MockServer::start().await;
        let api = signed_in(&server, 30).await;
        Mock::given(method("POST"))
            .and(path("/v1/auth/oauth/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let error = ActivityWatch::default().poll(&api).await.unwrap_err();
        assert_eq!(ActivityWatch::should_retry(&error), retry);
    }
}
