//! The paged keep-reading, on-deck, latest-books and latest-series feeds, at root and
//! library scope.

use super::auth::require_auth;
use super::dto::{FeedDto, FeedMetadataDto};
use super::feed::{at_system_zone, book_dao, now_system, opds_json, series_dao};
use super::libraries::check_library_access;
use super::links::{link_page, link_search, link_self_href, link_start, series_link, url_builder};
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::http::pagination::QueryPageable;
use crate::webpub::{to_opds_publication_dto, WPLinkDto, WPPublicationDto};
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::{
    BookSearch, BooleanOp, Equality, ReadStatus, SearchConditionBook, SearchConditionSeries,
    SearchContext, SeriesSearch,
};
use kmrs_db::dto_dao::{PageRequest, SortOrder};
use kmrs_media::detect;
use kmrs_service::state::AppState;

async fn list_feed(
    state: AppState,
    auth: MaybeAuth,
    request: Request,
    qp: QueryPageable,
    library_id: Option<String>,
    kind: &str,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let (library, authorized) = check_library_access(&state, user, library_id.as_deref())?;
    let ctx = SearchContext::of_user(user);
    let page_request = PageRequest {
        page: qp.pageable.page,
        size: qp.pageable.size,
        unpaged: false,
        sort: vec![],
    };
    let (title, modified) = (
        library
            .as_ref()
            .map(|l| l.name.clone())
            .unwrap_or_else(|| "All libraries".to_string()),
        library
            .as_ref()
            .map(|l| at_system_zone(l.last_modified_date))
            .unwrap_or_else(now_system),
    );

    let mut links = vec![];
    let mut navigation: Vec<WPLinkDto> = vec![];
    let mut publications: Vec<WPPublicationDto> = vec![];
    let uri;
    let total;

    match kind {
        "keep-reading" => {
            let page = PageRequest {
                sort: vec![SortOrder {
                    property: "readProgress.readDate".to_string(),
                    descending: true,
                }],
                ..page_request.clone()
            };
            let entries = book_dao(&state).find_all(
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
                &ctx,
                &page,
            )?;
            uri = url_builder(
                &base,
                &format!(
                    "libraries{}/keep-reading",
                    library
                        .as_ref()
                        .map(|l| format!("/{}", l.id))
                        .unwrap_or_default()
                ),
            );
            total = entries.total;
            publications = entries
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect();
            links.extend(link_page(&uri, &page, total));
            Ok(opds_json(
                Json(FeedDto {
                    metadata: FeedMetadataDto {
                        title: format!("{title} - Keep Reading"),
                        modified: Some(modified),
                        items_per_page: Some(page.size),
                        current_page: Some(page.page + 1),
                        number_of_items: Some(total),
                        ..Default::default()
                    },
                    links: {
                        let mut l =
                            vec![link_self_href(uri), link_start(&base), link_search(&base)];
                        l.extend(links);
                        l
                    },
                    publications,
                    ..Default::default()
                })
                .into_response(),
            ))
        }
        "on-deck" => {
            let entries = book_dao(&state).find_all_on_deck(
                &user.id,
                authorized.as_ref(),
                &user.restrictions,
                state.settings.get().recent_reading_since(),
                &page_request,
            )?;
            uri = url_builder(
                &base,
                &format!(
                    "libraries{}/on-deck",
                    library
                        .as_ref()
                        .map(|l| format!("/{}", l.id))
                        .unwrap_or_default()
                ),
            );
            total = entries.total;
            publications = entries
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect();
            links.extend(link_page(&uri, &page_request, total));
            Ok(opds_json(
                Json(FeedDto {
                    metadata: FeedMetadataDto {
                        title: format!("{title} - On Deck"),
                        modified: Some(modified),
                        items_per_page: Some(page_request.size),
                        current_page: Some(page_request.page + 1),
                        number_of_items: Some(total),
                        ..Default::default()
                    },
                    links: {
                        let mut l =
                            vec![link_self_href(uri), link_start(&base), link_search(&base)];
                        l.extend(links);
                        l
                    },
                    publications,
                    ..Default::default()
                })
                .into_response(),
            ))
        }
        "books-latest" => {
            let page = PageRequest {
                sort: vec![SortOrder {
                    property: "createdDate".to_string(),
                    descending: true,
                }],
                ..page_request.clone()
            };
            let mut conditions = vec![
                SearchConditionBook::MediaStatus {
                    operator: Equality::Is {
                        value: MediaStatus::Ready,
                    },
                },
                SearchConditionBook::Deleted {
                    deleted: BooleanOp::IsFalse,
                },
            ];
            if let Some(l) = &library {
                conditions.insert(
                    0,
                    SearchConditionBook::LibraryId {
                        operator: Equality::Is {
                            value: l.id.clone(),
                        },
                    },
                );
            }
            let entries = book_dao(&state).find_all(
                &BookSearch {
                    condition: Some(SearchConditionBook::AllOf { conditions }),
                    full_text_search: None,
                },
                &ctx,
                &page,
            )?;
            uri = url_builder(
                &base,
                &format!(
                    "libraries{}/books/latest",
                    library
                        .as_ref()
                        .map(|l| format!("/{}", l.id))
                        .unwrap_or_default()
                ),
            );
            total = entries.total;
            publications = entries
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect();
            links.extend(link_page(&uri, &page, total));
            Ok(opds_json(
                Json(FeedDto {
                    metadata: FeedMetadataDto {
                        title: format!("{title} - Latest Books"),
                        modified: Some(modified),
                        items_per_page: Some(page.size),
                        current_page: Some(page.page + 1),
                        number_of_items: Some(total),
                        ..Default::default()
                    },
                    links: {
                        let mut l =
                            vec![link_self_href(uri), link_start(&base), link_search(&base)];
                        l.extend(links);
                        l
                    },
                    publications,
                    ..Default::default()
                })
                .into_response(),
            ))
        }
        "series-latest" => {
            let page = PageRequest {
                sort: vec![SortOrder {
                    property: "lastModified".to_string(),
                    descending: true,
                }],
                ..page_request.clone()
            };
            let mut conditions = vec![
                SearchConditionSeries::Deleted {
                    deleted: BooleanOp::IsFalse,
                },
                SearchConditionSeries::OneShot {
                    operator: BooleanOp::IsFalse,
                },
            ];
            if let Some(l) = &library {
                conditions.insert(
                    0,
                    SearchConditionSeries::LibraryId {
                        operator: Equality::Is {
                            value: l.id.clone(),
                        },
                    },
                );
            }
            let entries = series_dao(&state).find_all(
                &SeriesSearch {
                    condition: Some(SearchConditionSeries::AllOf { conditions }),
                    full_text_search: None,
                },
                None,
                &ctx,
                &page,
            )?;
            uri = url_builder(
                &base,
                &format!(
                    "libraries{}/series/latest",
                    library
                        .as_ref()
                        .map(|l| format!("/{}", l.id))
                        .unwrap_or_default()
                ),
            );
            total = entries.total;
            navigation = entries
                .items
                .iter()
                .map(|s| series_link(&base, s))
                .collect();
            links.extend(link_page(&uri, &page, total));
            Ok(opds_json(
                Json(FeedDto {
                    metadata: FeedMetadataDto {
                        title: format!("{title} - Latest Series"),
                        modified: Some(modified),
                        items_per_page: Some(page.size),
                        current_page: Some(page.page + 1),
                        number_of_items: Some(total),
                        ..Default::default()
                    },
                    links: {
                        let mut l =
                            vec![link_self_href(uri), link_start(&base), link_search(&base)];
                        l.extend(links);
                        l
                    },
                    navigation,
                    ..Default::default()
                })
                .into_response(),
            ))
        }
        _ => unreachable!("unknown feed kind"),
    }
}

