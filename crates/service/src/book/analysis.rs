//! Media analysis and file/page/KOReader hashing of a book, persisted to its media and book rows.

use super::{analyzer_for, book_path, service_error, BookAction};
use crate::events::DomainEvent;
use crate::state::AppState;
use kmrs_core::model::book::Book;
use kmrs_core::model::book_projection::{BookProjection, KEPUB_DEFAULT};
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::model::read_progress::ReadProgress;
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::book_projection::BookProjectionDao;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::pool::{commit_batch, write_transaction};
use kmrs_media::analyzer::{
    encode_epub_extension_gz, CapturedMetadataSources, EPUB_EXTENSION_CLASS,
};
use kmrs_media::hash::{compute_hashes, compute_koreader_hash};
use std::collections::BTreeSet;

pub fn analyze_and_persist(
    state: &AppState,
    book: &Book,
) -> kmrs_db::Result<(BTreeSet<BookAction>, CapturedMetadataSources)> {
    tracing::info!("Analyze and persist book: {book:?}");
    let library = LibraryDao::new(state.db.clone())
        .find_by_id(&book.library_id)?
        .expect("book references a missing library");
    let analysis = analyzer_for(state).analyze(&book_path(book), library.analyze_dimensions);

    // `KepubConverter`: the size of the on-the-fly kepub conversion is stored for Kobo Sync
    let projection = analysis.kepub_file_size.map(|size| BookProjection {
        book_id: book.id.clone(),
        profile: KEPUB_DEFAULT.to_string(),
        file_size: size as i64,
        created_date: now_utc(),
        last_modified_date: now_utc(),
    });

    let media_dao = MediaDao::new(state.db.clone());
    let previous = media_dao
        .find_by_id(&book.id)?
        .expect("book references a missing media");
    let mut media: Media = analysis.media;
    media.book_id = book.id.clone();
    match &analysis.epub_extension {
        Some(extension) => {
            media.extension_class = Some(EPUB_EXTENSION_CLASS.to_string());
            media.extension_value = Some(
                encode_epub_extension_gz(extension).map_err(|e| service_error(e.to_string()))?,
            );
        }
        None => {
            // jOOQ's update leaves EXTENSION_* untouched when the extension is null
            media.extension_class = previous.extension_class.clone();
            media.extension_value = previous.extension_value.clone();
        }
    }

    // if the number of pages has changed, adjust all read progress for that book
    let adjusted =
        if previous.status == MediaStatus::Outdated && previous.page_count != media.page_count {
            ReadProgressDao::new(state.db.clone())
                .find_by_book(&book.id)?
                .into_iter()
                .map(|p| ReadProgress {
                    page: if p.completed { media.page_count } else { 1 },
                    ..p
                })
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
    if !adjusted.is_empty() {
        tracing::info!("Number of pages differ, adjust read progress for book");
    }

    let mut conn = state.db.rw()?;
    let tx = write_transaction(&mut conn)?;
    if let Some(projection) = &projection {
        BookProjectionDao::new(state.db.clone()).save_on(&tx, projection)?;
    }
    if !adjusted.is_empty() {
        ReadProgressDao::new(state.db.clone()).save_many_on(&tx, &adjusted)?;
    }
    media_dao.update_on(&tx, &media)?;
    commit_batch(tx)?;
    drop(conn);

    let _ = state.events.send(DomainEvent::BookUpdated(book.clone()));

    let actions = if media.status == MediaStatus::Ready {
        [BookAction::GenerateThumbnail, BookAction::RefreshMetadata]
            .into_iter()
            .collect()
    } else {
        BTreeSet::new()
    };
    Ok((actions, analysis.metadata_sources))
}

/// Compute and persist whichever of the file hash and the KOReader hash is missing and
/// enabled on the library. When both are wanted, `compute_hashes` reads the file once and
/// computes both in a single pass, avoiding a second open plus the KOReader sample seeks.
pub fn hash_and_persist(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    let library = LibraryDao::new(state.db.clone())
        .find_by_id(&book.library_id)?
        .expect("book references a missing library");
    let want_file = library.hash_files && book.file_hash.is_empty();
    let want_koreader = library.hash_koreader && book.file_hash_koreader.is_empty();
    if !want_file && !want_koreader {
        tracing::info!("No hashing needed for the book (disabled or already hashed), skipping");
        return Ok(());
    }
    tracing::info!("Hash and persist book: {book:?}");
    let (file_hash, koreader_hash) = compute_hashes(&book_path(book), want_file, want_koreader)
        .map_err(|e| service_error(e.to_string()))?;
    // The early return above already covers the case where neither hash is wanted, and
    // compute_hashes returns Some for every requested hash, so the update is
    // unconditional here; unwrap_or_else keeps a not-requested field untouched.
    BookDao::new(state.db.clone()).update(&Book {
        file_hash: file_hash.unwrap_or_else(|| book.file_hash.clone()),
        file_hash_koreader: koreader_hash.unwrap_or_else(|| book.file_hash_koreader.clone()),
        ..book.clone()
    })?;
    Ok(())
}

pub fn hash_koreader_and_persist(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    let library = LibraryDao::new(state.db.clone())
        .find_by_id(&book.library_id)?
        .expect("book references a missing library");
    if !library.hash_koreader {
        tracing::info!("File hashing for Koreader is disabled for the library, it may have changed since the task was submitted, skipping");
        return Ok(());
    }
    tracing::info!("Hash Koreader and persist book: {book:?}");
    if book.file_hash_koreader.is_empty() {
        let hash =
            compute_koreader_hash(&book_path(book)).map_err(|e| service_error(e.to_string()))?;
        BookDao::new(state.db.clone()).update(&Book {
            file_hash_koreader: hash,
            ..book.clone()
        })?;
    } else {
        tracing::info!("Book already has a Koreader hash, skipping");
    }
    Ok(())
}

pub fn hash_pages_and_persist(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    let library = LibraryDao::new(state.db.clone())
        .find_by_id(&book.library_id)?
        .expect("book references a missing library");
    if !library.hash_pages {
        tracing::info!("Page hashing is disabled for the library, it may have changed since the task was submitted, skipping");
        return Ok(());
    }
    tracing::info!("Hash and persist pages for book: {book:?}");
    let media_dao = MediaDao::new(state.db.clone());
    let media = media_dao
        .find_by_id(&book.id)?
        .expect("book references a missing media");
    let hashed = analyzer_for(state)
        .hash_pages(&book_path(book), &media)
        .map_err(|e| service_error(e.to_string()))?;
    media_dao.update(&hashed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::test_fixtures::{
        fixtures, png_bytes, seed_book, seed_library, seed_series, seed_user, tmpdir,
    };
    use crate::test_support::test_state;
    use kmrs_core::model::book::BookMetadata;
    use kmrs_db::dao::book::BookMetadataDao;
    use std::path::Path;

    fn make_zip(path: &Path, pages: usize) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 1..=pages {
            writer
                .start_file(format!("page-{i:02}.png"), options)
                .unwrap();
            use std::io::Write;
            writer.write_all(&png_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn analyze_and_persist_ready_zip() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );

        let mut rx = state.events.subscribe();
        let (actions, _) = analyze_and_persist(&state, &book).unwrap();
        assert!(actions.contains(&BookAction::GenerateThumbnail));
        assert!(actions.contains(&BookAction::RefreshMetadata));

        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.media_type.as_deref(), Some("application/zip"));
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages.len(), 1);
        assert_eq!(media.pages[0].file_name, "komga.png");
        assert_eq!(media.pages[0].width, Some(48));
        assert_eq!(media.pages[0].height, Some(48));

        let count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM MEDIA_PAGE WHERE BOOK_ID = ?",
                [&book.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);

        assert!(matches!(rx.try_recv(), Ok(DomainEvent::BookUpdated(_))));
    }

    /// The analysis captures the raw ComicInfo.xml bytes while the archive is open, and the
    /// metadata refresh consumes them (no file re-read) and applies the patch to the DB.
    #[test]
    fn analyze_captures_comicinfo_and_refresh_reuses_it() {
        let state = test_state();
        seed_library(&state, "lib1", false);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let book_path = dir.join("comic.cbz");
        let comicinfo = r#"<?xml version="1.0" encoding="UTF-8"?>
<ComicInfo><Title>Captured Title</Title></ComicInfo>"#;
        {
            let file = std::fs::File::create(&book_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            use std::io::Write;
            writer.start_file("page1.png", options).unwrap();
            writer.write_all(&png_bytes()).unwrap();
            writer.start_file("ComicInfo.xml", options).unwrap();
            writer.write_all(comicinfo.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        let file_size = std::fs::metadata(&book_path).unwrap().len() as i64;
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", book_path.display()),
            file_size,
        );

        let (actions, sources) = analyze_and_persist(&state, &book).unwrap();
        assert!(actions.contains(&BookAction::RefreshMetadata));
        let captured = sources
            .comicinfo
            .as_ref()
            .expect("ComicInfo.xml captured during analysis");
        assert_eq!(std::str::from_utf8(captured).unwrap(), comicinfo);

        // make the test falsifiable: strip ComicInfo.xml from the on-disk book, so the
        // refresh can only apply the title if it reused the captured bytes, not the file
        {
            let file = std::fs::File::create(&book_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            use std::io::Write;
            writer.start_file("page1.png", options).unwrap();
            writer.write_all(&png_bytes()).unwrap();
            writer.finish().unwrap();
        }

        // `seed_book` does not create a BOOK_METADATA row (that happens at import time);
        // `refresh_book_metadata` only updates an existing row, so insert the default row
        BookMetadataDao::new(state.db.clone())
            .insert(&BookMetadata {
                book_id: book.id.clone(),
                title: String::new(),
                summary: String::new(),
                number: String::new(),
                number_sort: 0.0,
                release_date: None,
                authors: vec![],
                notable_entities: vec![],
                tags: vec![],
                isbn: String::new(),
                links: vec![],
                title_lock: false,
                summary_lock: false,
                number_lock: false,
                number_sort_lock: false,
                release_date_lock: false,
                authors_lock: false,
                notable_entities_lock: false,
                tags_lock: false,
                isbn_lock: false,
                links_lock: false,
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();

        // refresh with the captured sources must apply the metadata from the in-memory bytes
        crate::metadata::refresh_book_metadata_with_sources(
            &state,
            &book,
            &kmrs_core::task::BookMetadataPatchCapability::all(),
            Some(&sources),
        )
        .unwrap();
        let metadata = BookMetadataDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(metadata.title, "Captured Title");
    }

    #[test]
    fn analyze_and_persist_unsupported_file() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"not a book").unwrap();
        let book = seed_book(&state, "lib1", "s1", &format!("file:{}", txt.display()), 10);

        let (actions, _) = analyze_and_persist(&state, &book).unwrap();
        assert!(actions.is_empty());
        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.status, MediaStatus::Unsupported);
        assert_eq!(media.comment.as_deref(), Some("ERR_1001"));
    }

    #[test]
    fn analyze_and_persist_adjusts_progress_on_page_count_change() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );
        // previous analysis: 5 pages, now outdated
        let media_dao = MediaDao::new(state.db.clone());
        let mut media = media_dao.find_by_id(&book.id).unwrap().unwrap();
        media.status = MediaStatus::Outdated;
        media.page_count = 5;
        media_dao.update(&media).unwrap();

        let user_id = seed_user(&state, "u@x.y");
        let progress_dao = ReadProgressDao::new(state.db.clone());
        progress_dao
            .insert_or_update(&ReadProgress {
                book_id: book.id.clone(),
                user_id: user_id.clone(),
                page: 5,
                completed: true,
                read_date: now_utc(),
                device_id: String::new(),
                device_name: String::new(),
                locator: None,
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();
        let commits = crate::state::commit_counter(&state.db);

        let (_actions, _sources) = analyze_and_persist(&state, &book).unwrap();
        assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);

        let progress = progress_dao
            .find_by_book_and_user(&book.id, &user_id)
            .unwrap()
            .unwrap();
        // completed progress is moved to the new page count (zip has 1 page)
        assert_eq!(progress.page, 1);
        assert!(progress.completed);
    }

    #[test]
    fn hash_and_persist_respects_library_flag() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );

        hash_and_persist(&state, &book).unwrap();
        let hashed = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(hashed.file_hash.len(), 32);

        // disabled at the library level: hash stays empty
        let mut library = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        library.hash_files = false;
        LibraryDao::new(state.db.clone()).update(&library).unwrap();
        let book2 = seed_book(&state, "lib1", "s1", &book.url, 1);
        hash_and_persist(&state, &book2).unwrap();
        let not_hashed = BookDao::new(state.db.clone())
            .find_by_id(&book2.id)
            .unwrap()
            .unwrap();
        assert!(not_hashed.file_hash.is_empty());
    }

    #[test]
    fn hash_and_persist_writes_both_hashes_when_enabled() {
        let state = test_state();
        seed_library(&state, "lib1", true); // hash_files && hash_koreader both enabled
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );

        hash_and_persist(&state, &book).unwrap();
        let hashed = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(hashed.file_hash.len(), 32);
        assert_eq!(hashed.file_hash_koreader.len(), 32);

        // a second run is a no-op for both fields
        hash_and_persist(&state, &hashed).unwrap();
        let again = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(again.file_hash, hashed.file_hash);
        assert_eq!(again.file_hash_koreader, hashed.file_hash_koreader);
    }

    #[test]
    fn hash_koreader_and_persist_writes_hash() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );

        hash_koreader_and_persist(&state, &book).unwrap();
        let hashed = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(hashed.file_hash_koreader.len(), 32);
    }

    #[test]
    fn hash_pages_and_persist_hashes_first_and_last_pages() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let zip_path = dir.join("v01.cbz");
        make_zip(&zip_path, 12);
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            12345,
        );

        let (_actions, _sources) = analyze_and_persist(&state, &book).unwrap();
        hash_pages_and_persist(&state, &book).unwrap();

        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.page_count, 12);
        for (index, page) in media.pages.iter().enumerate() {
            let hashed = !page.file_hash.is_empty();
            if !(3..9).contains(&index) {
                assert!(hashed, "page {index} should be hashed");
            } else {
                assert!(!hashed, "page {index} should not be hashed");
            }
        }
    }
}
