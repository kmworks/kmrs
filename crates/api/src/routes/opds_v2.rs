//! OPDS v2 endpoints (`Opds2Controller.kt`): JSON feeds, the authentication document,
//! WebPub manifests, and the 401 entry-point behavior for `/opds/v2/**`.
//!
//! WebPub DTOs and publication generation come from `crate::webpub` (the shared port of
//! `WebPubGenerator.kt` / `OpdsGenerator.kt`).

mod auth;
mod collections;
mod dto;
mod feed;
mod libraries;
mod links;
mod list_feeds;
mod manifest;
mod pages;
mod readlists;
mod search;
mod series;
mod smart_lists;
#[cfg(test)]
mod test_support;

use axum::{routing::get, Router};
use kmrs_service::state::AppState;

pub use dto::{
    AuthenticationDocumentDto, AuthenticationFlowDto, FacetDto, FeedDto, FeedGroupDto,
    FeedMetadataDto, LabelsDto,
};

// `interfaces/api/dto/Constants.kt`, `OpdsLinkRel.kt`

const MEDIATYPE_OPDS_JSON: &str = "application/opds+json";
const MEDIATYPE_OPDS_PUBLICATION_JSON: &str = "application/opds-publication+json";
const MEDIATYPE_OPDS_AUTHENTICATION_JSON: &str = "application/opds-authentication+json";
const MEDIATYPE_DIVINA_JSON: &str = "application/divina+json";
const MEDIATYPE_WEBPUB_JSON: &str = "application/webpub+json";
const MEDIATYPE_PROGRESSION_JSON: &str = "application/vnd.readium.progression+json";
const PROFILE_DIVINA: &str = "https://readium.org/webpub-manifest/profiles/divina";
const PROFILE_EPUB: &str = "https://readium.org/webpub-manifest/profiles/epub";
const PROFILE_PDF: &str = "https://readium.org/webpub-manifest/profiles/pdf";
const REL_PROGRESSION_API: &str = "http://www.cantook.com/api/progression";
const WEBPUB_CONTEXT: &str = "https://readium.org/webpub-manifest/context.jsonld";

mod rel {
    pub const START: &str = "start";
    pub const PREVIOUS: &str = "previous";
    pub const NEXT: &str = "next";
    pub const SELF: &str = "self";
    pub const SEARCH: &str = "search";
    pub const SUBSECTION: &str = "subsection";
    pub const ACQUISITION: &str = "http://opds-spec.org/acquisition";
    pub const AUTH: &str = "http://opds-spec.org/auth/document";
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/opds/v2/auth", get(auth::get_auth_document))
        .route(
            "/opds/v2/catalog",
            get(libraries::get_libraries_recommended_root),
        )
        .route(
            "/opds/v2/libraries",
            get(libraries::get_libraries_recommended_root),
        )
        .route(
            "/opds/v2/libraries/{id}",
            get(libraries::get_libraries_recommended),
        )
        .route(
            "/opds/v2/libraries/keep-reading",
            get(list_feeds::get_keep_reading_root),
        )
        .route(
            "/opds/v2/libraries/{id}/keep-reading",
            get(list_feeds::get_keep_reading),
        )
        .route(
            "/opds/v2/libraries/on-deck",
            get(list_feeds::get_on_deck_root),
        )
        .route(
            "/opds/v2/libraries/{id}/on-deck",
            get(list_feeds::get_on_deck),
        )
        .route(
            "/opds/v2/libraries/books/latest",
            get(list_feeds::get_latest_books_root),
        )
        .route(
            "/opds/v2/libraries/{id}/books/latest",
            get(list_feeds::get_latest_books),
        )
        .route(
            "/opds/v2/libraries/series/latest",
            get(list_feeds::get_latest_series_root),
        )
        .route(
            "/opds/v2/libraries/{id}/series/latest",
            get(list_feeds::get_latest_series),
        )
        .route(
            "/opds/v2/libraries/browse",
            get(libraries::get_libraries_browse_root),
        )
        .route(
            "/opds/v2/libraries/{id}/browse",
            get(libraries::get_libraries_browse),
        )
        .route(
            "/opds/v2/libraries/collections",
            get(collections::get_libraries_collections_root),
        )
        .route(
            "/opds/v2/libraries/{id}/collections",
            get(collections::get_libraries_collections),
        )
        .route(
            "/opds/v2/collections/{id}",
            get(collections::get_one_collection),
        )
        .route(
            "/opds/v2/libraries/readlists",
            get(readlists::get_libraries_readlists_root),
        )
        .route(
            "/opds/v2/libraries/{id}/readlists",
            get(readlists::get_libraries_readlists),
        )
        .route("/opds/v2/readlists/{id}", get(readlists::get_one_readlist))
        .route(
            "/opds/v2/smart-lists",
            get(smart_lists::get_smart_lists_root),
        )
        .route(
            "/opds/v2/smart-lists/{id}",
            get(smart_lists::get_one_smart_list),
        )
        .route("/opds/v2/series/{id}", get(series::get_one_series))
        .route("/opds/v2/search", get(search::get_search_results))
        .route(
            "/opds/v2/books/{bookId}/pages/{pageNumber}",
            get(pages::get_book_page),
        )
        .route(
            "/opds/v2/books/{bookId}/manifest",
            get(manifest::get_webpub_manifest),
        )
        .route(
            "/opds/v2/books/{bookId}/manifest/epub",
            get(manifest::get_webpub_manifest_epub),
        )
        .route(
            "/opds/v2/books/{bookId}/manifest/pdf",
            get(manifest::get_webpub_manifest_pdf),
        )
        .route(
            "/opds/v2/books/{bookId}/manifest/divina",
            get(manifest::get_webpub_manifest_divina),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::collections::tests::{call, get, seed_base, test_state, USER_KEY};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn restricted_user_forbidden_and_not_found() {
        let state = test_state();
        seed_base(&state.db);
        // user@x.y shares only l1
        let (status, _, _) = call(&state, router(), get("/opds/v2/libraries/l2", USER_KEY)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = call(&state, router(), get("/opds/v2/series/s3", USER_KEY)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // c2's only series (s3) is in l2: collection is invisible -> 404
        let (status, _, _) = call(&state, router(), get("/opds/v2/collections/c2", USER_KEY)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
