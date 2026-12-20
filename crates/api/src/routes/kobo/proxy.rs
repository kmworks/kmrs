//! Kobo store proxy plumbing (`koboProxy` setting) and the catch-all route that forwards, or
//! stubs, every request the local library has no endpoint for.

use super::auth::KoboAuth;
use super::KomgaSyncToken;
use crate::error::ApiError;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_service::kobo_proxy::{KoboProxy, ProxiedResponse, ProxyError};
use kmrs_service::state::AppState;

pub(super) async fn proxy_current(
    state: &AppState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: Option<Bytes>,
    sync_token: Option<&KomgaSyncToken>,
) -> Result<ProxiedResponse, ProxyError> {
    state
        .kobo_proxy
        .proxy(method, uri.path(), uri.query(), headers, body, sync_token)
        .await
}

pub(super) fn proxy_enabled(state: &AppState) -> bool {
    KoboProxy::is_enabled(&state.settings.get())
}

/// `ResponseEntity<JsonNode>`: upstream status + `x-kobo-*` headers + buffered JSON body
pub(super) fn proxied_response(proxied: ProxiedResponse) -> Response {
    let mut response = (proxied.status, Json(proxied.body)).into_response();
    response.headers_mut().extend(proxied.headers);
    response
}

/// `ResponseStatusException(status, statusText)` for upstream errors
pub(super) fn proxy_error(e: ProxyError) -> ApiError {
    match e {
        ProxyError::Upstream(status) => ApiError::Status {
            status,
            message: status.canonical_reason().unwrap_or_default().to_string(),
        },
        ProxyError::Internal(message) => ApiError::Internal(message),
    }
}

pub(super) async fn catch_all(
    State(state): State<AppState>,
    _auth: KoboAuth,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if proxy_enabled(&state) {
        let proxied = proxy_current(
            &state,
            &method,
            &uri,
            &headers,
            if body.is_empty() { None } else { Some(body) },
            None,
        )
        .await
        .map_err(proxy_error)?;
        return Ok(proxied_response(proxied));
    }
    Ok(Json(serde_json::json!({})).into_response())
}

#[cfg(test)]
mod tests {

    use crate::routes::kobo::test_support::*;
    use crate::routes::kobo::{KomgaSyncToken, X_KOBO_APITOKEN, X_KOBO_SYNC};

    use axum::body::Body;

    use axum::http::StatusCode;
    use axum::response::Response;
    use axum::Router;

    use kmrs_service::state::AppState;

    #[derive(Clone, Debug)]
    struct Recorded {
        method: String,
        uri: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    type RecordedRequests = std::sync::Arc<std::sync::Mutex<Vec<Recorded>>>;

    /// A mock Kobo store: records every request and answers with `respond`.
    async fn spawn_upstream(
        respond: impl Fn(&Recorded) -> Response + Send + Sync + 'static,
    ) -> (String, RecordedRequests) {
        let recorded: RecordedRequests = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let rec = recorded.clone();
        let respond = std::sync::Arc::new(respond);
        let app = Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
            let rec = rec.clone();
            let respond = respond.clone();
            async move {
                let (parts, body) = req.into_parts();
                let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                let r = Recorded {
                    method: parts.method.to_string(),
                    uri: parts.uri.to_string(),
                    headers: parts
                        .headers
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
                        .collect(),
                    body: bytes.to_vec(),
                };
                rec.lock().unwrap().push(r.clone());
                respond(&r)
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), recorded)
    }

    fn proxy_state(state: AppState, upstream: &str) -> AppState {
        let mut state = state;
        state.kobo_proxy = kmrs_service::kobo_proxy::KoboProxy::with_upstream(upstream);
        save_setting_bool(&state, "KOBO_PROXY", true);
        state
    }

    fn json_response(status: u16, body: &str) -> Response {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn proxy_catch_all_forwards_filtered_request() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let (upstream, recorded) = spawn_upstream(|_| {
            Response::builder()
                .header("x-kobo-echo", "yes")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"ok":true}"#))
                .unwrap()
        })
        .await;
        let app = test_router(proxy_state(state, &upstream));