pub(super) async fn get_keep_reading_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, None, "keep-reading").await
}

pub(super) async fn get_keep_reading(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, Some(id), "keep-reading").await
}

pub(super) async fn get_on_deck_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, None, "on-deck").await
}

pub(super) async fn get_on_deck(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, Some(id), "on-deck").await
}

pub(super) async fn get_latest_books_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, None, "books-latest").await
}

pub(super) async fn get_latest_books(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, Some(id), "books-latest").await
}

pub(super) async fn get_latest_series_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, None, "series-latest").await
}

pub(super) async fn get_latest_series(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    list_feed(state.0, auth, request, qp, Some(id), "series-latest").await
}

#[cfg(test)]
mod tests {

    use crate::routes::collections::tests::{call, exec, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{admin_id, json, seed_read_progress, seed_rps};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn keep_reading_feed() {
        let state = test_state();
        seed_base(&state.db);
        let admin = admin_id(&state.db);
        seed_read_progress(&state.db, "b3", &admin, 3, false);
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/libraries/keep-reading", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "All libraries - Keep Reading");
        assert_eq!(feed["metadata"]["itemsPerPage"], 20);
        assert_eq!(feed["metadata"]["currentPage"], 1);
        assert_eq!(feed["metadata"]["numberOfItems"], 1);
        assert_eq!(feed["publications"].as_array().unwrap().len(), 1);
        assert!(feed["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["rel"] == "self"));
        assert!(feed["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["rel"] == "start"));
        assert!(feed["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["rel"] == "search"));
        // single page: no previous/next links
        assert!(!feed["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["rel"] == "next"));
    }

    #[tokio::test]
    async fn on_deck_feed() {
        let state = test_state();
        seed_base(&state.db);
        let admin = admin_id(&state.db);
        seed_read_progress(&state.db, "b1", &admin, 10, true);
        seed_rps(&state.db, "s1", &admin, 1, 0);
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/libraries/on-deck", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "All libraries - On Deck");
        assert_eq!(feed["metadata"]["numberOfItems"], 1);
        assert_eq!(feed["publications"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn on_deck_feed_follows_recent_reading_window() {
        let state = test_state();
        seed_base(&state.db);
        let admin = admin_id(&state.db);
        seed_read_progress(&state.db, "b1", &admin, 10, true);
        // series s1 was last read on 2021-06-01
        seed_rps(&state.db, "s1", &admin, 1, 0);
        let on_deck = || async {
            let (status, _, body) = call(
                &state,
                router(),
                get("/opds/v2/libraries/on-deck", ADMIN_KEY),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            json(&body)["metadata"]["numberOfItems"].clone()
        };

        kmrs_db::dao::settings::SettingsDao::new(state.db.clone())
            .save_setting_i64("KMRS_RECENT_READING_DAYS", 30)
            .unwrap();
        state.settings.reload();
        assert_eq!(on_deck().await, 0);

        exec(
            &state.db,
            "UPDATE READ_PROGRESS_SERIES SET MOST_RECENT_READ_DATE = ? WHERE SERIES_ID = 's1'",
            rusqlite::params![kmrs_core::time_codec::format_datetime(
                kmrs_core::time_codec::now_utc()
            )],
        );
        assert_eq!(on_deck().await, 1);
    }
}
