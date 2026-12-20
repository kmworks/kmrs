//! `LibraryContentLifecycle.kt`: library scan orchestration (soft-delete of vanished content,
//! restore of moved/renamed content by hash, sidecar tracking, trash handling).

use crate::state::AppState;
use kmrs_core::model::book::Book;
use kmrs_core::model::history::{HistoricalEvent, HistoricalEventType};
use kmrs_core::model::series::Series;
use kmrs_core::time_codec;
use kmrs_db::dao::book::BookDao;
use kmrs_db::Result;
use kmrs_media::scanner::ScanError;
use std::path::{Path, PathBuf};

mod availability;
mod foreign_urls;
mod restore;
mod scan;
#[cfg(test)]
mod test_fixtures;
mod trash;

pub use availability::recover_unavailable_libraries;
pub use scan::scan_root_folder;
pub use trash::empty_trash;

#[derive(Debug, thiserror::Error)]
pub enum ScanRootError {
    #[error(transparent)]
    Db(#[from] kmrs_db::Error),
    #[error(transparent)]
    Scan(#[from] ScanError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type ScanRootResult<T> = std::result::Result<T, ScanRootError>;

fn book_path(book: &Book) -> PathBuf {
    PathBuf::from(kmrs_core::dto::url_to_file_path(&book.url))
}

fn series_path(series: &Series) -> PathBuf {
    PathBuf::from(kmrs_core::dto::url_to_file_path(&series.url))
}

/// Local twin of the helpers in book.rs/convert.rs/import.rs: scan deletions and trash purges are
/// recorded here, not inside `soft_delete_many`/`delete_many` — those also serve moves, restores,
/// and library deletion, where a "trashed/purged" event would misreport what happened.
fn historical_event(
    type_: HistoricalEventType,
    book_id: Option<&str>,
    series_id: Option<&str>,
    reason: &str,
    name: &Path,
) -> HistoricalEvent {
    HistoricalEvent {
        id: String::new(),
        type_,
        book_id: book_id.map(str::to_string),
        series_id: series_id.map(str::to_string),
        properties: [
            ("reason".to_string(), reason.to_string()),
            ("name".to_string(), name.display().to_string()),
        ]
        .into_iter()
        .collect(),
        timestamp: time_codec::now_utc(),
    }
}

fn books_of_series(state: &AppState, series: &[&Series]) -> Result<Vec<Book>> {
    if series.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<String> = series.iter().map(|s| s.id.clone()).collect();
    BookDao::new(state.db.clone()).find_all_by_series_ids(&ids)
}
