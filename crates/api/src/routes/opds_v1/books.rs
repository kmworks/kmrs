//! Book acquisition feeds: on deck, keep reading and latest books.

use super::atom::{atom_response, write_feed, AtomLink, Feed};
use super::feed::{entries_with_series_title, link_page, link_start, now_zoned, page_request};
use super::urls::uri;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url_from_headers;
use crate::http::pagination::QueryPageable;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::*;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_db::dto_dao::SortOrder as DbSortOrder;
use kmrs_service::state::AppState;

pub(super) async fn get_on_deck(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let book_page = BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all_on_deck(
            &user.id,
            user.get_authorized_library_ids(None).as_ref(),
            &user.restrictions,
            state.settings.get().recent_reading_since(),
            &page_request(query.pageable.page, query.pageable.size, vec![]),
        )?;

    let entries = entries_with_series_title(&state, &book_page.items, &base)?;
    let builder = uri(&base, "/ondeck");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &book_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "ondeck".to_string(),
        title: "On Deck".to_string(),
        updated: now_zoned(),
        entries,
        links,
    })))
}

pub(super) async fn get_keep_reading(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let book_page = BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &BookSearch {
                condition: Some(SearchConditionBook::AllOf {
                    conditions: vec![
                        SearchConditionBook::ReadStatus {
                            operator: Equality::Is {
                                value: ReadStatus::InProgress,
                            },
                        },
                        SearchConditionBook::MediaStatus {
                            operator: Equality::Is {
                                value: MediaStatus::Ready,
                            },
                        },
                        SearchConditionBook::Deleted {
                            deleted: BooleanOp::IsFalse,
                        },
                    ],
                }),
                full_text_search: None,
            },
            &SearchContext::of_user(user),
            &page_request(
                query.pageable.page,
                query.pageable.size,
                vec![DbSortOrder {
                    property: "readProgress.readDate".into(),
                    descending: true,
                }],
            ),
        )?;

    let entries = entries_with_series_title(&state, &book_page.items, &base)?;
    let builder = uri(&base, "/keep-reading");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &book_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "keepReading".to_string(),
        title: "Keep Reading".to_string(),
        updated: now_zoned(),
        entries,
        links,
    })))
}

pub(super) async fn get_latest_books(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let book_page = BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &BookSearch {
                condition: Some(SearchConditionBook::AllOf {
                    conditions: vec![
                        SearchConditionBook::MediaStatus {
                            operator: Equality::Is {
                                value: MediaStatus::Ready,
                            },
                        },
                        SearchConditionBook::Deleted {
                            deleted: BooleanOp::IsFalse,
                        },
                    ],
                }),
                full_text_search: None,
            },
            &SearchContext::of_user(user),
            &page_request(
                query.pageable.page,
                query.pageable.size,
                vec![DbSortOrder {
                    property: "createdDate".into(),
                    descending: true,
                }],
            ),
        )?;

    let entries = entries_with_series_title(&state, &book_page.items, &base)?;
    let builder = uri(&base, "/books/latest");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &book_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "latestBooks".to_string(),
        title: "Latest books".to_string(),
        updated: now_zoned(),
        entries,
        links,
    })))
}
