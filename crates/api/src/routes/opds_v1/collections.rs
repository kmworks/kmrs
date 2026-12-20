//! Collection navigation feeds.

use super::atom::{atom_response, write_feed, AtomLink, Feed};
use super::feed::{
    at_zone, collection_entry_nav, link_page, link_start, now_zoned, page_request, series_entry_nav,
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
use kmrs_db::dto_dao::collection::CollectionDtoDao;
use kmrs_db::dto_dao::series::SeriesDtoDao;
use kmrs_db::dto_dao::SortOrder as DbSortOrder;
use kmrs_service::state::AppState;

pub(super) async fn get_collections(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let collections = CollectionDtoDao::new(state.db.clone()).find_all(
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

    let builder = uri(&base, "/collections");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &collections,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "allCollections".to_string(),
        title: "All collections".to_string(),
        updated: now_zoned(),
        entries: collections
            .items
            .iter()
            .map(|c| collection_entry_nav(c, &base))
            .collect(),
        links,
    })))
}

pub(super) async fn get_one_collection(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let collection = CollectionDtoDao::new(state.db.clone())
        .find_by_id(
            &id,
            user.get_authorized_library_ids(None).as_ref(),
            &user.restrictions,
        )?
        .ok_or_else(|| ApiError::not_found(""))?;

    let sort = if collection.ordered {
        "collection.number"
    } else {
        "metadata.titleSort"
    };
    let entries_page = SeriesDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &SeriesSearch {
                condition: Some(SearchConditionSeries::AllOf {
                    conditions: vec![
                        SearchConditionSeries::CollectionId {
                            operator: Equality::Is {
                                value: collection.id.clone(),
                            },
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
                    property: sort.into(),
                    descending: false,
                }],
            ),
        )?;

    let builder = uri(&base, &format!("/collections/{id}"));
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &entries_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: collection.id.clone(),
        title: collection.name.clone(),
        updated: at_zone(collection.last_modified_date),
        entries: entries_page
            .items
            .iter()
            .map(|s| series_entry_nav(s, &base))
            .collect(),
        links,
    })))
}
