//! Series navigation feeds (all, latest, publisher-filtered) and the series detail
//! acquisition feed.

use super::atom::{atom_response, write_feed, AtomLink, Entry, EntryNav, Feed};
use super::feed::{
    entries_plain, link_page, link_start, now_zoned, page_request, series_entry_nav,
};
use super::urls::{encode_query_param, uri, with_query};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url_from_headers;
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::routes::restriction;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::*;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_db::dto_dao::referential::ReferentialDao;
use kmrs_db::dto_dao::series::SeriesDtoDao;
use kmrs_db::dto_dao::{DtoPage, SortOrder as DbSortOrder};
use kmrs_service::state::AppState;

pub(super) async fn get_all_series(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let search_term = query.params.first("search").map(str::to_string);
    let publishers = query.params.all("publisher");

    let mut conditions = vec![];
    if let Some(term) = &search_term {
        conditions.push(SearchConditionSeries::Title {
            title: StringOp::Contains {
                value: term.clone(),
            },
        });
    }
    if !publishers.is_empty() {
        conditions.push(SearchConditionSeries::AnyOf {
            conditions: publishers
                .iter()
                .map(|p| SearchConditionSeries::Publisher {
                    publisher: Equality::Is { value: p.clone() },
                })
                .collect(),
        });
    }
    conditions.push(SearchConditionSeries::Deleted {
        deleted: BooleanOp::IsFalse,
    });

    let sort = if search_term.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        vec![DbSortOrder {
            property: "relevance".into(),
            descending: false,
        }]
    } else {
        vec![DbSortOrder {
            property: "metadata.titleSort".into(),
            descending: false,
        }]
    };

    let series_page = SeriesDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &SeriesSearch {
                condition: Some(SearchConditionSeries::AllOf { conditions }),
                full_text_search: None,
            },
            None,
            &SearchContext::of_user(user),
            &page_request(query.pageable.page, query.pageable.size, sort),
        )?;

    let mut builder_params: Vec<(&str, &str)> = vec![];
    if let Some(term) = &search_term {
        builder_params.push(("search", term));
    }
    for publisher in publishers {
        builder_params.push(("publisher", publisher));
    }
    let builder = with_query(&uri(&base, "/series"), &builder_params);
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &series_page,
        query.pageable.page,
        query.pageable.size,
    ));

    let title = match &search_term {
        Some(term) if !term.trim().is_empty() => format!("Series search for: {term}"),
        _ => "All series".to_string(),
    };

    Ok(atom_response(write_feed(&Feed {
        id: "allSeries".to_string(),
        title,
        updated: now_zoned(),
        entries: series_page
            .items
            .iter()
            .map(|s| series_entry_nav(s, &base))
            .collect(),
        links,
    })))
}

pub(super) async fn get_latest_series(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let series_page = SeriesDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &SeriesSearch {
                condition: Some(SearchConditionSeries::Deleted {
                    deleted: BooleanOp::IsFalse,
                }),
                full_text_search: None,
            },
            None,
            &SearchContext::of_user(user),
            &page_request(
                query.pageable.page,
                query.pageable.size,
                vec![DbSortOrder {
                    property: "lastModified".into(),
                    descending: true,
                }],
            ),
        )?;

    let builder = uri(&base, "/series/latest");
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &series_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "latestSeries".to_string(),
        title: "Latest series".to_string(),
        updated: now_zoned(),
        entries: series_page
            .items
            .iter()
            .map(|s| series_entry_nav(s, &base))
            .collect(),
        links,
    })))
}

