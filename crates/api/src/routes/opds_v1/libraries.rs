//! Library navigation feeds.

use super::atom::{atom_response, write_feed, AtomLink, Feed};
use super::feed::{
    at_zone, library_entry_nav, link_page, link_start, now_zoned, page_request, series_entry_nav,
};
use super::urls::uri;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url_from_headers;
use crate::http::pagination::QueryPageable;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_core::search::*;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dto_dao::series::SeriesDtoDao;
use kmrs_db::dto_dao::SortOrder as DbSortOrder;
use kmrs_service::state::AppState;

pub(super) async fn get_libraries(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let dao = LibraryDao::new(state.db.clone());
    let libraries = if user.can_access_all_libraries() {
        dao.find_all()?
    } else {
        dao.find_all()?
            .into_iter()
            .filter(|l| user.shared_libraries_ids.contains(&l.id))
            .collect()
    };

    Ok(atom_response(write_feed(&Feed {
        id: "allLibraries".to_string(),
        title: "All libraries".to_string(),
        updated: now_zoned(),
        entries: libraries
            .iter()
            .map(|l| library_entry_nav(l, &base))
            .collect(),
        links: vec![
            AtomLink::nav("self", uri(&base, "/libraries")),
            link_start(&base),
        ],
    })))
}

pub(super) async fn get_one_library(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let library = LibraryDao::new(state.db.clone())
        .find_by_id(&id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    if !user.can_access_library(&library.id) {
        return Err(ApiError::forbidden(""));
    }

    let entries_page = SeriesDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &SeriesSearch {
                condition: Some(SearchConditionSeries::AllOf {
                    conditions: vec![
                        SearchConditionSeries::LibraryId {
                            operator: Equality::Is { value: id.clone() },
                        },
                        SearchConditionSeries::Deleted {
                            deleted: BooleanOp::IsFalse,
                        },
                    ],
                }),
                full_text_search: None,
            },
            None,
            &SearchContext::of_user(user),
            &page_request(
                query.pageable.page,
                query.pageable.size,
                vec![DbSortOrder {
                    property: "metadata.titleSort".into(),
                    descending: false,
                }],
            ),
        )?;

    let builder = uri(&base, &format!("/libraries/{id}"));
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &entries_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: library.id.clone(),
        title: library.name.clone(),
        updated: at_zone(library.last_modified_date),
        entries: entries_page
            .items
            .iter()
            .map(|s| series_entry_nav(s, &base))
            .collect(),
        links,
    })))
}
