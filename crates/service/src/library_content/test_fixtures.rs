//! Library rows, scan roots and table snapshots shared by the library scan tests.

use crate::library_content::scan_root_folder;
use crate::state::AppState;
use kmrs_core::model::book::Book;
use kmrs_core::model::library::Library;
use kmrs_core::model::series::Series;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::history::HistoricalEventDao;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dao::series::SeriesDao;
use kmrs_db::pool::Database;
use kmrs_media::scanner::path_to_url;
use std::path::{Path, PathBuf};

pub(super) fn library(db: &Database, id: &str, root: &Path) -> Library {
    db.rw()
        .unwrap()
        .execute(
            "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, 'L', ?)",
            rusqlite::params![id, path_to_url(root)],
        )
        .unwrap();
    LibraryDao::new(db.clone()).find_by_id(id).unwrap().unwrap()
}

/// The scan root must not be dot-prefixed (komga skips dot directories), and tempfile's
/// own directory is: use a plain subdirectory instead
pub(super) fn scan_root(tmp: &tempfile::TempDir) -> PathBuf {
    let root = tmp.path().join("library-root");
    std::fs::create_dir_all(&root).unwrap();
    root
}

pub(super) fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

pub(super) fn scan(state: &AppState, lib: &Library) {
    scan_root_folder(state, lib, false).unwrap();
}

pub(super) fn all_books(state: &AppState) -> Vec<Book> {
    BookDao::new(state.db.clone()).find_all().unwrap()
}

pub(super) fn all_series(state: &AppState) -> Vec<Series> {
    SeriesDao::new(state.db.clone()).find_all().unwrap()
}

pub(super) fn history_events(state: &AppState) -> Vec<kmrs_core::model::history::HistoricalEvent> {
    HistoricalEventDao::new(state.db.clone())
        .find_all_paged(&kmrs_db::dto_dao::PageRequest {
            page: 0,
            size: 100,
            unpaged: true,
            sort: vec![],
        })
        .unwrap()
        .items
}