pub(super) async fn get_publishers(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let publishers = ReferentialDao::new(state.db.clone())
        .find_all_publishers(user.get_authorized_library_ids(None).as_ref())?;

    // the Kotlin side pages a distinct-publisher query; the dao already returns the full
    // distinct list in the same order, so paging in memory is equivalent
    let total = publishers.len() as i64;
    let size = query.pageable.size.max(1) as usize;
    let offset = (query.pageable.page as usize) * size;
    let items: Vec<String> = publishers.into_iter().skip(offset).take(size).collect();

    let builder = uri(&base, "/publishers");
    let page = DtoPage {
        items: items.clone(),
        total,
        sorted: true,
    };
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "allPublishers".to_string(),
        title: "All publishers".to_string(),
        updated: now_zoned(),
        entries: items
            .iter()
            .map(|publisher| {
                Entry::Nav(EntryNav {
                    title: publisher.clone(),
                    updated: now_zoned(),
                    id: format!("publisher:{}", encode_query_param(publisher)),
                    content: String::new(),
                    link: AtomLink::nav(
                        "subsection",
                        with_query(&uri(&base, "/series"), &[("publisher", publisher)]),
                    ),
                })
            })
            .collect(),
        links,
    })))
}

pub(super) async fn get_one_series(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let series = SeriesDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_by_id(&id, &user.id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    restriction::check_series_dto(user, &series)?;

    let books_page = BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            &BookSearch {
                condition: Some(SearchConditionBook::AllOf {
                    conditions: vec![
                        SearchConditionBook::SeriesId {
                            operator: Equality::Is { value: id.clone() },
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
                    property: "metadata.numberSort".into(),
                    descending: false,
                }],
            ),
        )?;

    let entries = entries_plain(&state, &books_page.items, &base)?;
    let builder = uri(&base, &format!("/series/{id}"));
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &books_page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: series.id.clone(),
        title: series.metadata.title.clone(),
        updated: kmrs_core::time_codec::to_zoned_date_time(series.last_modified),
        entries,
        links,
    })))
}

#[cfg(test)]
mod tests {
    use crate::routes::opds_v1::test_support::{
        admin, authed, body_string, seed_book_pages, seed_library, seed_progress, seed_publisher,
        seed_series, test_app, test_state, ADMIN_KEY,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn series_feed_pagination_and_filters() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "Library One");
        seed_library(&state, "lib2", "Library Two");
        seed_series(&state, "s1", "lib1", "Berserk");
        seed_series(&state, "s2", "lib1", "Naruto");
        seed_series(&state, "s3", "lib2", "Bleach");
        seed_publisher(&state, "s1", "Hakusensha");
        seed_publisher(&state, "s2", "Shueisha");
        let app = test_app(&state);

        // unpaged: all three
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/series", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 3);
        assert!(xml.contains("<title>All series</title>"));
        assert!(!xml.contains("rel=\"next\""));
        assert!(!xml.contains("rel=\"previous\""));

        // page 0 of 2: next present, previous absent
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/series?page=0&size=2", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 2);
        assert!(xml.contains("rel=\"next\" href=\"http://localhost/opds/v1.2/series?page=1\""));
        assert!(!xml.contains("rel=\"previous\""));

        // page 1 of 2: previous present, next absent
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/series?page=1&size=2", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 1);
        assert!(xml.contains("rel=\"previous\" href=\"http://localhost/opds/v1.2/series?page=0\""));
        assert!(!xml.contains("rel=\"next\""));

        // search: title changes and the search param is carried into self/next links
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/series?search=ber", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert!(xml.contains("<title>Series search for: ber</title>"));
        assert_eq!(xml.matches("<entry>").count(), 1);
        assert!(xml.contains("<id>s1</id>"));

