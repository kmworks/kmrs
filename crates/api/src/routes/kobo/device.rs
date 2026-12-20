//! Device bootstrap endpoints: ping, initialization resources, device auth and analytics tests.

use super::auth::KoboAuth;
use super::proxy::{proxied_response, proxy_current, proxy_enabled, proxy_error};
use super::X_KOBO_APITOKEN;
use crate::dto::kobo::*;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_service::kobo_proxy::ProxyError;
use kmrs_service::state::AppState;

pub(super) async fn ping(_auth: KoboAuth) -> Json<&'static str> {
    Json("pong")
}

pub(super) async fn initialization(
    State(state): State<AppState>,
    _auth: KoboAuth,
    Path(auth_token): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let mut resources = if proxy_enabled(&state) {
        match proxy_current(&state, &Method::GET, &uri, &headers, None, None).await {
            Ok(proxied) => proxied
                .body
                .get("Resources")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(native_kobo_resources),
            Err(ProxyError::Upstream(status)) if status == StatusCode::UNAUTHORIZED => {
                return proxy_error(ProxyError::Upstream(status)).into_response();
            }
            Err(e) => {
                tracing::warn!("Failed to get response from Kobo /v1/initialization, fallback to noproxy: {e:?}");
                native_kobo_resources()
            }
        }
    } else {
        native_kobo_resources()
    };
    let base = crate::http::base_url::base_url_from_headers(&headers, &state.config);
    let obj = resources.as_object_mut().expect("resources is an object");
    obj.insert(
        "image_host".to_string(),
        serde_json::Value::String(format!("{base}/")),
    );
    obj.insert(
        "image_url_template".to_string(),
        serde_json::Value::String(format!(
            "{base}/kobo/{auth_token}/v1/books/{{ImageId}}/thumbnail/{{Width}}/{{Height}}/false/image.jpg"
        )),
    );
    obj.insert(
        "image_url_quality_template".to_string(),
        serde_json::Value::String(format!(
            "{base}/kobo/{auth_token}/v1/books/{{ImageId}}/thumbnail/{{Width}}/{{Height}}/{{Quality}}/{{IsGreyscale}}/image.jpg"
        )),
    );
    let mut response = Json(ResourcesDto { resources }).into_response();
    response
        .headers_mut()
        .insert(X_KOBO_APITOKEN, HeaderValue::from_static("e30="));
    response
}

fn native_kobo_resources() -> serde_json::Value {
    serde_json::from_str(include_str!("../kobo_resources.json"))
        .expect("bundled resources JSON is valid")
}

pub(super) async fn auth_device(
    State(state): State<AppState>,
    _auth: KoboAuth,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if proxy_enabled(&state) {
        match proxy_current(
            &state,
            &Method::POST,
            &uri,
            &headers,
            Some(body.clone()),
            None,
        )
        .await
        {
            Ok(proxied) => return proxied_response(proxied),
            Err(e) => {
                tracing::warn!(
                    "Failed to get response from Kobo /v1/auth/device, fallback to noproxy: {e:?}"
                );
            }
        }
    }
    let parsed: Option<serde_json::Value> = serde_json::from_slice(&body).ok();
    Json(AuthDto {
        access_token: random_alphanumeric(24),
        refresh_token: random_alphanumeric(24),
        token_type: "Bearer".to_string(),
        tracking_id: uuid::Uuid::new_v4().to_string(),
        user_key: parsed
            .as_ref()
            .and_then(|b| b.get("UserKey"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    })
    .into_response()
}

/// `RandomStringUtils.secure().nextAlphanumeric(n)`
fn random_alphanumeric(n: usize) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    (0..n)
        .map(|_| {
            let h = RandomState::new().build_hasher().finish();
            (h % 62) as u8
        })
        .map(|v| match v {
            0..=9 => (b'0' + v) as char,
            10..=35 => (b'a' + v - 10) as char,
            _ => (b'A' + v - 36) as char,
        })
        .collect()
}

pub(super) async fn analytics_get_tests(
    State(_state): State<AppState>,
    _auth: KoboAuth,
    headers: HeaderMap,
) -> Json<TestsDto> {
    Json(TestsDto {
        result: "Success".to_string(),
        test_key: headers
            .get("X-Kobo-userkey")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string(),
        tests: Default::default(),
    })
}

#[cfg(test)]
mod tests {

    use crate::routes::kobo::test_support::*;
    use crate::routes::kobo::X_KOBO_APITOKEN;

    use axum::http::StatusCode;

    #[tokio::test]
    async fn metadata_404_and_catchall_and_auth_device() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let app = test_router(state);

        let (status, _, _) =
            call(&app, "GET", "/kobo/kobokey/v1/library/nope/metadata", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _, bytes) =
            call(&app, "GET", "/kobo/kobokey/v1/some/unknown/path", None).await;
        println!(
            "catchall status={status} body={:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes), serde_json::json!({}));

        let (status, _, bytes) = call(
            &app,
            "POST",
            "/kobo/kobokey/v1/auth/device",
            Some(r#"{"UserKey":"uk-123"}"#.to_string()),
        )
        .await;
        println!(
            "auth_device status={status} body={:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        assert_eq!(body["UserKey"], "uk-123");
        assert_eq!(body["TokenType"], "Bearer");
        assert_eq!(body["AccessToken"].as_str().unwrap().len(), 24);

        // ping
        let (status, _, bytes) = call(&app, "GET", "/kobo/kobokey/ping", None).await;
        println!(
            "ping status={status} body={:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes), "pong");

        // initialization carries the image templates and the apitoken header
        let (status, headers, bytes) =
            call(&app, "GET", "/kobo/kobokey/v1/initialization", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(X_KOBO_APITOKEN).unwrap(), "e30=");
        let body = json(&bytes);
        assert!(body["Resources"]["image_url_template"]
            .as_str()
            .unwrap()
            .contains(
                "/kobo/kobokey/v1/books/{ImageId}/thumbnail/{Width}/{Height}/false/image.jpg"
            ));
        assert!(body["Resources"]["account_page"].is_string());
    }
}
