//! Book thumbnails: generation, user uploads, selection housekeeping, and byte retrieval.

use super::{analyzer_for, book_path, service_error, MarkSelectedPreference};
use crate::config::ThumbnailStorage;
use crate::events::DomainEvent;
use crate::state::AppState;
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::book::Book;
use kmrs_core::model::thumbnail::{Dimension, ThumbnailBook, ThumbnailType};
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::thumbnail::ThumbnailBookDao;
use kmrs_db::pool::{commit_batch, write_transaction};
use kmrs_media::image::{self, ImageType};
use kmrs_media::PageContent;
use std::path::Path;

/// `ThumbnailBook.exists()`: a URL-backed thumbnail must point to an existing file;
/// a blob-backed one always exists.
fn thumbnail_exists(thumbnail: &ThumbnailBook) -> bool {
    match &thumbnail.url {
        Some(url) => Path::new(&url_to_file_path(url)).exists(),
        None => thumbnail.thumbnail.is_some(),
    }
}

/// Downscales the stored generated thumbnail when it is a sufficient source, avoiding a
/// book-file open. Upscaling is never done; any miss (no stored generated thumbnail,
/// unknown dimension, stale or unreadable bytes) returns false so the caller falls back
/// to source extraction.
fn try_downscale_stored_thumbnail(state: &AppState, book: &Book) -> bool {
    let target = state.settings.get().thumbnail_size.max_edge();
    let dao = ThumbnailBookDao::new(state.db.clone());
    let existing = match dao.find_all_by_book_id_and_type(&book.id, ThumbnailType::Generated) {
        Ok(existing) => existing,
        Err(e) => {
            tracing::warn!("cannot list stored thumbnails of book {}: {e}", book.id);
            return false;
        }
    };
    let stored = existing.iter().find(|t| {
        t.dimension.width.max(t.dimension.height) >= target as i32
        // a thumbnail older than the file's last modification may predate a file
        // replacement, and is not trusted as a source
        && t.last_modified_date >= book.file_last_modified
    });
    let Some(stored) = stored else { return false };
    let Ok(Some(content)) = thumbnail_bytes(stored, None, &book.id) else {
        return false;
    };
    let resized = match image::resize(&content.bytes, ImageType::Jpeg, target) {
        Ok(resized) => resized,
        Err(e) => {
            tracing::warn!("downscale stored thumbnail of book {} failed: {e}", book.id);
            return false;
        }
    };
    // already at the target: resize returned the stored bytes unchanged, no need to
    // churn the row (new id, refreshed dates, ThumbnailBookAdded event)
    if resized == content.bytes {
        return true;
    }
    persist_generated_thumbnail(state, book, resized)
}

