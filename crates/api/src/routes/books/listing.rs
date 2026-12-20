//! `/api/v1/books` listings: the deprecated query-param search, POST search, latest,
//! on deck and duplicates.

use super::book_dto_dao;
use crate::auth::RequireAuth;
use crate::dto::common::{Page, Pageable, SortOrder};
use crate::error::ApiError;
use crate::http::pagination::{QueryExt, QueryPageable};
use axum::extract::State;
use axum::Json;
use kmrs_core::dto::book::BookDto;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::model::user::KomgaUser;
use kmrs_core::search::{
    BookSearch, DateOp, Equality, ReadStatus, SearchConditionBook, SearchContext,
};
use kmrs_core::time_codec;
use kmrs_db::dto_dao::{DtoPage, PageRequest};
use kmrs_service::state::AppState;
use std::collections::BTreeSet;

fn to_page_request(p: &Pageable) -> PageRequest {
    PageRequest {
        page: p.page,
        size: p.size,
        unpaged: p.unpaged,
        sort: p
            .sort
            .iter()
            .map(|s| kmrs_db::dto_dao::SortOrder {
                property: s.property.clone(),
                descending: s.descending,
            })
            .collect(),
    }
}

/// The JSON `sort` reflects the ORDER BY actually applied (Spring `pageSort` semantics)
fn page_response<T: serde::Serialize>(dto: DtoPage<T>, pageable: &Pageable) -> Page<T> {
    Page::of_dto(dto, pageable)
}

fn restrict_books(books: Vec<BookDto>, user: &KomgaUser) -> Vec<BookDto> {
    let restricted = !user.is_admin();
    books
        .into_iter()
        .map(|b| b.restrict_url(restricted))
        .collect()
}

fn sort_or_relevance(requested: &[SortOrder], has_search: bool) -> Vec<SortOrder> {
    if !requested.is_empty() {
        return requested.to_vec();
    }
    if has_search {
        return vec![SortOrder {
            property: "relevance".to_string(),
            descending: false,
        }];
    }
    vec![]
}

fn invalid_param(name: &str, value: &str) -> ApiError {
    ApiError::bad_request(format!("Invalid value '{value}' for parameter '{name}'"))
}

fn parse_media_status(value: &str) -> Result<MediaStatus, ApiError> {
    MediaStatus::from_str(value).ok_or_else(|| invalid_param("media_status", value))
}

fn parse_read_status(value: &str) -> Result<ReadStatus, ApiError> {
    match value {
        "UNREAD" => Ok(ReadStatus::Unread),
        "READ" => Ok(ReadStatus::Read),
        "IN_PROGRESS" => Ok(ReadStatus::InProgress),
        _ => Err(invalid_param("read_status", value)),
    }
}

fn books_deprecated_condition(qp: &QueryPageable) -> Result<Option<SearchConditionBook>, ApiError> {
    let mut conditions = vec![];
    let any_of = |items: &[String],
                  f: &dyn Fn(&String) -> Result<SearchConditionBook, ApiError>| {
        items
            .iter()
            .map(f)
            .collect::<Result<Vec<_>, _>>()
            .map(|conditions| SearchConditionBook::AnyOf { conditions })
    };
    let library_ids = qp.params.all("library_id");
    if !library_ids.is_empty() {
        conditions.push(any_of(library_ids, &|id| {
            Ok(SearchConditionBook::LibraryId {
                operator: Equality::Is { value: id.clone() },
            })
        })?);
    }
    let media_status = qp.params.all("media_status");
    if !media_status.is_empty() {
        conditions.push(any_of(media_status, &|s| {
            Ok(SearchConditionBook::MediaStatus {
                operator: Equality::Is {
                    value: parse_media_status(s)?,
                },
            })
        })?);
    }
    let read_status = qp.params.all("read_status");
    if !read_status.is_empty() {
        conditions.push(any_of(read_status, &|s| {
            Ok(SearchConditionBook::ReadStatus {
                operator: Equality::Is {
                    value: parse_read_status(s)?,
                },
            })
        })?);
    }
    let tags = qp.params.all("tag");
    if !tags.is_empty() {
        conditions.push(any_of(tags, &|t| {
            Ok(SearchConditionBook::Tag {
                tag: kmrs_core::search::EqualityNullable::Is { value: t.clone() },
            })
        })?);
    }
    if let Some(released_after) = qp.params.first("released_after") {
        let date = time_codec::parse_date(released_after)
            .ok_or_else(|| invalid_param("released_after", released_after))?;
        let date_time = date.with_time(time::Time::MIDNIGHT).assume_utc();
        conditions.push(SearchConditionBook::ReleaseDate {
            operator: DateOp::After { date_time },
        });
    }
    Ok((!conditions.is_empty()).then_some(SearchConditionBook::AllOf { conditions }))
}

