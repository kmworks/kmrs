//! The OPDS authentication document and the 401 entry point that serves it to
//! unauthenticated requests.

use super::dto::{AuthenticationDocumentDto, AuthenticationFlowDto, LabelsDto};
use super::links::url_builder;
use super::{rel, MEDIATYPE_OPDS_AUTHENTICATION_JSON};
use crate::auth::MaybeAuth;
use crate::http::base_url::base_url;
use crate::webpub::WPLinkDto;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_service::state::AppState;

fn generate_opds_auth_document(base: &str) -> AuthenticationDocumentDto {
    AuthenticationDocumentDto {
        authentication: vec![AuthenticationFlowDto {
            type_: "http://opds-spec.org/auth/basic".to_string(),
            labels: Some(LabelsDto {
                login: Some("Email".to_string()),
                password: Some("Password".to_string()),
            }),
            links: vec![],
        }],
        title: "Komga".to_string(),
        id: url_builder(base, "auth"),
        description: Some("Enter your email and password to authenticate.".to_string()),
        links: vec![
            WPLinkDto {
                rel: Some("help".to_string()),
                href: Some("https://komga.org".to_string()),
                ..Default::default()
            },
            WPLinkDto {
                rel: Some("logo".to_string()),
                href: Some(format!("{base}/android-chrome-512x512.png")),
                ..Default::default()
            },
        ],
    }
}

/// `OpdsAuthenticationEntryPoint`: 401 with the auth document body and the three headers.
fn unauthorized_auth_document(parts: &axum::http::request::Parts, state: &AppState) -> Response {
    let base = base_url(parts, &state.config);
    let mut response = Json(generate_opds_auth_document(&base)).into_response();
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_OPDS_AUTHENTICATION_JSON),
    );
    headers.insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Realm\""),
    );
    headers.insert(
        header::LINK,
        HeaderValue::from_str(&format!(
            "<{base}/opds/v2/auth>; rel=\"{}\"; type=\"{MEDIATYPE_OPDS_AUTHENTICATION_JSON}\"",
            rel::AUTH
        ))
        .expect("valid link header"),
    );
    response
}

pub(super) fn require_auth<'a>(
    auth: &'a MaybeAuth,
    parts: &axum::http::request::Parts,
    state: &AppState,
) -> Result<&'a crate::auth::Auth, Box<Response>> {
    auth.0
        .as_ref()
        .ok_or_else(|| Box::new(unauthorized_auth_document(parts, state)))
}

pub(super) async fn get_auth_document(State(state): State<AppState>, request: Request) -> Response {
    let (parts, _body) = request.into_parts();
    let base = base_url(&parts, &state.config);
    let mut response = Json(generate_opds_auth_document(&base)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_OPDS_AUTHENTICATION_JSON),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::collections::tests::{call, get, seed_base, test_state};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::json;
    use axum::body::Body;

    #[tokio::test]
    async fn auth_document_shape() {
        let state = test_state();
        seed_base(&state.db);
        let (status, headers, body) = call(&state, router(), get("/opds/v2/auth", "nope")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CONTENT_TYPE].to_str().unwrap(),
            "application/opds-authentication+json"
        );
        let doc = json(&body);
        assert_eq!(doc["title"], "Komga");
        assert_eq!(
            doc["description"],
            "Enter your email and password to authenticate."
        );
        assert_eq!(doc["id"], "http://localhost/opds/v2/auth");
        assert_eq!(
            doc["authentication"][0]["type"],
            "http://opds-spec.org/auth/basic"
        );
        assert_eq!(doc["authentication"][0]["labels"]["login"], "Email");
        assert_eq!(doc["authentication"][0]["labels"]["password"], "Password");
        assert_eq!(doc["links"][0]["rel"], "help");
        assert_eq!(doc["links"][0]["href"], "https://komga.org");
        assert_eq!(doc["links"][1]["rel"], "logo");
        assert_eq!(
            doc["links"][1]["href"],
            "http://localhost/android-chrome-512x512.png"
        );
    }

    #[tokio::test]
    async fn unauthorized_returns_auth_document() {
        let state = test_state();
        seed_base(&state.db);
        let request = Request::builder()
            .uri("/opds/v2/catalog")
            .body(Body::empty())
            .unwrap();
        let (status, headers, body) = call(&state, router(), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            headers[header::CONTENT_TYPE].to_str().unwrap(),
            "application/opds-authentication+json"
        );
        assert_eq!(
            headers[header::WWW_AUTHENTICATE].to_str().unwrap(),
            "Basic realm=\"Realm\""
        );
        assert_eq!(
            headers[header::LINK].to_str().unwrap(),
            "<http://localhost/opds/v2/auth>; rel=\"http://opds-spec.org/auth/document\"; type=\"application/opds-authentication+json\""
        );
        let doc = json(&body);
        assert_eq!(doc["title"], "Komga");
        assert_eq!(
            doc["authentication"][0]["type"],
            "http://opds-spec.org/auth/basic"
        );
    }
}
