//! `BookLifecycle.kt`: analysis/hash/thumbnail persistence and file deletion for books.
//!
//! Read-progress marking and page serving are intentionally out of scope here (implemented in
//! the M3 endpoints and `kmrs_media::container`).
#![allow(dead_code)] // consumers land with the task processor (M4)

use crate::state::AppState;
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::book::Book;
use kmrs_media::analyzer::Analyzer;
use std::path::PathBuf;

mod analysis;
mod deletion;
#[cfg(test)]
mod test_fixtures;
mod thumbnail;

pub use analysis::{
    analyze_and_persist, hash_and_persist, hash_koreader_and_persist, hash_pages_and_persist,
};
pub use deletion::{
    delete_book_files, delete_book_or_series_files, delete_many, delete_one, soft_delete_many,
};
pub use thumbnail::{
    add_thumbnail_for_book, delete_thumbnail_for_book, find_book_thumbnails_to_regenerate,
    generate_thumbnail_and_persist, get_thumbnail, get_thumbnail_bytes,
    get_thumbnail_bytes_by_thumbnail_id, get_thumbnail_bytes_original, thumbnail_bytes,
    thumbnails_house_keeping,
};

/// `BookAction.kt`
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BookAction {
    GenerateThumbnail,
    RefreshMetadata,
}

/// `MarkSelectedPreference.kt`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkSelectedPreference {
    Yes,
    No,
    IfNoneOrGenerated,
}

/// The service signatures are fixed to `kmrs_db::Result`; business-level failures
/// (validation, IO) are surfaced through the DB error channel for callers to map.
fn service_error(message: impl Into<String>) -> kmrs_db::Error {
    kmrs_db::Error::Db(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error {
            code: rusqlite::ErrorCode::Unknown,
            extended_code: 0,
        },
        Some(message.into()),
    ))
}

fn analyzer_for(state: &AppState) -> Analyzer {
    Analyzer::new(
        state.config.page_hashing,
        state.settings.get().thumbnail_size.max_edge(),
        state.config.epub_divina_letter_count_threshold,
        state.kepub.kepubify_path(&state.config),
    )
}

fn book_path(book: &Book) -> PathBuf {
    PathBuf::from(url_to_file_path(&book.url))
}