pub(super) async fn get_all_books_deprecated(
    State(state): State<AppState>,
    auth: RequireAuth,
    qp: QueryPageable,
) -> Result<Json<Page<BookDto>>, ApiError> {
    let condition = books_deprecated_condition(&qp)?;
    let search_term = qp.params.first("search").map(str::to_string);
    let sort = sort_or_relevance(
        &qp.pageable.sort,
        search_term.as_deref().is_some_and(|s| !s.trim().is_empty()),
    );
    let mut pageable = qp.pageable.clone();
    pageable.sort = sort;
    let search = BookSearch {
        condition,
        full_text_search: search_term,
    };
    let ctx = SearchContext::of_user(&auth.0.user);
    let result = book_dto_dao(&state).find_all(&search, &ctx, &to_page_request(&pageable))?;
    let items = restrict_books(result.items, &auth.0.user);
    Ok(Json(page_response(
        DtoPage {
            items,
            total: result.total,
            sorted: result.sorted,
        },
        &pageable,
    )))
}

pub(super) async fn get_books(
    State(state): State<AppState>,
    auth: RequireAuth,
    qp: QueryPageable,
    Json(search): Json<BookSearch>,
) -> Result<Json<Page<BookDto>>, ApiError> {
    let sort = sort_or_relevance(
        &qp.pageable.sort,
        search
            .full_text_search
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
    );
    let mut pageable = qp.pageable.clone();
    pageable.sort = sort;
    let ctx = SearchContext::of_user(&auth.0.user);
    let result = book_dto_dao(&state).find_all(&search, &ctx, &to_page_request(&pageable))?;
    let items = restrict_books(result.items, &auth.0.user);
    Ok(Json(page_response(
        DtoPage {
            items,
            total: result.total,
            sorted: result.sorted,
        },
        &pageable,
    )))
}

pub(super) async fn get_books_latest(
    State(state): State<AppState>,
    auth: RequireAuth,
    qp: QueryPageable,
) -> Result<Json<Page<BookDto>>, ApiError> {
    let mut pageable = qp.pageable.clone();
    pageable.sort = vec![SortOrder {
        property: "lastModifiedDate".to_string(),
        descending: true,
    }];
    let ctx = SearchContext::of_user(&auth.0.user);
    let search = BookSearch {
        condition: None,
        full_text_search: None,
    };
    let result = book_dto_dao(&state).find_all(&search, &ctx, &to_page_request(&pageable))?;
    let items = restrict_books(result.items, &auth.0.user);
    Ok(Json(page_response(
        DtoPage {
            items,
            total: result.total,
            sorted: result.sorted,
        },
        &pageable,
    )))
}

pub(super) async fn get_books_on_deck(
    State(state): State<AppState>,
    auth: RequireAuth,
    qp: QueryPageable,
) -> Result<Json<Page<BookDto>>, ApiError> {
    let library_set: Option<BTreeSet<String>> = qp
        .params
        .get("library_id")
        .map(|ids| ids.iter().cloned().collect());
    let authorized = auth.0.user.get_authorized_library_ids(library_set.as_ref());
    let result = book_dto_dao(&state).find_all_on_deck(
        &auth.0.user.id,
        authorized.as_ref(),
        &auth.0.user.restrictions,
        state.settings.get().recent_reading_since(),
        &to_page_request(&qp.pageable),
    )?;
    let items = restrict_books(result.items, &auth.0.user);
    Ok(Json(page_response(
        DtoPage {
            items,
            total: result.total,
            sorted: result.sorted,
        },
        &qp.pageable,
    )))
}

