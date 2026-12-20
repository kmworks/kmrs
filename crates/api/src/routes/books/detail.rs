//! Single-book reads: the book DTO, its previous/next siblings in the series and the read
//! lists containing it.

use super::book_dto_dao;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::routes::restriction;
use axum::extract::{Path, State};
use axum::Json;
use kmrs_core::dto::book::BookDto;
use kmrs_core::dto::readlist::ReadListDto;
use kmrs_db::dto_dao::readlist::ReadListDtoDao;
use kmrs_service::state::AppState;

pub(super) async fn get_book_by_id(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<BookDto>, ApiError> {
    let Some(dto) = book_dto_dao(&state).find_by_id(&book_id, &auth.0.user.id)? else {
        return Err(ApiError::NotFoundEmpty);
    };
    restriction::check_book_dto(&state, &auth.0.user, &dto)?;
    Ok(Json(dto.restrict_url(!auth.0.user.is_admin())))
}

pub(super) async fn get_book_sibling_previous(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<BookDto>, ApiError> {
    get_book_sibling(state, auth, book_id, false, false).await
}

pub(super) async fn get_book_sibling_next(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<BookDto>, ApiError> {
    let skip_read = state.settings.get().next_skip_read;
    get_book_sibling(state, auth, book_id, true, skip_read).await
}

async fn get_book_sibling(
    state: AppState,
    auth: RequireAuth,
    book_id: String,
    next: bool,
    skip_read: bool,
) -> Result<Json<BookDto>, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let dao = book_dto_dao(&state);
    let dto = if next {
        dao.find_next_in_series(&book_id, &auth.0.user.id, skip_read)?
    } else {
        dao.find_previous_in_series(&book_id, &auth.0.user.id)?
    };
    let Some(dto) = dto else {
        return Err(ApiError::not_found(""));
    };
    Ok(Json(dto.restrict_url(!auth.0.user.is_admin())))
}

pub(super) async fn get_readlists_by_book_id(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<Vec<ReadListDto>>, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let readlists = ReadListDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all_containing_book_id(
            &book_id,
            auth.0.user.get_authorized_library_ids(None).as_ref(),
            &auth.0.user.restrictions,
        )?;
    Ok(Json(readlists.iter().map(ReadListDto::from).collect()))
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::read_progress::ReadProgress;

    use kmrs_core::time_codec;

    use kmrs_db::pool::Database;

    #[tokio::test]
    async fn book_detail_not_found_empty_body() {
        let state = test_state_with_settings();
        seed_user(&state.db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/nope",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn book_siblings() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book_with(&db, "b1", "s1", "l1", "file:/data/b1.cbz", 1.0);
        seed_book_with(&db, "b2", "s1", "l1", "file:/data/b2.cbz", 2.0);
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/next",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["id"], "b2");

        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/previous",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn book_sibling_next_skip_read() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book_with(&db, "b1", "s1", "l1", "file:/data/b1.cbz", 1.0);
        seed_book_with(&db, "b2", "s1", "l1", "file:/data/b2.cbz", 2.0);
        seed_book_with(&db, "b3", "s1", "l1", "file:/data/b3.cbz", 3.0);
        let user_id = seed_user(&db, "admin@example.org", "pw", true);
        let mark_read = |book_id: &str| {
            read_progress_dao_for(&db)
                .insert_or_update(&ReadProgress {
                    book_id: book_id.into(),
                    user_id: user_id.clone(),
                    page: 10,
                    completed: true,
                    read_date: time_codec::now_utc(),
                    device_id: String::new(),
                    device_name: String::new(),
                    locator: None,
                    created_date: time_codec::now_utc(),
                    last_modified_date: time_codec::now_utc(),
                })
                .unwrap();
        };
        mark_read("b2");
        let app = test_router(state.clone());
        let next_of_b1 = || {
            let app = app.clone();
            async move {
                let (status, _, body) = call(
                    &app,
                    "GET",
                    "/api/v1/books/b1/next",
                    Some(&basic("admin@example.org", "pw")),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::OK);
                json(&body)["id"].as_str().unwrap().to_string()
            }
        };

        // setting off (default): the plain next
        assert_eq!(next_of_b1().await, "b2");

        // setting on: walks past the read b2 to the unread b3
        kmrs_db::dao::settings::SettingsDao::new(db.clone())
            .save_setting_bool(kmrs_service::settings::KEY_NEXT_SKIP_READ, true)
            .unwrap();
        state.settings.reload();
        assert_eq!(next_of_b1().await, "b3");

        // every later book read: falls back to the plain next
        mark_read("b3");
        assert_eq!(next_of_b1().await, "b2");
    }

    fn seed_readlist(db: &Database, id: &str, book_ids: &[&str]) {
        let conn = db.rw().unwrap();
        conn.execute(
            "INSERT INTO READLIST (ID, NAME, SUMMARY, ORDERED, BOOK_COUNT) VALUES (?, ?, '', 1, ?)",
            rusqlite::params![id, format!("ReadList {id}"), book_ids.len() as i64],
        )
        .unwrap();
        for (index, book_id) in book_ids.iter().enumerate() {
            conn.execute(
                "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES (?, ?, ?)",
                rusqlite::params![id, book_id, index as i64],
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn book_readlists() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_readlist(&db, "r1", &["b1"]);
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/readlists",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let list = json(&body);
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["id"], "r1");
    }
}
