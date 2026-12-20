//! Page-based read progress: marking a page or the whole book read, and clearing it.

use super::progression::decode_epub_extension;
use super::{book_dao, read_progress_dao, require_media};
use crate::auth::RequireAuth;
use crate::error::{ApiError, Violation};
use crate::routes::restriction;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use kmrs_core::dto::progression::ReadProgressUpdateDto;
use kmrs_core::model::book::Book;
use kmrs_core::model::read_progress::ReadProgress;
use kmrs_core::model::user::KomgaUser;
use kmrs_core::search::MediaProfile;
use kmrs_core::time_codec;
use kmrs_media::container;
use kmrs_service::state::AppState;

/// `BookLifecycle.markReadProgress`
fn mark_read_progress(
    state: &AppState,
    user: &KomgaUser,
    book: &Book,
    page: i32,
) -> Result<(), ApiError> {
    let media = require_media(state, &book.id)?;
    if !(1..=media.page_count).contains(&page) {
        return Err(ApiError::bad_request(format!(
            "Page argument ({page}) must be within 1 and book page count ({})",
            media.page_count
        )));
    }

    let locator =
        if container::media_profile(media.media_type.as_deref()) == Some(MediaProfile::Epub) {
            if !media.epub_divina_compatible {
                return Err(ApiError::bad_request("epub book is not Divina compatible"));
            }
            let extension = decode_epub_extension(&media)?;
            let position = extension
                .positions
                .get((page - 1) as usize)
                .ok_or_else(|| ApiError::Internal(format!("no position for page {page}")))?;
            Some(serde_json::to_value(position).unwrap())
        } else {
            None
        };

    let progress = ReadProgress {
        book_id: book.id.clone(),
        user_id: user.id.clone(),
        page,
        completed: page == media.page_count,
        read_date: time_codec::now_utc(),
        device_id: String::new(),
        device_name: String::new(),
        locator,
        created_date: time_codec::now_utc(),
        last_modified_date: time_codec::now_utc(),
    };
    read_progress_dao(state).insert_or_update(&progress)?;
    let _ = state
        .events
        .send(kmrs_service::events::DomainEvent::ReadProgressChanged(
            progress,
        ));
    Ok(())
}

/// `BookLifecycle.markReadProgressCompleted`
fn mark_read_progress_completed(
    state: &AppState,
    user: &KomgaUser,
    book_id: &str,
) -> Result<(), ApiError> {
    let media = require_media(state, book_id)?;
    let progress = ReadProgress {
        book_id: book_id.to_string(),
        user_id: user.id.clone(),
        page: media.page_count,
        completed: true,
        read_date: time_codec::now_utc(),
        device_id: String::new(),
        device_name: String::new(),
        locator: None,
        created_date: time_codec::now_utc(),
        last_modified_date: time_codec::now_utc(),
    };
    read_progress_dao(state).insert_or_update(&progress)?;
    let _ = state
        .events
        .send(kmrs_service::events::DomainEvent::ReadProgressChanged(
            progress,
        ));
    Ok(())
}

pub(super) async fn mark_book_read_progress(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    Json(body): Json<ReadProgressUpdateDto>,
) -> Result<StatusCode, ApiError> {
    // the class-level constraint is a global error in Spring, which lands in `violations: []`
    if !body.is_valid() {
        return Err(ApiError::Violations(vec![]));
    }
    if let Some(page) = body.page {
        if page <= 0 {
            return Err(ApiError::Violations(vec![Violation {
                field_name: "page".into(),
                message: "must be greater than 0".into(),
            }]));
        }
    }
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    if body.completed == Some(true) {
        mark_read_progress_completed(&state, &auth.0.user, &book.id)?;
    } else {
        mark_read_progress(&state, &auth.0.user, &book, body.page.unwrap())?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete_book_read_progress(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    let dao = read_progress_dao(&state);
    if let Some(progress) = dao.find_by_book_and_user(&book.id, &auth.0.user.id)? {
        dao.delete(&book.id, &auth.0.user.id)?;
        let _ = state
            .events
            .send(kmrs_service::events::DomainEvent::ReadProgressDeleted(
                progress,
            ));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::media::MediaStatus;

    use kmrs_media::detect;

    use kmrs_core::model::media::BookPage;

    #[tokio::test]
    async fn read_progress_patch_and_delete() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        let mut pages = zip_pages();
        pages.push(BookPage {
            file_name: "p2.png".into(),
            media_type: "image/png".into(),
            width: None,
            height: None,
            file_hash: String::new(),
            file_size: None,
        });
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            pages,
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());
        let user_id = user_id_of(&db, "admin@example.org");

        // in-progress mark
        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"page":1}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let progress = read_progress_dao_for(&db)
            .find_by_book_and_user("b1", &user_id)
            .unwrap()
            .expect("progress missing");
        assert_eq!(progress.page, 1);
        assert!(!progress.completed);

        // invalid page -> 400
        let (status, _, body) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"page":99}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json(&body)["message"],
            "400 BAD_REQUEST \"Page argument (99) must be within 1 and book page count (2)\""
        );

        // non-positive page -> violations
        let (status, _, body) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"page":0}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json(&body)["violations"][0]["fieldName"], "page");

        // empty body object -> class-level violation, empty violations list
        let (status, _, body) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"completed":false}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json(&body)["violations"].as_array().unwrap().len(), 0);

        // completed mark
        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"completed":true}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let progress = read_progress_dao_for(&db)
            .find_by_book_and_user("b1", &user_id)
            .unwrap()
            .unwrap();
        assert!(progress.completed);
        assert_eq!(progress.page, 2);

        // delete
        let (status, _, _) = call(
            &app,
            "DELETE",
            "/api/v1/books/b1/read-progress",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(read_progress_dao_for(&db)
            .find_by_book_and_user("b1", &user_id)
            .unwrap()
            .is_none());
    }
}
