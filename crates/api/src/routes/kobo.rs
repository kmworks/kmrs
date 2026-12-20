//! `KoboController.kt`: the Kobo sync endpoints under `/kobo/{authToken}/`.
//!
//! Authentication is the API key in the URL path (see `koboFilterChain` +
//! `UriRegexApiKeyAuthenticationConverter`): `sha512(token)` must match a USER_API_KEY row, and
//! the user needs the KOBO_SYNC role. Requests the local library cannot answer fall back to the
//! bundled noproxy responses, or to the Kobo store when the `koboProxy` setting is on
//! (`service/kobo_proxy.rs`). `convert_kepub` downloads are converted through the external
//! kepubify binary when configured (`service/kepub.rs`).

mod auth;
mod device;
mod files;
mod library;
mod proxy;
mod sync;
#[cfg(test)]
mod test_support;

pub use auth::KoboAuth;
pub use kmrs_service::kobo_proxy::KomgaSyncToken;

use axum::{routing, Router};
use kmrs_service::state::AppState;

const X_KOBO_SYNCTOKEN: &str = "x-kobo-synctoken";
const X_KOBO_SYNC: &str = "x-kobo-sync";
const X_KOBO_APITOKEN: &str = "x-kobo-apitoken";
const X_KOBO_DEVICEID: &str = "x-kobo-deviceid";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/kobo/{authToken}/ping", routing::get(device::ping))
        .route("/kobo/{authToken}/v1/initialization", routing::get(device::initialization))
        .route("/kobo/{authToken}/v1/auth/device", routing::post(device::auth_device))
        .route("/kobo/{authToken}/v1/library/sync", routing::get(sync::sync_library))
        .route(
            "/kobo/{authToken}/v1/library/{bookId}/metadata",
            routing::get(library::get_book_metadata),
        )
        .route("/kobo/{authToken}/v1/library/{bookId}/state", routing::get(library::get_state))
        .route("/kobo/{authToken}/v1/library/{bookId}/state", routing::put(library::update_state))
        .route(
            "/kobo/{authToken}/v1/books/{bookId}/file/epub",
            routing::get(files::get_book_file),
        )
        .route(
            "/kobo/{authToken}/v1/books/{thumbnailId}/thumbnail/{width}/{height}/{isGreyScale}/image.jpg",
            routing::get(files::get_book_cover),
        )
        .route(
            "/kobo/{authToken}/v1/books/{thumbnailId}/thumbnail/{width}/{height}/{quality}/{isGreyScale}/image.jpg",
            routing::get(files::get_book_cover_quality),
        )
        .route("/kobo/{authToken}/v1/analytics/gettests", routing::get(device::analytics_get_tests).post(device::analytics_get_tests))
        .route("/kobo/{authToken}/{*path}", routing::get(proxy::catch_all).put(proxy::catch_all).post(proxy::catch_all).delete(proxy::catch_all).patch(proxy::catch_all))
}