        // publisher filter
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/series?publisher=Shueisha", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 1);
        assert!(xml.contains("<id>s2</id>"));
    }

    #[tokio::test]
    async fn one_series_feed_page_streaming() {
        let state = test_state();
        let user = admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "Berserk");
        // all pages the same supported type: direct media type, no convert
        seed_book_pages(
            &state,
            "b1",
            "s1",
            "lib1",
            "Berserk v01",
            1.0,
            &["image/png", "image/png"],
        );
        // mixed page types: jpeg convert branch
        seed_book_pages(
            &state,
            "b2",
            "s1",
            "lib1",
            "Berserk v02",
            2.0,
            &["image/png", "image/gif"],
        );
        seed_progress(&state, "b1", &user.id, 1, false);
        let app = test_app(&state);

        let response = app
            .oneshot(authed("/opds/v1.2/series/s1", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;

        // the pse namespace is declared inline on each page-streaming link, not on the root
        assert!(xml.contains("<feed xmlns=\"http://www.w3.org/2005/Atom\">"));

        // the series detail feed has no series-title prepend (only latest/keep-reading/readlist feeds do)
        assert!(xml.contains("<title>Berserk v01</title>"));
        assert!(xml.contains("<title>Berserk v02</title>"));

        // b1: same-type pages stream as-is, with progress attributes
        assert!(xml.contains("<link href=\"http://localhost/opds/v1.2/books/b1/pages/{pageNumber}\" xmlns:pse=\"http://vaemendis.net/opds-pse/ns\" pse:count=\"2\" pse:lastRead=\"1\" pse:lastReadDate=\""));
        // b2: mixed types fall back to jpeg convert
        assert!(xml.contains("<link href=\"http://localhost/opds/v1.2/books/b2/pages/{pageNumber}?convert=jpeg\" xmlns:pse=\"http://vaemendis.net/opds-pse/ns\" pse:count=\"2\" type=\"image/jpeg\" rel=\"http://vaemendis.net/opds-pse/stream\"/>"));

        // feed metadata
        assert!(xml.contains("<id>s1</id>"));
        assert!(xml.contains("<title>Berserk</title>"));
        // acquisition links: thumbnail/small, thumbnail, file acquisition
        assert!(xml.contains("rel=\"http://opds-spec.org/image/thumbnail\" href=\"http://localhost/opds/v1.2/books/b1/thumbnail/small\""));
        assert!(xml.contains("rel=\"http://opds-spec.org/image\" href=\"http://localhost/opds/v1.2/books/b1/thumbnail\""));
        assert!(xml.contains("rel=\"http://opds-spec.org/acquisition\" href=\"http://localhost/opds/v1.2/books/b1/file/Berserk%20v01.cbz\""));
        // content includes extension and size
        assert!(xml.contains("cbz - 0 B"));
    }

    #[tokio::test]
    async fn publishers_feed() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "Berserk");
        seed_series(&state, "s2", "lib1", "Naruto");
        seed_publisher(&state, "s1", "Hakusensha");
        seed_publisher(&state, "s2", "Dark Horse");
        let app = test_app(&state);

        let response = app
            .oneshot(authed("/opds/v1.2/publishers", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 2);
        assert!(xml.contains("<id>publisher:Dark%20Horse</id>"));
        assert!(xml.contains("<id>publisher:Hakusensha</id>"));
        assert!(xml.contains("/opds/v1.2/series?publisher=Dark%20Horse"));
    }

    #[tokio::test]
    async fn publishers_feed_paginates() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        for i in 0..21 {
            let series_id = format!("s{i}");
            let publisher = format!("Publisher {i:02}");
            seed_series(&state, &series_id, "lib1", &publisher);
            seed_publisher(&state, &series_id, &publisher);
        }
        let app = test_app(&state);

        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/publishers", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 20);
        assert!(xml.contains("rel=\"next\" href=\"http://localhost/opds/v1.2/publishers?page=1\""));
        assert!(!xml.contains("rel=\"previous\""));

        let response = app
            .oneshot(authed("/opds/v1.2/publishers?page=1", ADMIN_KEY))
            .await
            .unwrap();
        let xml = body_string(response).await;
        assert_eq!(xml.matches("<entry>").count(), 1);
        assert!(
            xml.contains("rel=\"previous\" href=\"http://localhost/opds/v1.2/publishers?page=0\"")
        );
        assert!(!xml.contains("rel=\"next\""));
    }
}
