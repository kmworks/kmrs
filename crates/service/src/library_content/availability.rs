//! Whether a library root holds anything to scan, and recovery of libraries flagged unavailable.

use crate::events::DomainEvent;
use crate::state::AppState;
use kmrs_core::model::library::Library;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::Result;
use std::path::Path;

/// `Some(true)` when a library root has at least one visible (not dot-prefixed)
/// entry, `Some(false)` when it has none, `None` when it cannot be listed (missing,
/// not a folder, no permission). A mount point with nothing mounted on it is an
/// empty folder, and scanning it as a library without content would trash every
/// series. Dot-prefixed entries do not count: scans skip them, and file browsers
/// leave them behind (`.DS_Store`).
pub(super) fn root_has_visible_entry(root: &Path) -> Option<bool> {
    let mut entries = std::fs::read_dir(root).ok()?;
    Some(entries.any(|entry| {
        entry.is_ok_and(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
    }))
}

/// Whether a library root holds something to scan.
fn root_available(root: &Path) -> bool {
    root_has_visible_entry(root) == Some(true)
}

/// Clears the unavailable flag of libraries whose root holds something again. A scan
/// stops before touching anything while the root is unavailable, so nothing needs
/// repairing: the regular schedule picks up changes on disk, and a library with
/// periodic scans disabled is not scanned behind the user's back.
pub fn recover_unavailable_libraries(state: &AppState) -> Result<()> {
    let dao = LibraryDao::new(state.db.clone());
    for library in dao.find_all()? {
        if library.unavailable_date.is_none()
            || !root_available(Path::new(&kmrs_core::dto::url_to_file_path(&library.root)))
        {
            continue;
        }
        // re-read before writing: listing a slow root may have raced a settings change,
        // and a new root gets its own rescan
        let Some(current) = dao.find_by_id(&library.id)? else {
            continue;
        };
        if current.unavailable_date.is_none() || current.root != library.root {
            continue;
        }
        tracing::info!("Library {} is available again", current.name);
        let updated = Library {
            unavailable_date: None,
            ..current
        };
        dao.update(&updated)?;
        let _ = state.events.send(DomainEvent::LibraryUpdated(updated));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_content::scan_root_folder;
    use crate::library_content::test_fixtures::{library, scan, scan_root, write_file};
    use crate::series::tests::test_state;

    #[test]
    fn root_counts_only_visible_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        assert_eq!(root_has_visible_entry(&root.join("missing")), None);
        assert_eq!(root_has_visible_entry(&root), Some(false));
        write_file(&root, ".DS_Store", b"");
        assert_eq!(root_has_visible_entry(&root), Some(false));
        write_file(&root, "notes.txt", b"");
        assert_eq!(root_has_visible_entry(&root), Some(true));
    }

    #[test]
    fn recovered_root_clears_the_unavailable_flag_without_a_scan() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("Series A"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        std::fs::remove_dir_all(root.join("Series A")).unwrap();
        scan_root_folder(&state, &lib, false).unwrap_err();
        let unavailable = |state: &AppState| {
            LibraryDao::new(state.db.clone())
                .find_by_id("lib1")
                .unwrap()
                .unwrap()
                .unavailable_date
                .is_some()
        };
        assert!(unavailable(&state));

        // still empty: the flag stays
        recover_unavailable_libraries(&state).unwrap();
        assert!(unavailable(&state));

        // the drive is back: the flag clears, clients hear about it, and nothing is scanned
        write_file(&root.join("Series A"), "v01.cbz", b"one");
        let queued = || {
            kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
                .count()
                .unwrap()
        };
        let queued_before = queued();
        let mut rx = state.events.subscribe();
        recover_unavailable_libraries(&state).unwrap();
        assert!(!unavailable(&state));
        assert!(std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, DomainEvent::LibraryUpdated(_))));
        assert_eq!(queued(), queued_before);
    }
}
