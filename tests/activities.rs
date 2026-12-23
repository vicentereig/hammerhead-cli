use hammerhead_cli::{Dashboard, activities::ActivityWatch};
use serde_json::{Value, json};
use std::fs;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

fn client(server: &MockServer) -> Dashboard {
    let entry =
        keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    entry
        .set_password(
            &json!({
                "credentials":{"client_id":"test","client_secret":"synthetic"},
                "access_token":"fake","expires_at":u64::MAX
            })
            .to_string(),
        )
        .unwrap();
    Dashboard::new(server.uri(), entry).unwrap()
}

async fn page(server: &MockServer, number: u32, body: Value) {
    Mock::given(method("GET"))
        .and(path("/api/activities"))
        .and(header("authorization", "Bearer fake"))
        .and(query_param("page", number.to_string()))
        .and(query_param("perPage", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn rides(server: &MockServer, ids: &[&str]) {
    server.reset().await;
    for (index, chunk) in ids.chunks(2).enumerate() {
        let data = chunk
            .iter()
            .map(|id| json!({"id":id,"name":"Ride"}))
            .collect::<Vec<_>>();
        page(
            server,
            index as u32 + 1,
            json!({"currentPage":index+1,"totalPages":ids.len().div_ceil(2),
            "totalItems":ids.len(),"perPage":2,"data":data}),
        )
        .await;
    }
}

#[tokio::test]
async fn watch_commits_only_complete_scans_and_remembers_disappearing_rides() {
    let server = MockServer::start().await;
    let api = client(&server);
    let mut watch = ActivityWatch::default();
    rides(&server, &["a", "b", "c"]).await;
    assert!(watch.poll(&api).await.unwrap().is_empty());
    server.reset().await;
    let first = json!({"currentPage":1,"totalPages":2,"totalItems":3,"perPage":2,
        "data":[{"id":"d"},{"id":"a"}]});
    page(&server, 1, first.clone()).await;
    assert!(watch.poll(&api).await.is_err());
    page(&server, 2, first).await;
    assert!(watch.poll(&api).await.is_err());
    rides(&server, &["c", "d", "d", "e", "a"]).await;
    assert_eq!(
        watch.poll(&api).await.unwrap(),
        vec![
            json!({"id":"d","name":"Ride"}),
            json!({"id":"e","name":"Ride"})
        ]
    );
    rides(&server, &["e", "b", "a"]).await;
    assert!(watch.poll(&api).await.unwrap().is_empty());
}

#[tokio::test]
async fn empty_baseline_and_invalid_summaries_do_not_hide_new_rides() {
    let server = MockServer::start().await;
    let api = client(&server);
    let mut watch = ActivityWatch::default();
    page(
        &server,
        1,
        json!({"currentPage":1,"totalPages":0,"totalItems":0,"perPage":100,"data":[]}),
    )
    .await;
    assert!(watch.poll(&api).await.unwrap().is_empty());
    rides(&server, &["new", "../escape"]).await;
    assert!(watch.poll(&api).await.is_err());
    let root = tempfile::tempdir().unwrap();
    assert!(
        api.sync_activities(&root.path().join("archive"))
            .await
            .is_err()
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    rides(&server, &["new"]).await;
    assert_eq!(watch.poll(&api).await.unwrap()[0]["id"], "new");
}

mod common;
use common::FIT;

async fn file(server: &MockServer, id: &str, bytes: &[u8]) {
    Mock::given(method("GET"))
        .and(path(format!("/api/activities/{id}/file")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec()))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn sync_recovers_from_failed_download_without_clobbering_files() {
    let server = MockServer::start().await;
    let api = client(&server);
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("nested/archive");
    let ids = ["a.1", "a.1", "b", "c"];
    rides(&server, &ids).await;
    file(&server, "a.1", FIT).await;
    file(&server, "b", b"broken").await;
    file(&server, "c", FIT).await;
    assert!(api.sync_activities(&dir).await.is_err());
    assert_eq!(fs::read(dir.join("a.1.fit")).unwrap(), FIT);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    assert_eq!(fs::read(dir.join("c.fit")).unwrap(), FIT);
    server.verify().await;
    fs::write(dir.join("a.1.fit"), b"keep").unwrap();
    rides(&server, &ids).await;
    file(&server, "b", FIT).await;
    for downloaded in [1, 0] {
        assert_eq!(
            serde_json::to_value(api.sync_activities(&dir).await.unwrap()).unwrap(),
            json!({"downloaded":downloaded,"skipped":3-downloaded})
        );
    }
    assert_eq!(fs::read(dir.join("a.1.fit")).unwrap(), b"keep");
    assert_eq!(fs::read(dir.join("b.fit")).unwrap(), FIT);
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_directory_links_and_dangling_output_links() {
    use std::os::unix::fs::symlink;
    let server = MockServer::start().await;
    let api = client(&server);
    rides(&server, &["a"]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    symlink(dir, dir.join("alias")).unwrap();
    symlink(dir.join("missing"), dir.join("a.fit")).unwrap();
    assert!(api.sync_activities(&dir.join("alias/sub")).await.is_err());
    assert!(!dir.join("sub").exists());
    assert!(api.sync_activities(dir).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn incomplete_first_scan_does_not_establish_a_baseline() {
    let server = MockServer::start().await;
    let api = client(&server);
    let mut watch = ActivityWatch::default();
    for (number, data) in [(1, json!([{"id":"a"}])), (2, json!([]))] {
        page(
            &server,
            number,
            json!({"currentPage":number,"totalPages":3,"totalItems":3,
            "perPage":1,"data":data}),
        )
        .await;
    }
    assert!(watch.poll(&api).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    rides(&server, &["a", "b"]).await;
    assert!(watch.poll(&api).await.unwrap().is_empty());
}

#[tokio::test]
async fn changing_totals_retry_without_losing_the_existing_baseline() {
    let server = MockServer::start().await;
    let api = client(&server);
    let mut watch = ActivityWatch::default();
    rides(&server, &["first"]).await;
    watch.poll(&api).await.unwrap();
    server.reset().await;
    for (number, count) in [(1, 2), (2, 3)] {
        page(
            &server,
            number,
            json!({
                "currentPage":number,"totalPages":count,"perPage":1,"totalItems":count,
                "data":[{"id":"second"}]
            }),
        )
        .await;
    }
    assert!(ActivityWatch::should_retry(
        &watch.poll(&api).await.unwrap_err()
    ));
    rides(&server, &["first", "second", "third"]).await;
    let items = watch.poll(&api).await.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "second");
    assert_eq!(items[1]["id"], "third");
}
