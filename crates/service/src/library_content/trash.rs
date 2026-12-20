//! Purge of trashed series and books, and removal of collections and read lists left empty.

use super::{book_path, books_of_series, historical_event, series_path};
use crate::state::AppState;
use kmrs_core::model::history::{HistoricalEvent, HistoricalEventType};
use kmrs_core::model::library::Library;
use kmrs_core::model::series::Series;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::history::HistoricalEventDao;
use kmrs_db::dao::series::SeriesDao;
use kmrs_db::Result;
use std::collections::BTreeSet;

/// `reason` goes into the purge history events: automatic after a scan, or by user request.
pub fn empty_trash(state: &AppState, library: &Library, reason: &str) -> Result<()> {
    tracing::info!("Empty trash for library: {library:?}");
    use kmrs_core::search::*;
    let series_to_delete = SeriesDao::new(state.db.clone()).find_all_by_condition(
        Some(&SearchConditionSeries::AllOf {
            conditions: vec![
                SearchConditionSeries::LibraryId {
                    operator: Equality::Is {
                        value: library.id.clone(),
                    },
                },
                SearchConditionSeries::Deleted {
                    deleted: BooleanOp::IsTrue,
                },
            ],
        }),
        &SearchContext::default(),
    )?;
    let series_refs: Vec<&Series> = series_to_delete.iter().collect();
    let cascaded_books = books_of_series(state, &series_refs)?;
    crate::series::delete_many(state, &series_to_delete)?;
    let mut series_purge_events = vec![];
    // every book of a purged series is destroyed with it, trashed already or not
    for book in &cascaded_books {
        series_purge_events.push(historical_event(
            HistoricalEventType::BookPurged,
            Some(&book.id),
            Some(&book.series_id),
            reason,
            &book_path(book),
        ));
    }
    for series in &series_to_delete {
        series_purge_events.push(historical_event(
            HistoricalEventType::SeriesPurged,
            None,
            Some(&series.id),
            reason,
            &series_path(series),
        ));
    }
    HistoricalEventDao::new(state.db.clone()).insert_many(&series_purge_events)?;

    let books_to_delete = BookDao::new(state.db.clone()).find_all_by_condition(
        Some(&SearchConditionBook::AllOf {
            conditions: vec![
                SearchConditionBook::LibraryId {
                    operator: Equality::Is {
                        value: library.id.clone(),
                    },
                },
                SearchConditionBook::Deleted {
                    deleted: BooleanOp::IsTrue,
                },
            ],
        }),
        &SearchContext::default(),
        &[],
    )?;
    crate::book::delete_many(state, &books_to_delete)?;
    let book_purge_events: Vec<HistoricalEvent> = books_to_delete
        .iter()
        .map(|book| {
            historical_event(
                HistoricalEventType::BookPurged,
                Some(&book.id),
                Some(&book.series_id),
                reason,
                &book_path(book),
            )
        })
        .collect();
    HistoricalEventDao::new(state.db.clone()).insert_many(&book_purge_events)?;
    let series_dao = SeriesDao::new(state.db.clone());
    let mut seen = BTreeSet::new();
    for book in &books_to_delete {
        if seen.insert(book.series_id.clone()) {
            if let Some(series) = series_dao.find_by_id(&book.series_id)? {
                crate::series::sort_books(state, &series)?;
            }
        }
    }

    cleanup_empty_sets(state)
}