pub(super) async fn get_books_duplicates(
    State(state): State<AppState>,
    auth: RequireAuth,
    qp: QueryPageable,
) -> Result<Json<Page<BookDto>>, ApiError> {
    auth.0.require_admin()?;
    let mut pageable = qp.pageable.clone();
    pageable.sort = if qp.pageable.sort.is_empty() {
        vec![SortOrder {
            property: "fileHash".to_string(),
            descending: false,
        }]
    } else {
        qp.pageable.sort.clone()
    };
    // Kotlin uses Pageable.unpaged() here (not UnpagedSorted): the sort is dropped when unpaged
    if pageable.unpaged {
        pageable.sort = vec![];
    }
    let result =
        book_dto_dao(&state).find_all_duplicates(&auth.0.user.id, &to_page_request(&pageable))?;
    let items = restrict_books(result.items, &auth.0.user);
    Ok(Json(page_response(
        DtoPage {
            items,
            total: result.total,
            sorted: result.sorted,
        },
        &pageable,
    )))
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::read_progress::ReadProgress;

    use kmrs_core::time_codec;

    #[tokio::test]
    async fn books_list_pagination_and_restriction() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_library(&db, "l2");
        seed_series(&db, "s1", "l1");
        seed_series(&db, "s2", "l2");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_book(&db, "b2", "s1", "l1", "file:/data/b2.cbz");
        seed_book(&db, "b3", "s2", "l2", "file:/data/b3.cbz");
        seed_user(&db, "admin@example.org", "pw", true);
        seed_user(&db, "user@example.org", "pw", false);
        let app = test_router(state.clone());

        // unpaged list: all 3 books
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books?unpaged=true",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let page = json(&body);
        assert_eq!(page["totalElements"], 3);
        assert_eq!(page["content"].as_array().unwrap().len(), 3);
        assert_eq!(page["pageable"]["paged"], true);

        // filter by library
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books?library_id=l1",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["totalElements"], 2);

        // non-admin gets the url restricted to the file name
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1",
            Some(&basic("user@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["url"], "b1.cbz");

        // admin sees the full path
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["url"], "/data/b1.cbz");

        // POST /list with a condition
        let (status, _, body) = call(
            &app,
            "POST",
            "/api/v1/books/list",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"condition":{"seriesId":{"operator":"is","value":"s2"}}}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let page = json(&body);
        assert_eq!(page["totalElements"], 1);
        assert_eq!(page["content"][0]["id"], "b3");
    }

    #[tokio::test]
    async fn books_latest_and_duplicates() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_book(&db, "b2", "s1", "l1", "file:/data/b2.cbz");
        db.rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET LAST_MODIFIED_DATE = '2020-01-01 00:00:00.0' WHERE ID = 'b1'",
                [],
            )
            .unwrap();
        db.rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET LAST_MODIFIED_DATE = '2021-01-01 00:00:00.0' WHERE ID = 'b2'",
                [],
            )
            .unwrap();
        db.rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET FILE_HASH = 'dup', FILE_SIZE = 42 WHERE ID IN ('b1', 'b2')",
                [],
            )
            .unwrap();
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/latest",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let page = json(&body);
        assert_eq!(page["content"][0]["id"], "b2");

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/duplicates",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["totalElements"], 2);
    }

    #[tokio::test]
    async fn books_on_deck() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        set_series_book_count(&db, "s1", 2);
        seed_book_with(&db, "b1", "s1", "l1", "file:/data/b1.cbz", 1.0);
        seed_book_with(&db, "b2", "s1", "l1", "file:/data/b2.cbz", 2.0);
        // series fully unread: not on deck
        seed_series(&db, "s2", "l1");
        set_series_book_count(&db, "s2", 1);
        seed_book_with(&db, "b3", "s2", "l1", "file:/data/b3.cbz", 1.0);
        let user_id = seed_user(&db, "admin@example.org", "pw", true);
        // s1: b1 read -> b2 is on deck
        read_progress_dao_for(&db)
            .insert_or_update(&ReadProgress {
                book_id: "b1".into(),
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
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/ondeck",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let page = json(&body);
        assert_eq!(page["totalElements"], 1);
        assert_eq!(page["content"][0]["id"], "b2");
    }

    #[tokio::test]
    async fn books_on_deck_recent_reading_window() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        let user_id = seed_user(&db, "admin@example.org", "pw", true);
        // s1 read today, s2 read 100 days ago; both have an unread second book
        for (series, read, next, days_ago) in [("s1", "b1", "b2", 0), ("s2", "b3", "b4", 100)] {
            seed_series(&db, series, "l1");
            set_series_book_count(&db, series, 2);
            seed_book_with(
                &db,
                read,
                series,
                "l1",
                &format!("file:/data/{read}.cbz"),
                1.0,
            );
            seed_book_with(
                &db,
                next,
                series,
                "l1",
                &format!("file:/data/{next}.cbz"),
                2.0,
            );
            let read_date = time_codec::now_utc() - time::Duration::days(days_ago);
            read_progress_dao_for(&db)
                .insert_or_update(&ReadProgress {
                    book_id: read.into(),
                    user_id: user_id.clone(),
                    page: 10,
                    completed: true,
                    read_date,
                    device_id: String::new(),
                    device_name: String::new(),
                    locator: None,
                    created_date: read_date,
                    last_modified_date: read_date,
                })
                .unwrap();
        }
        let app = test_router(state.clone());
        let on_deck = || async {
            let (status, _, body) = call(
                &app,
                "GET",
                "/api/v1/books/ondeck",
                Some(&basic("admin@example.org", "pw")),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let page = json(&body);
            let mut ids: Vec<String> = page["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["id"].as_str().unwrap().to_string())
                .collect();
            ids.sort();
            ids
        };

        // off by default: both series
        assert_eq!(on_deck().await, ["b2", "b4"]);

        let settings = kmrs_db::dao::settings::SettingsDao::new(db.clone());
        settings
            .save_setting_i64("KMRS_RECENT_READING_DAYS", 30)
            .unwrap();
        state.settings.reload();
        assert_eq!(on_deck().await, ["b2"]);

        settings
            .save_setting_i64("KMRS_RECENT_READING_DAYS", 180)
            .unwrap();
        state.settings.reload();
        assert_eq!(on_deck().await, ["b2", "b4"]);
    }
}
