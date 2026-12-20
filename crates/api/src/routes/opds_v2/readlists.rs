//! Read list listing and detail feeds.

use super::auth::require_auth;
use super::dto::{FeedDto, FeedGroupDto, FeedMetadataDto};
use super::feed::{at_system_zone, book_dao, now_system, opds_json};
use super::libraries::{check_library_access, get_library_navigation};
use super::links::{
    link_page, link_search, link_self_href, link_start, readlist_link, url_builder,
};
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::http::pagination::QueryPageable;
use crate::webpub::to_opds_publication_dto;
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::{BookSearch, BooleanOp, Equality, SearchConditionBook, SearchContext};
use kmrs_db::dto_dao::readlist::ReadListDtoDao;
use kmrs_db::dto_dao::{PageRequest, SortOrder};
use kmrs_media::detect;
use kmrs_service::state::AppState;

pub(super) async fn get_libraries_readlists_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_readlists(state.0, auth, request, qp, None).await
}

pub(super) async fn get_libraries_readlists(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_readlists(state.0, auth, request, qp, Some(id)).await
}

async fn libraries_readlists(
    state: AppState,
    auth: MaybeAuth,
    request: Request,
    qp: QueryPageable,
    library_id: Option<String>,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let (library, authorized) = check_library_access(&state, user, library_id.as_deref())?;
    let page = PageRequest {
        page: qp.pageable.page,
        size: qp.pageable.size,
        unpaged: false,
        sort: vec![SortOrder {
            property: "name".to_string(),
            descending: false,
        }],
    };
    let entries = ReadListDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            authorized.as_ref(),
            authorized.as_ref(),
            None,
            &page,
            &user.restrictions,
        )?;

    let uri = url_builder(
        &base,
        &format!(
            "libraries{}/readlists",
            library
                .as_ref()
                .map(|l| format!("/{}", l.id))
                .unwrap_or_default()
        ),
    );
    let navigation = get_library_navigation(&state, user, &base, library_id.as_deref())?;
    let groups = vec![FeedGroupDto {
        metadata: FeedMetadataDto {
            title: "Read Lists".to_string(),
            ..Default::default()
        },
        navigation: entries
            .items
            .iter()
            .map(|r| readlist_link(&base, r))
            .collect(),
        ..Default::default()
    }];
    let mut links = vec![
        link_self_href(uri.clone()),
        link_start(&base),
        link_search(&base),
    ];
    links.extend(link_page(&uri, &page, entries.total));

    Ok(opds_json(
        Json(FeedDto {
            metadata: FeedMetadataDto {
                title: format!(
                    "{} - Read Lists",
                    library
                        .as_ref()
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| "All libraries".to_string())
                ),
                modified: Some(
                    library
                        .as_ref()
                        .map(|l| at_system_zone(l.last_modified_date))
                        .unwrap_or_else(now_system),
                ),
                items_per_page: Some(page.size),
                current_page: Some(page.page + 1),
                number_of_items: Some(entries.total),
                ..Default::default()
            },
            links,
            navigation,
            groups,
            ..Default::default()
        })
        .into_response(),
    ))
}

pub(super) async fn get_one_readlist(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let authorized = user.get_authorized_library_ids(None);
    let Some(readlist) = ReadListDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_by_id(&id, authorized.as_ref(), &user.restrictions)?
    else {
        return Err(ApiError::not_found(""));
    };
    let sort = if readlist.ordered {
        "readList.number"
    } else {
        "metadata.releaseDate"
    };
    let page = PageRequest {
        page: qp.pageable.page,
        size: qp.pageable.size,
        unpaged: false,
        sort: vec![SortOrder {
            property: sort.to_string(),
            descending: false,
        }],
    };
    let entries = book_dao(&state).find_all(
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
        &page,
    )?;
    let uri = url_builder(&base, &format!("readlists/{id}"));
    let mut links = vec![
        link_self_href(uri.clone()),
        link_start(&base),
        link_search(&base),
    ];
    links.extend(link_page(&uri, &page, entries.total));

    Ok(opds_json(
        Json(FeedDto {
            metadata: FeedMetadataDto {
                title: readlist.name.clone(),
                modified: Some(at_system_zone(readlist.last_modified_date)),
                items_per_page: Some(page.size),
                current_page: Some(page.page + 1),
                number_of_items: Some(entries.total),
                ..Default::default()
            },
            links,
            publications: entries
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            ..Default::default()
        })
        .into_response(),
    ))
}

#[cfg(test)]
mod tests {

    use crate::routes::collections::tests::{call, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{json, seed_readlist};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn readlists_list_and_detail() {
        let state = test_state();
        seed_base(&state.db);
        seed_readlist(&state.db, "r1", "My List", true, &["b1", "b2"]);
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/libraries/readlists", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "All libraries - Read Lists");
        assert_eq!(feed["groups"][0]["navigation"][0]["title"], "My List");

        let (status, _, body) =
            call(&state, router(), get("/opds/v2/readlists/r1", ADMIN_KEY)).await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "My List");
        assert_eq!(feed["metadata"]["numberOfItems"], 2);
        assert_eq!(feed["publications"].as_array().unwrap().len(), 2);
    }
}