        let (status, headers, bytes) = call_with_headers(
            &app,
            "GET",
            "/kobo/kobokey/v1/some/unknown/path?x=1&y=2",
            None,
            &[
                ("authorization", "Bearer abc"),
                ("x-kobo-deviceid", "device-1"),
                ("x-kobo-synctoken", "should-be-dropped"),
                ("cookie", "session=secret"),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("x-kobo-echo").unwrap(), "yes");
        assert_eq!(json(&bytes), serde_json::json!({"ok": true}));

        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let r = &requests[0];
        assert_eq!(r.uri, "/v1/some/unknown/path?x=1&y=2");
        let has = |name: &str| r.headers.iter().any(|(k, _)| k == name);
        assert!(has("authorization"));
        assert!(has("x-kobo-deviceid"));
        assert!(
            !has("x-kobo-synctoken"),
            "sync token dropped without includeSyncToken"
        );
        assert!(!has("cookie"));
    }

    #[tokio::test]
    async fn proxy_state_metadata_and_cover_for_unknown_book() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let (upstream, recorded) = spawn_upstream(|r| {
            let path = r.uri.split('?').next().unwrap_or("");
            let body = match (r.method.as_str(), path) {
                ("GET", "/v1/library/unknown/state") => r#"[{"StatusInfo":{"Status":"Reading"}}]"#,
                ("PUT", "/v1/library/unknown/state") => r#"{"RequestResult":"Success"}"#,
                ("GET", "/v1/library/unknown/metadata") => r#"[{"Title":"Store Book"}]"#,
                _ => r#"{}"#,
            };
            json_response(200, body)
        })
        .await;
        let app = test_router(proxy_state(state, &upstream));

