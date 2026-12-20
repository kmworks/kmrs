//! `OpdsController.kt` and `OpdsCommonController.kt`: the OPDS v1.2 API (Atom XML).
//!
//! The Atom documents are serialized by hand to match Jackson XML's output exactly:
//! no XML declaration, only `xmlns` on the root (the pse namespace is declared inline
//! on each page-streaming link), `type`/`rel`/`href` attribute order for plain links,
//! and Jackson's escaping rules.

mod atom;
mod book_media;
mod books;
mod catalog;
mod collections;
mod feed;
mod libraries;
mod readlists;
mod series;
mod smart_lists;
#[cfg(test)]
mod test_support;
mod urls;

use axum::{routing, Router};
use kmrs_service::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/opds/v1.2/catalog", routing::get(catalog::get_catalog))
        .route("/opds/v1.2/search", routing::get(catalog::get_search))
        .route("/opds/v1.2/ondeck", routing::get(books::get_on_deck))
        .route(
            "/opds/v1.2/keep-reading",
            routing::get(books::get_keep_reading),
        )
        .route("/opds/v1.2/series", routing::get(series::get_all_series))
        .route(
            "/opds/v1.2/series/latest",
            routing::get(series::get_latest_series),
        )
        .route(
            "/opds/v1.2/books/latest",
            routing::get(books::get_latest_books),
        )
        .route(
            "/opds/v1.2/libraries",
            routing::get(libraries::get_libraries),
        )
        .route(
            "/opds/v1.2/collections",
            routing::get(collections::get_collections),
        )
        .route(
            "/opds/v1.2/readlists",
            routing::get(readlists::get_readlists),
        )
        .route(
            "/opds/v1.2/smart-lists",
            routing::get(smart_lists::get_smart_lists),
        )
        .route(
            "/opds/v1.2/smart-lists/{id}",
            routing::get(smart_lists::get_one_smart_list),
        )
        .route(
            "/opds/v1.2/publishers",
            routing::get(series::get_publishers),
        )
        .route(
            "/opds/v1.2/series/{id}",
            routing::get(series::get_one_series),
        )
        .route(
            "/opds/v1.2/libraries/{id}",
            routing::get(libraries::get_one_library),
        )
        .route(
            "/opds/v1.2/collections/{id}",
            routing::get(collections::get_one_collection),
        )
        .route(
            "/opds/v1.2/readlists/{id}",
            routing::get(readlists::get_one_readlist),
        )
        .route(
            "/opds/v1.2/books/{bookId}/thumbnail/small",
            routing::get(book_media::get_book_thumbnail_small),
        )
        .route(
            "/opds/v1.2/books/{bookId}/thumbnail",
            routing::get(book_media::get_book_thumbnail),
        )
        // OpdsCommonController serves the v2 thumbnail from this same handler
        .route(
            "/opds/v2/books/{bookId}/thumbnail",
            routing::get(book_media::get_book_thumbnail),
        )
        .route(
            "/opds/v1.2/books/{bookId}/file/{*rest}",
            routing::get(book_media::download_book_file),
        )
        .route(
            "/opds/v1.2/books/{bookId}/pages/{pageNumber}",
            routing::get(book_media::get_book_page_opds),
        )
}
