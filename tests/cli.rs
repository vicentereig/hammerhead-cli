use ring::hmac;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    time::Duration,
};

const EXE: &str = env!("CARGO_BIN_EXE_hammerhead");
const SECRET: &str = "local-webhook-test-only";

struct Listener(Child);

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn listener_only_prints_verified_events_and_separates_diagnostics() {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    for json in [true, false] {
        let mut command = Command::new(EXE);
        command.args(["webhooks", "listen", "--port", "0"]);
        if json {
            command.arg("--json");
        }
        let mut server = Listener(
            command
                .env("HAMMERHEAD_WEBHOOK_SECRET", SECRET)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stderr = server.0.stderr.take().unwrap();
        let (ready, address) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let _ = ready.send(line);
        });
        let start = tokio::time::timeout(Duration::from_secs(5), address)
            .await
            .unwrap()
            .unwrap();
        let url = start.trim().strip_prefix("Listening on ").unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));
        assert!(url.ends_with("/webhooks/hammerhead"));
        assert!(!url.contains(SECRET));

        let body = r#"{ "activityId": "123.activity.abcd", "userId": "123" }"#;
        let key = hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes());
        let tag = hex::encode(hmac::sign(&key, body.as_bytes()));
        for (payload, expected) in [(format!("{body} "), 401), (body.to_string(), 200)] {
            let response = client
                .post(url)
                .header("X-Hmac-Signature", &tag)
                .header("content-type", "application/json")
                .body(payload)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
        server.0.kill().unwrap();
        let mut output = String::new();
        server
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert_eq!(output.lines().count(), 1);
        assert!(output.ends_with('\n'));
        if json {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&output).unwrap(),
                serde_json::json!({"activityId":"123.activity.abcd","userId":"123"})
            );
        } else {
            assert_eq!(output.trim(), "Activity 123.activity.abcd for user 123");
        }
    }
}

#[test]
fn cli_requires_a_secret_a_nonzero_interval_and_an_archive_directory() {
    let output = Command::new(EXE)
        .args(["webhooks", "listen"])
        .env_remove("HAMMERHEAD_WEBHOOK_SECRET")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HAMMERHEAD_WEBHOOK_SECRET"));
    for args in [
        &["activities", "watch", "--interval", "0"][..],
        &["activities", "sync"],
    ] {
        assert_eq!(
            Command::new(EXE).args(args).output().unwrap().status.code(),
            Some(2)
        );
    }
}

#[test]
fn mutations_require_explicit_confirmation_before_keychain_access() {
    for args in [
        &["routes", "delete", "r1"][..],
        &["routes", "update", "r1", "ride.gpx"],
        &["workouts", "delete", "w1"],
        &["workouts", "update", "w1", "training.fit"],
        &["metrics", "push", "metrics.json"],
        &["auth", "deauthorize"],
    ] {
        let output = Command::new(EXE).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let flag = if args[0] == "auth" {
            "--confirm-delete-imports"
        } else {
            "--yes"
        };
        assert!(String::from_utf8_lossy(&output.stderr).contains(flag));
    }
}

#[test]
fn new_commands_expose_their_options_and_reject_unknown_scopes() {
    for (group, action, flag) in [
        ("routes", "upload", "<FILE>"),
        ("auth", "login", "--reuse-client"),
        ("activities", "list", "--start-date"),
        ("workouts", "upload", "--planned-date"),
        ("metrics", "push", "--yes"),
    ] {
        let output = Command::new(EXE)
            .args([group, action, "--help"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains(flag));
    }
    let output = Command::new(EXE)
        .args(["auth", "login", "--scope", "activity:write"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
