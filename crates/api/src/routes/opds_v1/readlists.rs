//! Read list feeds.

use super::atom::{atom_response, write_feed, AtomLink, Feed};
use super::feed::{
    at_zone, entries_with_series_title, link_page, link_start, now_zoned, page_request,
    readlist_entry_nav,
};
use super::urls::uri;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url_from_headers;
use crate::http::pagination::QueryPageable;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::*;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_db::dto_dao::readlist::ReadListDtoDao;
use kmrs_db::dto_dao::SortOrder as DbSortOrder;
use kmrs_service::state::AppState;

pub(super) async fn get_readlists(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let readlists = ReadListDtoDao::new(state.db.clone()).find_all(
        user.get_authorized_library_ids(None).as_ref(),
        user.get_authorized_library_ids(None).as_ref(),
        None,
        &page_request(
            query.pageable.page,
            query.pageable.size,
            vec![DbSortOrder {
                property: "name".into(),
                descending: false,
            }],
        ),
        &user.restrictions,
    )?;

    let builder = uri(&base, "/readlists");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &readlists,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "allReadLists".to_string(),
        title: "All read lists".to_string(),
        updated: now_zoned(),
        entries: readlists
            .items
            .iter()
            .map(|r| readlist_entry_nav(r, &base))
            .collect(),
        links,
    })))
}

pub(super) async fn get_one_readlist(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let readlist = ReadListDtoDao::new(state.db.clone())
        .find_by_id(
            &id,
            user.get_authorized_library_ids(None).as_ref(),
            &user.restrictions,
        )?
        .ok_or_else(|| ApiError::not_found(""))?;

    let sort = if readlist.ordered {
        "readList.number"
    } else {
        "metadata.releaseDate"
    };
    let books_page = BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &BookSearch {
                condition: Some(SearchConditionBook::AllOf {
                    conditions: vec![
                        SearchConditionBook::ReadListId {
                            operator: Equality::Is {
                                value: readlist.id.clone(),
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
                    property: sort.into(),
                    descending: false,
                }],
            ),
        )?;

    let entries = entries_with_series_title(&state, &books_page.items, &base)?;
    let builder = uri(&base, &format!("/readlists/{id}"));
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &books_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: readlist.id.clone(),
        title: readlist.name.clone(),
        updated: at_zone(readlist.last_modified_date),
        entries,
        links,
    })))
}
