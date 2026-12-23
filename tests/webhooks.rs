use base64::{Engine, engine::general_purpose::STANDARD};
use hammerhead_cli::webhooks::{ActivityEvent, router};
use reqwest::Client;
use ring::hmac;
use serde_json::json;
use std::{io, sync::mpsc, time::Duration};

const SECRET: &[u8] = b" test secret ";
const BODY: &str = " { \"userId\":\"r_2\", \"activityId\":\"ride-1\" }\n";
const HEADER: &str = "X-Hmac-Signature";

fn sign(body: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, SECRET), body.as_bytes())
}

async fn listener(
    emit: impl Fn(ActivityEvent) -> io::Result<()> + Send + Sync + 'static,
) -> reqwest::RequestBuilder {
    let app = router(SECRET, emit).unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/webhooks/hammerhead",
        socket.local_addr().unwrap()
    );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(url)
}

#[test]
fn rejects_blank_secrets() {
    for secret in ["", " \t\n", "\u{2003}"] {
        assert!(router(secret.as_bytes(), |_| Ok(())).is_err());
    }
}

#[tokio::test]
async fn verifies_original_bytes_and_emits_camel_case() {
    let (tx, rx) = mpsc::channel();
    let post = listener(move |event| {
        tx.send(event).unwrap();
        Ok(())
    })
    .await;
    let tag = sign(BODY);
    for encoded in [hex::encode(tag), STANDARD.encode(tag)] {
        for prefix in ["", "sha256="] {
            let response = post
                .try_clone()
                .unwrap()
                .body(BODY)
                .header(HEADER, format!("{prefix}{encoded}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let event = rx.try_recv().unwrap();
            assert_eq!(
                serde_json::to_value(event).unwrap(),
                json!({"activityId":"ride-1","userId":"r_2"})
            );
        }
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn rejects_unauthenticated_requests_before_parsing() {
    let post = listener(|_| panic!("unexpected delivery")).await;
    let tag = hex::encode(sign(BODY));
    let request = || post.try_clone().unwrap().body(BODY);
    for invalid in [
        request(),
        request().header(HEADER, "bad"),
        request().header(HEADER, "0".repeat(64)),
        request().header(HEADER, &tag).header(HEADER, &tag),
        request().header(HEADER, &tag).body(BODY.trim()),
        request().header(HEADER, &tag).body("{"),
    ] {
        assert_eq!(invalid.send().await.unwrap().status(), 401);
    }
}

#[tokio::test]
async fn rejects_malformed_or_ambiguous_signed_events() {
    let post = listener(|_| panic!("unexpected delivery")).await;
    for body in [
        "{",
        r#"["a","b"]"#,
        r#"{"activityId":"x"}"#,
        r#"{"activityId":1,"userId":"u"}"#,
        r#"{"activityId":"a","activityId":"b","userId":"u"}"#,
        r#"{"activityId":"a","userId":"u","extra":true}"#,
        r#"{"activityId":"a","userId":"u"}{}"#,
        r#"{"activityId":"","userId":"u"}"#,
        r#"{"activityId":"../a","userId":"u"}"#,
        r#"{"activityId":"a\n","userId":"u"}"#,
        r#"{"activityId":"a","userId":"u\u001b"}"#,
        r#"{"activityId":"a","userId":" "}"#,
    ] {
        let response = post
            .try_clone()
            .unwrap()
            .header(HEADER, hex::encode(sign(body)))
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{body}");
    }
}

#[tokio::test]
async fn limits_even_valid_signed_json() {
    let post = listener(|_| panic!("unexpected delivery")).await;
    let body = format!("{BODY}{}", " ".repeat(16385 - BODY.len()));
    let response = post
        .header(HEADER, hex::encode(sign(&body)))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
}

#[tokio::test]
async fn output_failure_prevents_acknowledgement() {
    let post = listener(|_| Err(io::Error::other("output failed"))).await;
    let response = post
        .header(HEADER, hex::encode(sign(BODY)))
        .body(BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    assert!(response.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn blocked_output_does_not_block_rejection_of_an_unsigned_request() {
    let (started, mut ready) = tokio::sync::mpsc::unbounded_channel();
    let (release, wait) = mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let post = listener(move |_| {
        started.send(()).unwrap();
        wait.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)
    })
    .await;
    let signed = post
        .try_clone()
        .unwrap()
        .header(HEADER, hex::encode(sign(BODY)))
        .body(BODY);
    let pending = tokio::spawn(signed.send());
    tokio::time::timeout(Duration::from_secs(2), ready.recv())
        .await
        .unwrap()
        .unwrap();
    let rejected = tokio::time::timeout(Duration::from_secs(2), post.body(BODY).send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rejected.status(), 401);
    assert!(!pending.is_finished());
    release.send(()).unwrap();
    assert_eq!(pending.await.unwrap().unwrap().status(), 200);
}