        let (status, _, bytes) =
            call(&app, "GET", "/kobo/kobokey/v1/library/unknown/state", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes)[0]["StatusInfo"]["Status"], "Reading");

        let update = serde_json::json!({
            "ReadingStates": [{
                "EntitlementId": "unknown",
                "LastModified": "2026-09-19T10:00:00Z",
                "CurrentBookmark": {
                    "LastModified": "2026-09-19T10:00:00Z",
                    "ContentSourceProgressPercent": 42.0,
                    "Location": {"Source": "page_1.xhtml", "Type": "KoboSpan", "Value": "kobo.1.1"}
                },
                "Statistics": {"LastModified": "2026-09-19T10:00:00Z"},
                "StatusInfo": {"LastModified": "2026-09-19T10:00:00Z", "Status": "Reading"}
            }]
        });
        let (status, _, bytes) = call(
            &app,
            "PUT",
            "/kobo/kobokey/v1/library/unknown/state",
            Some(update.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes)["RequestResult"], "Success");

        let (status, _, bytes) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/library/unknown/metadata",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes)[0]["Title"], "Store Book");

        // the state update was forwarded with its raw body
        {
            let requests = recorded.lock().unwrap();
            let put = requests
                .iter()
                .find(|r| r.method == "PUT")
                .expect("proxied PUT");
            assert_eq!(put.uri, "/v1/library/unknown/state");
            assert_eq!(put.body, update.to_string().as_bytes());
        }

        // unknown thumbnails redirect to the Kobo CDN (quality variant uses the same URL)
        for uri in [
            "/kobo/kobokey/v1/books/unknown-thumb/thumbnail/48/60/false/image.jpg",
            "/kobo/kobokey/v1/books/unknown-thumb/thumbnail/48/60/80/false/image.jpg",
        ] {
            let (status, headers, _) = call(&app, "GET", uri, None).await;
            assert_eq!(status, StatusCode::TEMPORARY_REDIRECT, "{uri}");
            assert_eq!(
                headers.get("location").unwrap(),
                "https://cdn.kobo.com/book-images/unknown-thumb/48/60/false/image.jpg"
            );
        }
    }

    #[tokio::test]
    async fn proxy_initialization_and_auth_device() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let (upstream, _) = spawn_upstream(|r| {
            let path = r.uri.split('?').next().unwrap_or("");
            let body = match path {
                "/v1/initialization" => {
                    r#"{"Resources":{"account_page":"https://store.example/account","image_host":"https://cdn.example/"}}"#
                }
                "/v1/auth/device" => {
                    r#"{"AccessToken":"store-access","RefreshToken":"store-refresh","TokenType":"Bearer","TrackingId":"t-1","UserKey":"uk-9"}"#
                }
                _ => r#"{}"#,
            };
            json_response(200, body)
        })
        .await;
        let app = test_router(proxy_state(state, &upstream));

        // Resources come from the store; the image templates are rewritten to the local base
        let (status, headers, bytes) =
            call(&app, "GET", "/kobo/kobokey/v1/initialization", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(X_KOBO_APITOKEN).unwrap(), "e30=");
        let body = json(&bytes);
        assert_eq!(
            body["Resources"]["account_page"],
            "https://store.example/account"
        );
        assert!(body["Resources"]["image_url_template"]
            .as_str()
            .unwrap()
            .contains("/kobo/kobokey/v1/books/{ImageId}/thumbnail/"));

        // the store's auth response is returned as-is
        let (status, _, bytes) = call(
            &app,
            "POST",
            "/kobo/kobokey/v1/auth/device",
            Some(r#"{"UserKey":"uk-123"}"#.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes)["AccessToken"], "store-access");
    }

    #[tokio::test]
    async fn proxy_initialization_unauthorized_passthrough() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let (upstream, _) =
            spawn_upstream(|_| json_response(401, r#"{"error":"Unauthorized"}"#)).await;
        let app = test_router(proxy_state(state, &upstream));

        let (status, _, _) = call(&app, "GET", "/kobo/kobokey/v1/initialization", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn proxy_sync_merges_store_results() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        let app = test_router(state.clone());
        // first sync without the proxy to establish a sync point
        let (status, headers, _) = call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let sp1 = bearer_token(&headers)
            .last_successful_sync_point_id
            .clone()
            .unwrap();

        let (upstream, recorded) = spawn_upstream(|_| {
            Response::builder()
                .header("x-kobo-synctoken", "raw-store-token-2")
                .header("x-kobo-sync", "continue")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"[{"ChangedReadingState":{"ReadingState":{"EntitlementId":"store-book"}}}]"#,
                ))
                .unwrap()
        })
        .await;
        let app = test_router(proxy_state(state, &upstream));

        let crafted = KomgaSyncToken {
            raw_kobo_sync_token: "raw-store-token".to_string(),
            last_successful_sync_point_id: Some(sp1.clone()),
            ..Default::default()
        };
        let (status, headers, bytes) = call_with_headers(
            &app,
            "GET",
            "/kobo/kobokey/v1/library/sync",
            None,
            &[("x-kobo-synctoken", &crafted.to_base64())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // komga has no changes; the store event is appended
        let results = json(&bytes);
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0]["ChangedReadingState"]["ReadingState"]["EntitlementId"],
            "store-book"
        );
        // the store asked to continue: the new token carries the ongoing sync point and the
        // store's raw token
        assert_eq!(headers.get(X_KOBO_SYNC).unwrap(), "continue");
        let new_token = bearer_token(&headers);
        assert_eq!(new_token.raw_kobo_sync_token, "raw-store-token-2");
        assert!(new_token.ongoing_sync_point_id.is_some());
        assert_ne!(
            new_token.ongoing_sync_point_id.as_deref(),
            Some(sp1.as_str())
        );

        // the store received the raw sync token, not the Komga-wrapped one
        let requests = recorded.lock().unwrap();
        let sync_req = requests
            .iter()
            .find(|r| r.uri.starts_with("/v1/library/sync"))
            .expect("store sync request");
        let token_header = sync_req
            .headers
            .iter()
            .find(|(k, _)| k == "x-kobo-synctoken")
            .expect("sync token header");
        assert_eq!(token_header.1, "raw-store-token");
    }
}
