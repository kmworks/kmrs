//! The server without HTTP: configuration, the shared `AppState`, the event bus, credentials
//! and sessions, and the domain services (komga's `domain/service` equivalents) whose
//! lifecycle logic spans DAOs, the filesystem, the task queue, and the event bus.

pub mod auth;
pub mod config;
pub mod events;
pub mod logging;
pub mod search_index;
pub mod settings;
pub mod state;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod thumbnails;
pub mod zip_archive;

pub mod book;
pub mod collection;
pub mod convert;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub mod desktop_update;
pub mod import;
pub mod kepub;
pub mod kobo_proxy;
pub mod komf;
pub mod library;
pub mod library_content;
pub mod maintenance;
pub mod metadata;
pub mod metrics;
pub mod page_hash;
pub mod processor;
pub mod reading_stats;
pub mod readlist;
pub mod scheduler;
pub mod series;
pub mod smart_list;
pub mod sync_point;
pub mod tasks;
pub mod tracker;
pub mod tracker_sync;
pub mod transient_book;
pub mod update_check;
pub mod user;
pub use tasks::{TaskEmitter, TaskNotify};

pub fn io_error(action: &str, path: &std::path::Path, error: std::io::Error) -> kmrs_db::Error {
    let kind = error.kind();
    kmrs_db::Error::Io(std::io::Error::new(
        kind,
        format!("{action} {}: {error}", path.display()),
    ))
}

/// Shown when `[libraries] allow-file-deletion = false` refuses an API call or a queued task.
pub const FILE_DELETION_DISABLED: &str =
    "File deletion is disabled in the server configuration (allow-file-deletion = false)";

pub fn remove_file_if_exists(action: &str, path: &std::path::Path) -> kmrs_db::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(action, path, e)),
    }
}

pub fn remove_dir_if_exists(action: &str, path: &std::path::Path) -> kmrs_db::Result<bool> {
    match std::fs::remove_dir(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(action, path, e)),
    }
}

pub fn read_dir_if_exists(
    action: &str,
    path: &std::path::Path,
) -> kmrs_db::Result<Option<std::fs::ReadDir>> {
    match std::fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(action, path, e)),
    }
}