fn persist_generated_thumbnail(state: &AppState, book: &Book, bytes: Vec<u8>) -> bool {
    let (w, h) = image::get_dimension(&bytes).unwrap_or((0, 0));
    let file_size = bytes.len() as i64;
    let thumbnail = ThumbnailBook {
        id: String::new(),
        book_id: book.id.clone(),
        thumbnail: Some(bytes),
        url: None,
        selected: false,
        type_: ThumbnailType::Generated,
        media_type: ImageType::Jpeg.media_type().into(),
        file_size,
        dimension: Dimension {
            width: w as i32,
            height: h as i32,
        },
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    match add_thumbnail_for_book(state, thumbnail, MarkSelectedPreference::IfNoneOrGenerated) {
        Ok(_) => true,
        Err(e) => {
            tracing::error!("Error while creating thumbnail: {e}");
            false
        }
    }
}

/// `BookLifecycle.generateThumbnailAndPersist`.
///
/// kmrs deviation: with `reuse_stored` (only set for user-initiated regenerations, via a
/// one-shot `THUMBNAIL_REUSE` marker written by the `FindBookThumbnailsToRegenerate`
/// expansion), a stored generated thumbnail that is still at least as large as the
/// configured size is downscaled in place of reopening the book file. Regenerations
/// derived from analysis (e.g. after a book file replacement) always re-read the file,
/// like komga, so a changed cover is picked up.
pub fn generate_thumbnail_and_persist(
    state: &AppState,
    book: &Book,
    reuse_stored: bool,
) -> kmrs_db::Result<()> {
    tracing::info!("Generate thumbnail and persist for book: {book:?}");
    if reuse_stored && try_downscale_stored_thumbnail(state, book) {
        return Ok(());
    }
    let media = MediaDao::new(state.db.clone())
        .find_by_id(&book.id)?
        .expect("book references a missing media");
    match analyzer_for(state).generate_thumbnail(&book_path(book), &media) {
        Ok(generated) => {
            persist_generated_thumbnail(state, book, generated.bytes);
        }
        Err(error @ kmrs_media::MediaError::NoThumbnail) => {
            tracing::warn!("No thumbnail or poster found: {error}");
        }
        Err(e) => tracing::error!("Error while creating thumbnail: {e}"),
    }
    Ok(())
}

pub fn add_thumbnail_for_book(
    state: &AppState,
    thumbnail: ThumbnailBook,
    mark_selected: MarkSelectedPreference,
) -> kmrs_db::Result<ThumbnailBook> {
    let dao = ThumbnailBookDao::new(state.db.clone());
    let mut thumbnail = if thumbnail.id.is_empty() {
        ThumbnailBook {
            id: state.tsid.create_string(),
            ..thumbnail
        }
    } else {
        thumbnail
    };
    // file storage: offload the bytes first, the row then carries only the URL
    if state.config.thumbnail_storage == ThumbnailStorage::File {
        if let Some(bytes) = thumbnail.thumbnail.take() {
            let url = crate::thumbnails::write(
                &crate::thumbnails::thumbnails_dir(&state.config.config_dir),
                crate::thumbnails::ThumbnailKind::Book,
                &thumbnail.id,
                &thumbnail.media_type,
                &bytes,
            )?;
            thumbnail.url = Some(url);
        }
    }

    let to_insert = ThumbnailBook {
        selected: false,
        ..thumbnail.clone()
    };
    let mut replaced_urls = vec![];
    let mut conn = state.db.rw()?;
    let tx = write_transaction(&mut conn)?;
    match thumbnail.type_ {
        // only one generated thumbnail is allowed
        ThumbnailType::Generated => {
            let replaced = dao.find_all_by_book_id_and_type_on(
                &tx,
                &thumbnail.book_id,
                ThumbnailType::Generated,
            )?;
            dao.delete_by_book_id_and_type_on(&tx, &thumbnail.book_id, ThumbnailType::Generated)?;
            replaced_urls = replaced.into_iter().filter_map(|t| t.url).collect();
            dao.insert_on(&tx, &to_insert)?;
        }
        ThumbnailType::Sidecar => {
            for existing in dao.find_all_by_book_id_and_type_on(
                &tx,
                &thumbnail.book_id,
                ThumbnailType::Sidecar,
            )? {
                if existing.url == thumbnail.url {
                    dao.delete_on(&tx, &existing.id)?;
                }
            }
            dao.insert_on(&tx, &to_insert)?;
        }
        ThumbnailType::UserUploaded => {
            dao.insert_on(&tx, &to_insert)?;
        }
    }

    let selected = match mark_selected {
        MarkSelectedPreference::Yes => true,
        MarkSelectedPreference::IfNoneOrGenerated => {
            match dao.find_selected_by_book_id_on(&tx, &thumbnail.book_id)? {
                None => true,
                Some(selected) => selected.type_ == ThumbnailType::Generated,
            }
        }
        MarkSelectedPreference::No => false,
    };

    if selected {
        dao.mark_selected_on(&tx, &thumbnail)?;
    }
    commit_batch(tx)?;
    drop(conn);

    // Keep filesystem work outside the writer transaction: slow mounts must not
    // extend the lock, and a rollback must not restore rows whose files are gone.
    crate::thumbnails::remove_managed_files(state, replaced_urls.iter().map(String::as_str));
    if !selected {
        thumbnails_house_keeping(state, &thumbnail.book_id)?;
    }

    let new_thumbnail = ThumbnailBook {
        selected,
        ..thumbnail
    };
    let _ = state
        .events
        .send(DomainEvent::ThumbnailBookAdded(new_thumbnail.clone()));
    Ok(new_thumbnail)
}

pub fn delete_thumbnail_for_book(
    state: &AppState,
    thumbnail: &ThumbnailBook,
) -> kmrs_db::Result<()> {
    if thumbnail.type_ != ThumbnailType::UserUploaded {
        return Err(service_error("Only uploaded thumbnails can be deleted"));
    }
    ThumbnailBookDao::new(state.db.clone()).delete(&thumbnail.id)?;
    crate::thumbnails::remove_managed_files(state, thumbnail.url.as_deref());
    thumbnails_house_keeping(state, &thumbnail.book_id)?;
    let _ = state
        .events
        .send(DomainEvent::ThumbnailBookDeleted(thumbnail.clone()));
    Ok(())
}

pub fn get_thumbnail(state: &AppState, book_id: &str) -> kmrs_db::Result<Option<ThumbnailBook>> {
    let dao = ThumbnailBookDao::new(state.db.clone());
    let selected = dao.find_selected_by_book_id(book_id)?;
    if selected.as_ref().is_some_and(thumbnail_exists) {
        return Ok(selected);
    }
    thumbnails_house_keeping(state, book_id)?;
    dao.find_selected_by_book_id(book_id)
}

pub fn thumbnail_bytes(
    thumbnail: &ThumbnailBook,
    resize_to: Option<u32>,
    book_id: &str,
) -> kmrs_db::Result<Option<PageContent>> {
    let bytes = match (&thumbnail.thumbnail, &thumbnail.url) {
        (Some(bytes), _) => bytes.clone(),
        (None, Some(url)) => {
            std::fs::read(url_to_file_path(url)).map_err(|e| service_error(e.to_string()))?
        }
        (None, None) => return Ok(None),
    };
    if let Some(resize_to) = resize_to {
        match image::resize(&bytes, ImageType::Jpeg, resize_to) {
            Ok(resized) => {
                return Ok(Some(PageContent {
                    bytes: resized,
                    media_type: ImageType::Jpeg.media_type().to_string(),
                }));
            }
            // komga falls back to the unresized bytes on conversion failure
            Err(e) => {
                tracing::error!("Resize thumbnail of book {book_id} to {resize_to}: failed: {e}")
            }
        }
    }
    Ok(Some(PageContent {
        bytes,
        media_type: thumbnail.media_type.clone(),
    }))
}

pub fn get_thumbnail_bytes(
    state: &AppState,
    book_id: &str,
    resize_to: Option<u32>,
) -> kmrs_db::Result<Option<PageContent>> {
    let Some(thumbnail) = get_thumbnail(state, book_id)? else {
        return Ok(None);
    };
    thumbnail_bytes(&thumbnail, resize_to, book_id)
}

pub fn get_thumbnail_bytes_original(
    state: &AppState,
    book_id: &str,
) -> kmrs_db::Result<Option<PageContent>> {
    let Some(thumbnail) = get_thumbnail(state, book_id)? else {
        return Ok(None);
    };
    if thumbnail.type_ == ThumbnailType::Generated {
        let Some(book) = BookDao::new(state.db.clone()).find_by_id(book_id)? else {
            return Ok(None);
        };
        let media = MediaDao::new(state.db.clone())
            .find_by_id(book_id)?
            .expect("book references a missing media");
        analyzer_for(state)
            .get_poster(&book_path(&book), &media)
            .map_err(|error| service_error(error.to_string()))
    } else {
        get_thumbnail_bytes(state, book_id, None)
    }
}

pub fn get_thumbnail_bytes_by_thumbnail_id(
    state: &AppState,
    thumbnail_id: &str,
) -> kmrs_db::Result<Option<PageContent>> {
    let Some(thumbnail) = ThumbnailBookDao::new(state.db.clone()).find_by_id(thumbnail_id)? else {
        return Ok(None);
    };
    thumbnail_bytes(&thumbnail, None, &thumbnail.book_id)
}

pub fn thumbnails_house_keeping(state: &AppState, book_id: &str) -> kmrs_db::Result<()> {
    let dao = ThumbnailBookDao::new(state.db.clone());
    let mut all = vec![];
    for thumbnail in dao.find_all_by_book_id(book_id)? {
        if !thumbnail_exists(&thumbnail) {
            tracing::warn!("Thumbnail doesn't exist, removing entry");
            dao.delete(&thumbnail.id)?;
        } else {
            all.push(thumbnail);
        }
    }

    let selected: Vec<&ThumbnailBook> = all.iter().filter(|t| t.selected).collect();
    match selected.len() {
        n if n > 1 => {
            tracing::info!("More than one thumbnail is selected, removing extra ones");
            dao.mark_selected(selected[0])?;
        }
        0 if !all.is_empty() => {
            tracing::info!("Book has no selected thumbnail, choosing one automatically");
            dao.mark_selected(&all[0])?;
        }
        _ => {}
    }
    Ok(())
}

pub fn find_book_thumbnails_to_regenerate(
    state: &AppState,
    for_bigger_result_only: bool,
) -> kmrs_db::Result<Vec<String>> {
    if for_bigger_result_only {
        let max_edge = state.settings.get().thumbnail_size.max_edge();
        ThumbnailBookDao::new(state.db.clone())
            .find_all_book_ids_by_thumbnail_type_and_dimension_smaller_than(
                ThumbnailType::Generated,
                max_edge,
            )
    } else {
        use kmrs_core::search::{BooleanOp, SearchConditionBook, SearchContext};
        let books = BookDao::new(state.db.clone()).find_all_by_condition(
            Some(&SearchConditionBook::Deleted {
                deleted: BooleanOp::IsFalse,
            }),
            &SearchContext::default(),
            &[],
        )?;
        Ok(books.into_iter().map(|b| b.id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::analyze_and_persist;
    use crate::book::test_fixtures::{
        fixtures, png_bytes, seed_book, seed_library, seed_series, tmpdir,
    };
    use crate::test_support::test_state;
    use kmrs_core::model::media::MediaStatus;
    use std::path::PathBuf;

    #[test]
    fn generate_thumbnail_and_persist_warns_when_no_poster_is_found() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/empty.cbz", 0);
        let dao = MediaDao::new(state.db.clone());
        let mut media = dao.find_by_id(&book.id).unwrap().unwrap();
        media.status = MediaStatus::Ready;
        media.media_type = Some(kmrs_media::detect::APPLICATION_ZIP.to_string());
        dao.update(&media).unwrap();

        let dir = tmpdir();
        let log_path = dir.join("thumbnail.log");
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(std::sync::Mutex::new(
                std::fs::File::create(&log_path).unwrap(),
            ))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            generate_thumbnail_and_persist(&state, &book, false).unwrap();
        });

        let log = std::fs::read_to_string(log_path).unwrap();
        assert!(log.contains("WARN"), "{log}");
        assert!(log.contains("No thumbnail or poster found"), "{log}");
        assert!(!log.contains("ERROR"), "{log}");
        assert!(ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn generate_thumbnail_and_persist_logs_pdf_extraction_failures_as_errors() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let pdf_path = dir.join("missing.pdf");
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", pdf_path.display()),
            0,
        );
        let dao = MediaDao::new(state.db.clone());
        let mut media = dao.find_by_id(&book.id).unwrap().unwrap();
        media.status = MediaStatus::Ready;
        media.media_type = Some(kmrs_media::detect::APPLICATION_PDF.to_string());
        dao.update(&media).unwrap();

        let log_path = dir.join("thumbnail.log");
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(std::sync::Mutex::new(
                std::fs::File::create(&log_path).unwrap(),
            ))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            generate_thumbnail_and_persist(&state, &book, false).unwrap();
        });

        let log = std::fs::read_to_string(log_path).unwrap();
        assert!(log.contains("ERROR"), "{log}");
        assert!(
            log.contains("Error while creating thumbnail: file not found:"),
            "{log}"
        );
        assert!(!log.contains("No thumbnail or poster found"), "{log}");
        assert!(ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn generate_thumbnail_and_persist_creates_generated_thumbnail() {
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
        let (_actions, _sources) = analyze_and_persist(&state, &book).unwrap();
        let commits = crate::state::commit_counter(&state.db);

        generate_thumbnail_and_persist(&state, &book, false).unwrap();
        assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);

        let dao = ThumbnailBookDao::new(state.db.clone());
        let thumbnails = dao.find_all_by_book_id(&book.id).unwrap();
        assert_eq!(thumbnails.len(), 1);
        let thumbnail = &thumbnails[0];
        assert_eq!(thumbnail.type_, ThumbnailType::Generated);
        assert!(thumbnail.selected);
        assert!(thumbnail.thumbnail.is_some());
        assert_eq!(thumbnail.media_type, "image/jpeg");
        // source is 48x48: no upscale
        assert_eq!(thumbnail.dimension.width, 48);
        assert_eq!(thumbnail.dimension.height, 48);
    }

    fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = kmrs_media::image::DynamicImage::new_rgb8(w, h);
        kmrs_media::image::encode_jpeg(&img).unwrap()
    }

    fn seed_generated_thumbnail(state: &AppState, book: &Book, bytes: &[u8], w: i32, h: i32) {
        let thumbnail = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(bytes.to_vec()),
            url: None,
            selected: true,
            type_: ThumbnailType::Generated,
            media_type: "image/jpeg".into(),
            file_size: bytes.len() as i64,
            dimension: Dimension {
                width: w,
                height: h,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        ThumbnailBookDao::new(state.db.clone())
            .insert(&thumbnail)
            .unwrap();
    }

    #[test]
    fn generate_thumbnail_and_persist_downscales_stored_thumbnail_without_book_file() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        // the book file is gone (e.g. unmounted share): only the stored thumbnail
        // remains, larger than the configured 300px max edge
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/missing.cbz", 1);
        seed_generated_thumbnail(&state, &book, &jpeg_bytes(900, 1200), 900, 1200);

        generate_thumbnail_and_persist(&state, &book, true).unwrap();

        let thumbnails = ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap();
        assert_eq!(thumbnails.len(), 1);
        let thumbnail = &thumbnails[0];
        assert_eq!(thumbnail.type_, ThumbnailType::Generated);
        assert!(thumbnail.selected);
        assert_eq!(thumbnail.media_type, "image/jpeg");
        assert_eq!(
            thumbnail.dimension.width.max(thumbnail.dimension.height),
            state.settings.get().thumbnail_size.max_edge() as i32
        );
    }

    #[test]
    fn generate_thumbnail_and_persist_without_reuse_permission_reads_the_book_file() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        // the analysis-derived path carries no reuse permission: with the book file gone
        // the large stored thumbnail must not be used as a source, and stays untouched
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/missing.cbz", 1);
        seed_generated_thumbnail(&state, &book, &jpeg_bytes(900, 1200), 900, 1200);
        let old_id = ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap()
            .remove(0)
            .id;

        generate_thumbnail_and_persist(&state, &book, false).unwrap();

        let thumbnails = ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap();
        assert_eq!(thumbnails.len(), 1);
        assert_eq!(thumbnails[0].id, old_id);
        assert_eq!(thumbnails[0].dimension.width, 900);
        assert_eq!(thumbnails[0].dimension.height, 1200);
    }

    #[test]
    fn generate_thumbnail_and_persist_rereads_file_when_stored_thumbnail_is_smaller() {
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
        let (_actions, _sources) = analyze_and_persist(&state, &book).unwrap();
        generate_thumbnail_and_persist(&state, &book, true).unwrap();

        // raise the target size: the stored 48px thumbnail no longer qualifies and the
        // book file must be reopened. A sentinel blob pins that contract: if the stored
        // thumbnail were (wrongly) reused, its bytes would survive the regeneration.
        kmrs_db::dao::settings::SettingsDao::new(state.db.clone())
            .save_setting("THUMBNAIL_SIZE", "XLARGE")
            .unwrap();
        state.settings.reload();
        let dao = ThumbnailBookDao::new(state.db.clone());
        let mut stored = dao.find_all_by_book_id(&book.id).unwrap().remove(0);
        let old_id = stored.id.clone();
        let sentinel = jpeg_bytes(48, 48);
        stored.thumbnail = Some(sentinel.clone());
        dao.update(&stored).unwrap();

        generate_thumbnail_and_persist(&state, &book, true).unwrap();

        let thumbnails = dao.find_all_by_book_id(&book.id).unwrap();
        assert_eq!(thumbnails.len(), 1);
        let thumbnail = &thumbnails[0];
        assert_ne!(thumbnail.id, old_id);
        assert_eq!(thumbnail.type_, ThumbnailType::Generated);
        assert!(thumbnail.selected);
        // the file was re-read: the sentinel blob is gone
        assert_ne!(thumbnail.thumbnail.as_deref().unwrap(), sentinel.as_slice());
        // source is 48x48: no upscale even at the 1200px target
        assert_eq!(thumbnail.dimension.width, 48);
        assert_eq!(thumbnail.dimension.height, 48);
    }

    #[test]
    fn generate_thumbnail_and_persist_ignores_stored_thumbnail_with_unknown_dimension() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/missing.cbz", 1);
        seed_generated_thumbnail(&state, &book, &jpeg_bytes(900, 1200), 0, 0);
        let old_id = ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap()
            .remove(0)
            .id;

        generate_thumbnail_and_persist(&state, &book, true).unwrap();

        // dimension 0x0 does not qualify for downscaling; the book file is unreadable,
        // so the stored thumbnail is left untouched
        let thumbnails = ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap();
        assert_eq!(thumbnails.len(), 1);
        assert_eq!(thumbnails[0].id, old_id);
        assert_eq!(thumbnails[0].dimension.width, 0);
    }

    #[test]
    fn add_thumbnail_for_book_replaces_generated_and_marks_selected() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        let make_thumbnail = |state: &AppState, type_: ThumbnailType| ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: false,
            type_,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };

        let first = add_thumbnail_for_book(
            &state,
            make_thumbnail(&state, ThumbnailType::Generated),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap();
        assert!(first.selected);

        // a second generated replaces the first and stays selected
        let second = add_thumbnail_for_book(
            &state,
            make_thumbnail(&state, ThumbnailType::Generated),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap();
        let all = dao.find_all_by_book_id(&book.id).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, second.id);
        assert!(all[0].selected);

        // IfNoneOrGenerated selects over a generated selection: the sidecar takes over
        let dir = tmpdir();
        let cover = dir.join("cover.jpg");
        std::fs::write(&cover, png_bytes()).unwrap();
        let mut sidecar = make_thumbnail(&state, ThumbnailType::Sidecar);
        sidecar.thumbnail = None;
        sidecar.url = Some(format!("file:{}", cover.display()));
        let sidecar =
            add_thumbnail_for_book(&state, sidecar, MarkSelectedPreference::IfNoneOrGenerated)
                .unwrap();
        assert!(sidecar.selected);
        let selected = dao.find_selected_by_book_id(&book.id).unwrap().unwrap();
        assert_eq!(selected.type_, ThumbnailType::Sidecar);

        // but a generated thumbnail does not get selected over a sidecar:
        // housekeeping keeps the sidecar selected
        let third = add_thumbnail_for_book(
            &state,
            make_thumbnail(&state, ThumbnailType::Generated),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap();
        assert!(!third.selected);
        let selected = dao.find_selected_by_book_id(&book.id).unwrap().unwrap();
        assert_eq!(selected.type_, ThumbnailType::Sidecar);
    }

    #[test]
    fn delete_thumbnail_for_book_rules() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        let thumbnail = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: true,
            type_: ThumbnailType::UserUploaded,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&thumbnail).unwrap();

        // only user-uploaded thumbnails can be deleted
        let generated = ThumbnailBook {
            type_: ThumbnailType::Generated,
            ..thumbnail.clone()
        };
        assert!(delete_thumbnail_for_book(&state, &generated).is_err());

        let mut rx = state.events.subscribe();
        delete_thumbnail_for_book(&state, &thumbnail).unwrap();
        assert!(dao.find_by_id(&thumbnail.id).unwrap().is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(DomainEvent::ThumbnailBookDeleted(_))
        ));
    }

    #[test]
    fn add_thumbnail_for_book_file_storage_offloads_blob() {
        let state = crate::state::test_state_with_thumbnail_storage(
            test_state(),
            crate::config::ThumbnailStorage::File,
        );
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        let added = add_thumbnail_for_book(
            &state,
            ThumbnailBook {
                id: state.tsid.create_string(),
                book_id: book.id.clone(),
                thumbnail: Some(png_bytes()),
                url: None,
                selected: false,
                type_: ThumbnailType::UserUploaded,
                media_type: "image/png".into(),
                file_size: 100,
                dimension: Dimension {
                    width: 48,
                    height: 48,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            },
            MarkSelectedPreference::Yes,
        )
        .unwrap();

        // the row carries only the file URL; the file holds the bytes
        assert!(added.thumbnail.is_none());
        let url = added.url.as_ref().expect("file-backed row has a URL");
        let file = PathBuf::from(url_to_file_path(url));
        assert_eq!(std::fs::read(&file).unwrap(), png_bytes());
        let row = dao.find_by_id(&added.id).unwrap().unwrap();
        assert!(row.thumbnail.is_none());
        assert_eq!(row.url.as_deref(), Some(url.as_str()));

        // the read path serves the bytes from the file
        let content = get_thumbnail_bytes(&state, &book.id, None)
            .unwrap()
            .expect("thumbnail bytes");
        assert_eq!(content.bytes, png_bytes());
    }

    #[test]
    fn add_thumbnail_for_book_file_storage_replaces_generated_file() {
        let state = crate::state::test_state_with_thumbnail_storage(
            test_state(),
            crate::config::ThumbnailStorage::File,
        );
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);

        let make_generated = |state: &AppState| ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: false,
            type_: ThumbnailType::Generated,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        let first = add_thumbnail_for_book(
            &state,
            make_generated(&state),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap();
        let first_file = PathBuf::from(url_to_file_path(first.url.as_ref().unwrap()));
        assert!(first_file.exists());

        // a sidecar pointing into the library must survive generated replacements
        let dir = tmpdir();
        let cover = dir.join("cover.jpg");
        std::fs::write(&cover, png_bytes()).unwrap();
        let mut sidecar = make_generated(&state);
        sidecar.type_ = ThumbnailType::Sidecar;
        sidecar.thumbnail = None;
        sidecar.url = Some(format!("file:{}", cover.display()));
        add_thumbnail_for_book(&state, sidecar, MarkSelectedPreference::No).unwrap();

        state
            .db
            .rw()
            .unwrap()
            .execute(
                "CREATE TRIGGER reject_generated_thumbnail BEFORE INSERT ON THUMBNAIL_BOOK \
                 WHEN NEW.TYPE = 'GENERATED' BEGIN SELECT RAISE(ABORT, 'forced'); END",
                [],
            )
            .unwrap();
        add_thumbnail_for_book(
            &state,
            make_generated(&state),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap_err();
        assert!(first_file.exists());
        assert!(ThumbnailBookDao::new(state.db.clone())
            .find_by_id(&first.id)
            .unwrap()
            .is_some());
        state
            .db
            .rw()
            .unwrap()
            .execute("DROP TRIGGER reject_generated_thumbnail", [])
            .unwrap();

        let second = add_thumbnail_for_book(
            &state,
            make_generated(&state),
            MarkSelectedPreference::IfNoneOrGenerated,
        )
        .unwrap();
        let second_file = PathBuf::from(url_to_file_path(second.url.as_ref().unwrap()));
        assert!(second_file.exists());
        assert!(!first_file.exists());
        assert!(cover.exists());
    }

    #[test]
    fn delete_thumbnail_for_book_file_storage_removes_file() {
        let state = crate::state::test_state_with_thumbnail_storage(
            test_state(),
            crate::config::ThumbnailStorage::File,
        );
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);

        let added = add_thumbnail_for_book(
            &state,
            ThumbnailBook {
                id: state.tsid.create_string(),
                book_id: book.id.clone(),
                thumbnail: Some(png_bytes()),
                url: None,
                selected: false,
                type_: ThumbnailType::UserUploaded,
                media_type: "image/png".into(),
                file_size: 100,
                dimension: Dimension {
                    width: 48,
                    height: 48,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            },
            MarkSelectedPreference::Yes,
        )
        .unwrap();
        let file = PathBuf::from(url_to_file_path(added.url.as_ref().unwrap()));
        assert!(file.exists());

        delete_thumbnail_for_book(&state, &added).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn add_thumbnail_for_book_file_storage_write_failure_returns_error() {
        let state = crate::state::test_state_with_thumbnail_storage(
            test_state(),
            crate::config::ThumbnailStorage::File,
        );
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        // occupy the thumbnails dir path with a regular file: create_dir_all then
        // fails deterministically (a read-only dir would be bypassed under root)
        std::fs::write(state.config.config_dir.join("thumbnails"), b"not a dir").unwrap();

        let err = add_thumbnail_for_book(
            &state,
            ThumbnailBook {
                id: state.tsid.create_string(),
                book_id: book.id.clone(),
                thumbnail: Some(png_bytes()),
                url: None,
                selected: false,
                type_: ThumbnailType::UserUploaded,
                media_type: "image/png".into(),
                file_size: 100,
                dimension: Dimension {
                    width: 48,
                    height: 48,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            },
            MarkSelectedPreference::Yes,
        )
        .unwrap_err();
        assert!(matches!(err, kmrs_db::Error::Io(_)));
        // nothing was inserted
        assert!(ThumbnailBookDao::new(state.db.clone())
            .find_all_by_book_id(&book.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn get_thumbnail_bytes_variants() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        assert!(get_thumbnail_bytes(&state, &book.id, None)
            .unwrap()
            .is_none());

        // blob-backed
        let blob = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: true,
            type_: ThumbnailType::UserUploaded,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&blob).unwrap();
        let content = get_thumbnail_bytes(&state, &book.id, None)
            .unwrap()
            .unwrap();
        assert_eq!(content.media_type, "image/png");
        assert_eq!(content.bytes, png_bytes());

        // resized -> JPEG
        let content = get_thumbnail_bytes(&state, &book.id, Some(300))
            .unwrap()
            .unwrap();
        assert_eq!(content.media_type, "image/jpeg");
        assert_eq!(&content.bytes[0..3], b"\xFF\xD8\xFF");

        // url-backed
        let dir = tmpdir();
        let cover = dir.join("cover.jpg");
        std::fs::write(&cover, png_bytes()).unwrap();
        let sidecar = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: None,
            url: Some(format!("file:{}", cover.display())),
            selected: true,
            type_: ThumbnailType::Sidecar,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&sidecar).unwrap();
        let content = get_thumbnail_bytes_by_thumbnail_id(&state, &sidecar.id)
            .unwrap()
            .unwrap();
        assert_eq!(content.bytes, png_bytes());
    }

    #[test]
    fn thumbnails_house_keeping_selects_and_prunes() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        // a sidecar pointing nowhere is pruned; the remaining blob gets auto-selected
        let dead = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: None,
            url: Some("file:/nonexistent/cover.jpg".into()),
            selected: true,
            type_: ThumbnailType::Sidecar,
            media_type: "image/jpeg".into(),
            file_size: 0,
            dimension: Dimension {
                width: 0,
                height: 0,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&dead).unwrap();
        let alive = ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: false,
            type_: ThumbnailType::UserUploaded,
            media_type: "image/png".into(),
            file_size: 100,
            dimension: Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&alive).unwrap();

        thumbnails_house_keeping(&state, &book.id).unwrap();
        assert!(dao.find_by_id(&dead.id).unwrap().is_none());
        let selected = dao.find_selected_by_book_id(&book.id).unwrap().unwrap();
        assert_eq!(selected.id, alive.id);
    }

    #[test]
    fn find_book_thumbnails_to_regenerate_modes() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book_small = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let book_big = seed_book(&state, "lib1", "s1", "file:/l/s/v02.cbz", 1);
        let dao = ThumbnailBookDao::new(state.db.clone());

        let make = |state: &AppState, book: &Book, width: i32, height: i32| ThumbnailBook {
            id: state.tsid.create_string(),
            book_id: book.id.clone(),
            thumbnail: Some(png_bytes()),
            url: None,
            selected: true,
            type_: ThumbnailType::Generated,
            media_type: "image/jpeg".into(),
            file_size: 100,
            dimension: Dimension { width, height },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        };
        dao.insert(&make(&state, &book_small, 48, 48)).unwrap();
        dao.insert(&make(&state, &book_big, 400, 400)).unwrap();

        let all = find_book_thumbnails_to_regenerate(&state, false).unwrap();
        assert_eq!(all.len(), 2);
        let bigger_only = find_book_thumbnails_to_regenerate(&state, true).unwrap();
        assert_eq!(bigger_only, vec![book_small.id.clone()]);
    }
}
