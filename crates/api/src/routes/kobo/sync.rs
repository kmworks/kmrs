//! Library sync (`/v1/library/sync`): sync points, paged entitlement and tag changes, the sync
//! token, and the merge with the Kobo store results.

use super::auth::KoboAuth;
use super::proxy::{proxy_current, proxy_enabled};
use super::{KomgaSyncToken, X_KOBO_SYNC, X_KOBO_SYNCTOKEN};
use crate::dto::kobo::*;
use crate::error::ApiError;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::read_progress::ReadProgress;
use kmrs_core::model::sync_point::SyncPoint;
use kmrs_core::time_codec;
use kmrs_db::dao::sync_point::{SyncPage, SyncPointDao};
use kmrs_db::dto_dao::kobo::{by_entitlement_id, KoboDtoDao};
use kmrs_service::state::AppState;
use std::collections::BTreeMap;

fn sync_token_from_headers(headers: &HeaderMap) -> KomgaSyncToken {
    headers
        .get(X_KOBO_SYNCTOKEN)
        .and_then(|v| v.to_str().ok())
        .map(KomgaSyncToken::from_base64)
        .unwrap_or_default()
}

pub(super) async fn sync_library(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path(auth_token): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let user = &auth.user;
    let sync_token_received = sync_token_from_headers(&headers);

    let to_sync_point = get_sync_point_verified(
        &state,
        sync_token_received.ongoing_sync_point_id.as_deref(),
        &user.id,
    )?
    .map(Ok)
    .unwrap_or_else(|| {
        kmrs_service::sync_point::create_sync_point(&state, user, auth.api_key_id.as_deref(), None)
    })?;

    let from_sync_point = get_sync_point_verified(
        &state,
        sync_token_received.last_successful_sync_point_id.as_deref(),
        &user.id,
    )?;

    let limit = state.config.kobo_sync_item_limit;
    let download_base = download_url_base(&state, &headers, &auth_token);
    let kepub_available = state.kepub.is_available(&state.config);

    let mut should_continue_sync: bool;
    let results: Vec<SyncResultDto>;

    if let Some(from) = &from_sync_point {
        let mut remaining = limit;

        let books_added = kmrs_service::sync_point::take_books_added(
            &state,
            &from.id,
            &to_sync_point.id,
            0,
            remaining,
        )?;
        remaining = remaining.saturating_sub(books_added.number_of_elements() as u32);
        let mut cont = books_added.has_next();

        let books_changed = if books_added.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_books_changed(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            remaining = remaining.saturating_sub(r.number_of_elements() as u32);
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        let books_removed = if books_changed.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_books_removed(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            remaining = remaining.saturating_sub(r.number_of_elements() as u32);
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        let progress_changed = if books_removed.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_books_read_progress_changed(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            remaining = remaining.saturating_sub(r.number_of_elements() as u32);
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        let read_lists_added = if progress_changed.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_read_lists_added(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            remaining = remaining.saturating_sub(r.number_of_elements() as u32);
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        let read_lists_changed = if read_lists_added.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_read_lists_changed(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            remaining = remaining.saturating_sub(r.number_of_elements() as u32);
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        let read_lists_removed = if read_lists_changed.is_last() && remaining > 0 {
            let r = kmrs_service::sync_point::take_read_lists_removed(
                &state,
                &from.id,
                &to_sync_point.id,
                0,
                remaining,
            )?;
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };

        should_continue_sync = cont;

        let metadata_ids: Vec<String> = books_added
            .content
            .iter()
            .chain(books_changed.content.iter())
            .map(|b| b.book_id.clone())
            .collect();
        let metadata = by_entitlement_id(
            KoboDtoDao::new(state.db.clone()).find_book_metadata_by_ids(&metadata_ids)?,
        )
        .into_iter()
        .map(|(id, row)| {
            (
                id,
                with_download_urls(
                    KoboBookMetadataDto::from(&row),
                    &download_base,
                    kepub_available,
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();

        let progress_ids: Vec<String> = books_added
            .content
            .iter()
            .chain(books_changed.content.iter())
            .chain(progress_changed.content.iter())
            .map(|b| b.book_id.clone())
            .collect();
        let progress = read_progress_by_book(&state, &user.id, &progress_ids)?;

        let rl_ids: Vec<String> = read_lists_added
            .content
            .iter()
            .chain(read_lists_changed.content.iter())
            .map(|r| r.readlist_id.clone())
            .collect();
        let rl_books = readlist_books_grouped(&state, &to_sync_point.id, &rl_ids)?;

        let mut out: Vec<SyncResultDto> = vec![];
        let now = time_codec::now_utc();
        for book in books_added
            .content
            .iter()
            .chain(books_changed.content.iter())
        {
            out.push(SyncResultDto::NewEntitlement {
                new_entitlement: BookEntitlementContainerDto {
                    book_entitlement: book_entitlement_of(book, false, now),
                    book_metadata: metadata[&book.book_id].clone(),
                    reading_state: Some(
                        progress
                            .get(&book.book_id)
                            .map(reading_state_of)
                            .unwrap_or_else(|| {
                                empty_reading_state(&book.book_id, book.book_created_date)
                            }),
                    ),
                },
            });
        }
        for book in &books_changed.content {
            out.push(SyncResultDto::ChangedProductMetadata {
                changed_product_metadata: metadata[&book.book_id].clone(),
            });
        }
        for book in &books_removed.content {
            out.push(SyncResultDto::ChangedEntitlement {
                changed_entitlement: BookEntitlementContainerDto {
                    book_entitlement: book_entitlement_of(book, true, now),
                    book_metadata: metadata_for_removed_book(&book.book_id),
                    reading_state: None,
                },
            });
        }
        // changed books double as ChangedReadingState: Kobo ignores ReadingState inside ChangedEntitlement
        for book in books_changed
            .content
            .iter()
            .chain(progress_changed.content.iter())
        {
            if let Some(p) = progress.get(&book.book_id) {
                out.push(SyncResultDto::ChangedReadingState {
                    changed_reading_state: WrappedReadingStateDto {
                        reading_state: reading_state_of(p),
                    },
                });
            }
        }
        for rl in &read_lists_added.content {
            out.push(SyncResultDto::NewTag {
                new_tag: wrapped_tag_of(rl, rl_books.get(&rl.readlist_id).cloned()),
            });
        }
        for rl in &read_lists_changed.content {
            out.push(SyncResultDto::ChangedTag {
                changed_tag: wrapped_tag_of(rl, rl_books.get(&rl.readlist_id).cloned()),
            });
        }
        for rl in &read_lists_removed.content {
            out.push(SyncResultDto::DeletedTag {
                deleted_tag: wrapped_tag_of(rl, None),
            });
        }
        results = out;
    } else {
        // initial sync: everything
        let mut remaining = limit;
        let books = kmrs_service::sync_point::take_books(&state, &to_sync_point.id, 0, remaining)?;
        remaining = remaining.saturating_sub(books.number_of_elements() as u32);
        let mut cont = books.has_next();

        let read_lists = if books.is_last() && remaining > 0 {
            let r =
                kmrs_service::sync_point::take_read_lists(&state, &to_sync_point.id, 0, remaining)?;
            cont = cont || r.has_next();
            r
        } else {
            SyncPage::of(vec![], 0, 0, remaining.max(1))
        };
        should_continue_sync = cont;

        let book_ids: Vec<String> = books.content.iter().map(|b| b.book_id.clone()).collect();
        let metadata = by_entitlement_id(
            KoboDtoDao::new(state.db.clone()).find_book_metadata_by_ids(&book_ids)?,
        )
        .into_iter()
        .map(|(id, row)| {
            (
                id,
                with_download_urls(
                    KoboBookMetadataDto::from(&row),
                    &download_base,
                    kepub_available,
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
        let progress = read_progress_by_book(&state, &user.id, &book_ids)?;

        let rl_ids: Vec<String> = read_lists
            .content
            .iter()
            .map(|r| r.readlist_id.clone())
            .collect();
        let rl_books = readlist_books_grouped(&state, &to_sync_point.id, &rl_ids)?;

        let mut out: Vec<SyncResultDto> = vec![];
        let now = time_codec::now_utc();
        for book in &books.content {
            out.push(SyncResultDto::NewEntitlement {
                new_entitlement: BookEntitlementContainerDto {
                    book_entitlement: book_entitlement_of(book, false, now),
                    book_metadata: metadata[&book.book_id].clone(),
                    reading_state: Some(
                        progress
                            .get(&book.book_id)
                            .map(reading_state_of)
                            .unwrap_or_else(|| {
                                empty_reading_state(&book.book_id, book.book_created_date)
                            }),
                    ),
                },
            });
        }
        for rl in &read_lists.content {
            out.push(SyncResultDto::NewTag {
                new_tag: wrapped_tag_of(rl, rl_books.get(&rl.readlist_id).cloned()),
            });
        }
        results = out;
    }

    // merge the Kobo store sync response, only once all Komga updates have been processed
    let mut store_results: Vec<serde_json::Value> = vec![];
    let mut sync_token_merged = sync_token_received.clone();
    if !should_continue_sync && proxy_enabled(&state) {
        match proxy_current(
            &state,
            &Method::GET,
            &uri,
            &headers,
            None,
            Some(&sync_token_received),
        )
        .await
        {
            Ok(proxied) => {
                store_results = proxied.body.as_array().cloned().unwrap_or_default();
                sync_token_merged = proxied
                    .headers
                    .get(X_KOBO_SYNCTOKEN)
                    .and_then(|v| v.to_str().ok())
                    .map(KomgaSyncToken::from_base64)
                    .unwrap_or_else(|| sync_token_received.clone());
                should_continue_sync = proxied
                    .headers
                    .get(X_KOBO_SYNC)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.eq_ignore_ascii_case("continue"));
            }
            Err(e) => {
                tracing::error!("Kobo sync endpoint failure: {e:?}");
                should_continue_sync = false;
            }
        }
    }

    let sync_token_updated = if should_continue_sync {
        KomgaSyncToken {
            ongoing_sync_point_id: Some(to_sync_point.id.clone()),
            ..sync_token_merged
        }
    } else {
        if let Some(from) = &from_sync_point {
            SyncPointDao::new(state.db.clone()).delete_one(&from.id)?;
        }
        KomgaSyncToken {
            ongoing_sync_point_id: None,
            last_successful_sync_point_id: Some(to_sync_point.id.clone()),
            ..sync_token_merged
        }
    };

    let merged_results: Vec<serde_json::Value> = results
        .iter()
        .map(|r| serde_json::to_value(r).expect("sync result serialization cannot fail"))
        .chain(store_results)
        .collect();
    let mut response = Json(merged_results).into_response();
    let headers_mut = response.headers_mut();
    if should_continue_sync {
        headers_mut.insert(X_KOBO_SYNC, HeaderValue::from_static("continue"));
    }
    headers_mut.insert(
        X_KOBO_SYNCTOKEN,
        HeaderValue::from_str(&sync_token_updated.to_base64()).unwrap(),
    );
    Ok(response)
}

fn get_sync_point_verified(
    state: &AppState,
    sync_point_id: Option<&str>,
    user_id: &str,
) -> Result<Option<SyncPoint>, ApiError> {
    let Some(id) = sync_point_id else {
        return Ok(None);
    };
    let sync_point = SyncPointDao::new(state.db.clone()).find_by_id(id)?;
    Ok(sync_point.filter(|sp| sp.user_id == user_id))
}

fn read_progress_by_book(
    state: &AppState,
    user_id: &str,
    book_ids: &[String],
) -> Result<BTreeMap<String, ReadProgress>, ApiError> {
    if book_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = kmrs_db::dao::read_progress::ReadProgressDao::new(state.db.clone())
        .find_by_books_and_user(book_ids, user_id)?;
    Ok(rows.into_iter().map(|p| (p.book_id.clone(), p)).collect())
}

fn readlist_books_grouped(
    state: &AppState,
    sync_point_id: &str,
    readlist_ids: &[String],
) -> Result<BTreeMap<String, Vec<TagItemDto>>, ApiError> {
    let rows = SyncPointDao::new(state.db.clone())
        .find_book_ids_by_readlist_ids(sync_point_id, readlist_ids)?;
    let mut map: BTreeMap<String, Vec<TagItemDto>> = BTreeMap::new();
    for row in rows {
        map.entry(row.readlist_id).or_default().push(TagItemDto {
            revision_id: row.book_id,
            type_: "ProductRevisionTagItem".to_string(),
        });
    }
    Ok(map)
}

pub(super) fn download_url_base(state: &AppState, headers: &HeaderMap, auth_token: &str) -> String {
    let base = crate::http::base_url::base_url_from_headers(headers, &state.config);
    format!("{base}/kobo/{auth_token}/v1/books")
}

/// `KoboBookMetadataDto.withDownloadUrls`
pub(super) fn with_download_urls(
    mut metadata: KoboBookMetadataDto,
    download_base: &str,
    kepub_available: bool,
) -> KoboBookMetadataDto {
    let (format, convert) = if metadata.is_pre_paginated {
        // fixed-layout books already paginate chapter-per-page, no Kepub conversion needed
        (FormatDto::Epub3fl, false)
    } else if metadata.is_kepub || kepub_available {
        // provide Kepub if available, or convert if possible
        (FormatDto::Kepub, !metadata.is_kepub)
    } else {
        (FormatDto::Epub3, false)
    };
    metadata.download_urls = vec![DownloadUrlDto {
        drm_type: "None".to_string(),
        format,
        size: if format == FormatDto::Kepub {
            // Kobo checks the size to decide on re-downloads: serve the converted file's size
            metadata
                .extra_file_sizes
                .get(kmrs_core::model::book_projection::KEPUB_DEFAULT)
                .copied()
                .unwrap_or(metadata.file_size)
        } else {
            metadata.file_size
        },
        platform: "Generic".to_string(),
        url: format!(
            "{download_base}/{}/file/epub?convert_kepub={convert}",
            metadata.entitlement_id
        ),
    }];
    metadata
}

fn metadata_for_removed_book(book_id: &str) -> KoboBookMetadataDto {
    KoboBookMetadataDto {
        categories: vec![DUMMY_ID.to_string()],
        contributor_roles: vec![],
        contributors: vec![],
        cover_image_id: Some(book_id.to_string()),
        cross_revision_id: book_id.to_string(),
        current_display_price: AmountDto {
            currency_code: Some("USD".to_string()),
            total_amount: 0,
        },
        current_love_display_price: AmountDto {
            currency_code: None,
            total_amount: 0,
        },
        description: None,
        download_urls: vec![],
        entitlement_id: book_id.to_string(),
        external_ids: vec![],
        genre: DUMMY_ID.to_string(),
        is_eligible_for_kobo_love: false,
        is_internet_archive: false,
        is_pre_order: false,
        is_social_enabled: true,
        isbn: None,
        language: "en".to_string(),
        phonetic_pronunciations: Default::default(),
        publication_date: None,
        publisher: None,
        revision_id: book_id.to_string(),
        series: None,
        slug: None,
        sub_title: None,
        title: book_id.to_string(),
        work_id: book_id.to_string(),
        is_kepub: false,
        is_pre_paginated: false,
        file_size: 0,
        extra_file_sizes: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::kobo::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::time_codec::now_utc;
    use kmrs_db::pool::Database;

    use rusqlite::params;

    use kmrs_service::kobo_proxy::KOMGA_TOKEN_PREFIX;

    #[test]
    fn sync_token_roundtrip() {
        let token = KomgaSyncToken {
            ongoing_sync_point_id: Some("sp1".to_string()),
            last_successful_sync_point_id: Some("sp0".to_string()),
            ..Default::default()
        };
        let b64 = token.to_base64();
        assert!(b64.starts_with(KOMGA_TOKEN_PREFIX));
        assert_eq!(KomgaSyncToken::from_base64(&b64), token);

        // kobo store token (base64.base64) is kept raw
        let store = KomgaSyncToken::from_base64("abc.def");
        assert_eq!(store.raw_kobo_sync_token, "abc.def");
        assert!(store.ongoing_sync_point_id.is_none());

        // garbage falls back to a default token
        assert_eq!(
            KomgaSyncToken::from_base64("KOMGA.not-json"),
            KomgaSyncToken::default()
        );
    }

    #[tokio::test]
    async fn full_sync_returns_entitlements_and_token() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        seed_book(&state.db, "s1", "lib1", "b2", "v02");
        let app = test_router(state);

        let (status, headers, bytes) =
            call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        let results = body.as_array().unwrap();
        assert_eq!(results.len(), 2);
        let first = &results[0]["NewEntitlement"];
        assert!(first["BookEntitlement"]["Id"].is_string());
        assert_eq!(first["BookMetadata"]["Genre"], DUMMY_ID);
        assert_eq!(first["BookMetadata"]["Language"], "ja");
        assert_eq!(first["BookMetadata"]["DownloadUrls"][0]["Format"], "EPUB3");
        assert!(first["BookMetadata"]["DownloadUrls"][0]["Url"]
            .as_str()
            .unwrap()
            .contains("/file/epub?convert_kepub=false"));
        assert_eq!(first["ReadingState"]["StatusInfo"]["Status"], "ReadyToRead");
        // finished: all done in one batch, no continue header, token carries lastSuccessful
        assert!(headers.get(X_KOBO_SYNC).is_none());
        let token = bearer_token(&headers);
        assert!(token.ongoing_sync_point_id.is_none());
        assert!(token.last_successful_sync_point_id.is_some());
    }

    #[tokio::test]
    async fn incremental_sync_reports_changes() {
        let state = test_state();
        let user_id = seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        seed_book(&state.db, "s1", "lib1", "b3", "v03");
        let app = test_router(state.clone());

        // initial sync to get a baseline sync point
        let (status, headers, _) = call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let token = bearer_token(&headers);
        let last_id = token.last_successful_sync_point_id.clone().unwrap();

        // changes: finish b1 (progress + On Deck rotation), soft-delete b3, rewrite b2's file
        seed_progress(&state.db, "b1", &user_id, 2, true);
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET DELETED_DATE = '2024-07-01 00:00:00.0' WHERE ID = 'b3'",
                [],
            )
            .unwrap();
        state
            .db
            .rw().unwrap()
            .execute(
                "UPDATE BOOK SET FILE_HASH = 'newhash', FILE_LAST_MODIFIED = '2024-07-01 00:00:00.0' WHERE ID = 'b1'",
                [],
            )
            .unwrap();
        seed_book(&state.db, "s1", "lib1", "b2", "v02");

        let (status, headers, bytes) = call_with_headers(
            &app,
            "GET",
            "/kobo/kobokey/v1/library/sync",
            None,
            &[("x-kobo-synctoken", &token.to_base64())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        let results = body.as_array().unwrap();
        let kinds: Vec<&str> = results
            .iter()
            .map(|r| r.as_object().unwrap().keys().next().unwrap().as_str())
            .collect();
        assert!(kinds.contains(&"NewEntitlement"), "b2 changed: {kinds:?}");
        assert!(
            kinds.contains(&"ChangedProductMetadata"),
            "b2 metadata: {kinds:?}"
        );
        assert!(
            kinds.contains(&"ChangedEntitlement"),
            "b3 removed: {kinds:?}"
        );
        assert!(
            kinds.contains(&"ChangedReadingState"),
            "b1 finished: {kinds:?}"
        );
        assert!(
            kinds.contains(&"NewTag"),
            "On Deck readlist added: {kinds:?}"
        );

        let new_token = bearer_token(&headers);
        assert_eq!(
            new_token
                .last_successful_sync_point_id
                .as_deref()
                .map(|s| s.len()),
            Some(13),
            "new sync point issued"
        );
        assert_ne!(
            new_token.last_successful_sync_point_id.as_deref(),
            Some(last_id.as_str()),
            "a new sync point replaces the old one"
        );
        // old sync point was cleaned up
        let old_count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM SYNC_POINT WHERE ID = ?",
                [last_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_count, 0);
    }

    #[tokio::test]
    async fn readlist_tag_changes() {
        let state = test_state();
        let user_id = seed_base(&state, "a@b.c");
        // series with one read and one unread book -> On Deck list exists
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        seed_book(&state.db, "s1", "lib1", "b2", "v02");
        seed_progress(&state.db, "b1", &user_id, 2, true);
        let app = test_router(state.clone());

        let (status, headers, _) = call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let token = bearer_token(&headers);

        // On Deck entry from the first sync
        let rl_count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM SYNC_POINT_READLIST", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rl_count, 1, "On Deck readlist exists in sync point");

        // touch the read progress of the on-deck book to change the readlist lastModified
        seed_progress_at(&state.db, "b2", &user_id, 1, false, "2024-07-01 10:00:00");
        let (status, _, bytes) = call_with_headers(
            &app,
            "GET",
            "/kobo/kobokey/v1/library/sync",
            None,
            &[("x-kobo-synctoken", &token.to_base64())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        let results = body.as_array().unwrap();
        let kinds: Vec<&str> = results
            .iter()
            .map(|r| r.as_object().unwrap().keys().next().unwrap().as_str())
            .collect();
        assert!(
            kinds.contains(&"DeletedTag"),
            "b2 in progress removes the On Deck list: {kinds:?}"
        );
        let deleted = results
            .iter()
            .find(|r| r.get("DeletedTag").is_some())
            .unwrap();
        assert_eq!(deleted["DeletedTag"]["Tag"]["Name"], "On Deck");
        // the On Deck row is gone from the new sync point
        let to_count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM SYNC_POINT_READLIST", [], |r| r.get(0))
            .unwrap();
        assert_eq!(to_count, 0);
    }

    fn seed_progress(db: &Database, book_id: &str, user_id: &str, page: i32, completed: bool) {
        seed_progress_at(db, book_id, user_id, page, completed, "2024-06-01 10:00:00")
    }

    fn seed_progress_at(
        db: &Database,
        book_id: &str,
        user_id: &str,
        page: i32,
        completed: bool,
        read_date: &str,
    ) {
        // insert_or_update recomputes the READ_PROGRESS_SERIES aggregate the On Deck query needs
        kmrs_db::dao::read_progress::ReadProgressDao::new(db.clone())
            .insert_or_update(&ReadProgress {
                book_id: book_id.to_string(),
                user_id: user_id.to_string(),
                page,
                completed,
                read_date: kmrs_core::time_codec::parse_datetime_utc(read_date).unwrap(),
                device_id: "dev".to_string(),
                device_name: "device".to_string(),
                locator: None,
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();
    }

    fn seed_readlist(db: &Database, id: &str, book_id: &str) {
        let now = "2024-01-02 03:04:05.0";
        let rw = db.rw().unwrap();
        rw.execute(
            "INSERT INTO READLIST (ID, NAME, SUMMARY, ORDERED, BOOK_COUNT, CREATED_DATE, LAST_MODIFIED_DATE) VALUES (?, 'Favorites', '', 1, 1, ?, ?)",
            params![id, now, now],
        )
        .unwrap();
        rw.execute(
            "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES (?, ?, 0)",
            params![id, book_id],
        )
        .unwrap();
    }
}