pub(super) fn cleanup_empty_sets(state: &AppState) -> Result<()> {
    let settings = state.settings.get();
    if settings.delete_empty_collections {
        crate::collection::delete_empty_collections(state)?;
    }

    if settings.delete_empty_readlists {
        crate::readlist::delete_empty_read_lists(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::DomainEvent;
    use crate::library_content::test_fixtures::{
        all_books, all_series, history_events, library, scan, scan_root, write_file,
    };
    use crate::series::tests::test_state;
    use kmrs_core::time_codec;
    use kmrs_db::dao::collection::CollectionDao;
    use kmrs_db::dao::library::LibraryDao;
    use kmrs_db::dao::readlist::ReadListDao;
    use kmrs_db::dao::settings::SettingsDao;

    #[test]
    fn empty_trash_after_scan_hard_deletes() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        // a non-book file keeps the root from looking like an empty mount point
        write_file(&root, "notes.txt", b"");
        write_file(&root.join("s1"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        std::fs::remove_dir_all(root.join("s1")).unwrap();
        scan(&state, &lib);
        assert!(all_series(&state)
            .into_iter()
            .next()
            .unwrap()
            .deleted_date
            .is_some());

        // enable emptyTrashAfterScan
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE LIBRARY SET EMPTY_TRASH_AFTER_SCAN = 1 WHERE ID = 'lib1'",
                [],
            )
            .unwrap();
        let lib = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        scan(&state, &lib);

        assert!(all_series(&state).is_empty());
        assert!(all_books(&state).is_empty());

        let events = history_events(&state);
        // the already-trashed series is not re-reported by the scan that purges it
        assert_eq!(
            events
                .iter()
                .filter(|e| e.type_ == HistoricalEventType::SeriesTrashed)
                .count(),
            1
        );
        let series_purged: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::SeriesPurged)
            .collect();
        assert_eq!(series_purged.len(), 1);
        assert_eq!(
            series_purged[0]
                .properties
                .get("reason")
                .map(String::as_str),
            Some("Trash emptied automatically after scan")
        );
        // the series' book is trashed and purged alongside it, with its own events
        assert_eq!(
            events
                .iter()
                .filter(|e| e.type_ == HistoricalEventType::BookTrashed)
                .count(),
            1
        );
        let books_purged: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::BookPurged)
            .collect();
        assert_eq!(books_purged.len(), 1);
        assert_eq!(
            books_purged[0].properties.get("reason").map(String::as_str),
            Some("Trash emptied automatically after scan")
        );
    }

    #[test]
    fn manual_empty_trash_records_purged_events() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("s1"), "v01.cbz", b"one");
        let path2 = write_file(&root.join("s1"), "v02.cbz", b"two!");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        std::fs::remove_file(&path2).unwrap();
        scan(&state, &lib);
        let gone = all_books(&state)
            .into_iter()
            .find(|b| b.name == "v02")
            .unwrap();
        assert!(gone.deleted_date.is_some());

        empty_trash(&state, &lib, "Trash emptied by user request").unwrap();

        let events = history_events(&state);
        let purged: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::BookPurged)
            .collect();
        assert_eq!(purged.len(), 1);
        assert_eq!(purged[0].book_id.as_deref(), Some(gone.id.as_str()));
        assert_eq!(
            purged[0].properties.get("reason").map(String::as_str),
            Some("Trash emptied by user request")
        );
        // the series itself survived, so no series purge
        assert!(!events
            .iter()
            .any(|e| e.type_ == HistoricalEventType::SeriesPurged));
    }

    #[test]
    fn cleanup_removes_empty_collections_and_readlists() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("s1"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);

        let settings_dao = SettingsDao::new(state.db.clone());
        settings_dao
            .save_setting_bool("DELETE_EMPTY_COLLECTIONS", true)
            .unwrap();
        settings_dao
            .save_setting_bool("DELETE_EMPTY_READLISTS", true)
            .unwrap();
        state.settings.reload();

        let collection_dao = CollectionDao::new(state.db.clone());
        collection_dao
            .insert(&kmrs_core::model::collection::SeriesCollection {
                id: String::new(),
                name: "empty-col".into(),
                ordered: false,
                series_ids: vec![],
                filtered: false,
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            })
            .unwrap();
        let readlist_dao = ReadListDao::new(state.db.clone());
        readlist_dao
            .insert(&kmrs_core::model::readlist::ReadList {
                id: String::new(),
                name: "empty-rl".into(),
                summary: String::new(),
                ordered: false,
                book_ids: Default::default(),
                filtered: false,
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            })
            .unwrap();

        let mut rx = state.events.subscribe();
        scan(&state, &lib);

        assert!(collection_dao.find_all().unwrap().is_empty());
        assert!(readlist_dao.find_all().unwrap().is_empty());
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(events
            .iter()
            .any(|e| matches!(e, DomainEvent::CollectionDeleted(_))));
        assert!(events
            .iter()
            .any(|e| matches!(e, DomainEvent::ReadListDeleted(_))));
    }
}
