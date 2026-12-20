//! The HTTP surface: komga's REST, OPDS, Kobo and KOReader endpoints, authentication
//! middleware, SSE, outgoing webhooks and the embedded web UI, assembled by [`build_router`].

pub mod auth;
pub mod dto;
pub mod error;
pub mod http;
#[cfg(all(feature = "profiling", unix))]
pub mod profiling;
pub mod routes;
pub mod sse;
pub mod webhook;
#[allow(dead_code)]
mod webpub;
mod webui;

use kmrs_service::state::AppState;
use tower_http::classify::SharedClassifier;
use tower_http::trace::TraceLayer;

pub fn build_router(state: AppState) -> axum::Router {
    let routes = axum::Router::new()
        .merge(routes::claim::router())
        .merge(routes::login::router())
        .merge(routes::oauth2::router())
        .merge(routes::users::router())
        .merge(routes::libraries::router())
        .merge(routes::referential::router())
        .merge(routes::series::router())
        .merge(routes::books::router())
        .merge(routes::collections::router())
        .merge(routes::readlists::router())
        .merge(routes::smartlists::router())
        .merge(routes::tasks::router())
        .merge(routes::komf::router())
        .merge(routes::tracker::router())
        .merge(routes::opds_v1::router())
        .merge(routes::opds_v2::router())
        .merge(routes::openapi::router())
        .merge(routes::kobo::router())
        .merge(routes::koreader::router())
        .merge(routes::syncpoints::router())
        .merge(routes::page_hashes::router())
        .merge(routes::transient_books::router())
        .merge(routes::settings::router())
        .merge(routes::client_settings::router())
        .merge(routes::history::router())
        .merge(routes::stats::router())
        .merge(routes::server::router())
        .merge(routes::announcements::router())
        .merge(routes::releases::router())
        .merge(routes::filesystem::router())
        .merge(routes::fonts::router())
        .merge(routes::actuator::router())
        .merge(sse::router());

    #[cfg(all(feature = "profiling", unix))]
    let routes = routes.merge(profiling::router());

    let app = http::body_limit::apply(routes.fallback(webui::fallback));
    let app = match state.config.body_idle_timeout {
        Some(idle) => http::body_timeout::apply(app, idle),
        None => app,
    };
    let app = app
        .layer(axum::middleware::from_fn(
            http::error_path::error_path_middleware,
        ))
        .layer(axum::middleware::from_fn(http::etag::etag_middleware))
        .layer(axum::middleware::from_fn(
            http::cache::cache_control_middleware,
        ))
        .layer(axum::middleware::from_fn(
            http::www_authenticate::strip_challenge_for_xhr,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        // outside auth, so 401s get the headers too
        .layer(axum::middleware::from_fn(
            http::security_headers::security_headers_middleware,
        ))
        .layer(TraceLayer::new(SharedClassifier::new(
            http::request_trace::FailuresExceptDeliberateRefusals,
        )))
        .layer(axum::middleware::from_fn(http::offload::offload_middleware));

    // outermost: preflight OPTIONS must be answered before the auth middleware runs
    let app = match http::cors::layer(&state.config.cors_allowed_origins) {
        Some(cors) => app.layer(cors),
        None => app,
    };

    app.with_state(state)
}
