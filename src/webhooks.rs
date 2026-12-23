use anyhow::{Result, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivityEvent {
    pub activity_id: String,
    pub user_id: String,
}

fn signature(headers: &HeaderMap) -> Option<Vec<u8>> {
    let mut values = headers.get_all("x-hmac-signature").iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let encoded = value.strip_prefix("sha256=").unwrap_or(value);
    match encoded.len() {
        64 => hex::decode(encoded).ok(),
        44 => STANDARD.decode(encoded).ok(),
        _ => None,
    }
}

pub fn router(
    secret: &[u8],
    emit: impl Fn(ActivityEvent) -> std::io::Result<()> + Send + Sync + 'static,
) -> Result<Router> {
    ensure!(
        !std::str::from_utf8(secret).is_ok_and(|s| s.trim().is_empty()),
        "Webhook secret cannot be blank"
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let emit = Arc::new(emit);
    // Keep blocked pipes off the HTTP runtime and bound the number of pending writes.
    let slots = Arc::new(tokio::sync::Semaphore::new(8));
    let receive = async move |headers: HeaderMap, body: Bytes| {
        let tag = signature(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
        hmac::verify(&key, &body, &tag).map_err(|_| StatusCode::UNAUTHORIZED)?;

        // Serde also accepts positional arrays for structs. Require a JSON object.
        if !body.trim_ascii_start().starts_with(b"{") {
            return Err(StatusCode::BAD_REQUEST);
        }
        let event: ActivityEvent =
            serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
        for id in [&event.activity_id, &event.user_id] {
            crate::validate_id(id).map_err(|_| StatusCode::BAD_REQUEST)?;
        }
        let permit = slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let emit = emit.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            emit(event)
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(StatusCode::OK)
    };
    Ok(Router::new()
        .route("/webhooks/hammerhead", post(receive))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES)))
}
