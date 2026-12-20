//! Feed URL and link builders: navigation, paging and per-entity links.

use super::{rel, MEDIATYPE_OPDS_JSON};
use crate::webpub::WPLinkDto;
use kmrs_core::dto::series::SeriesDto;
use kmrs_core::model::library::Library;
use kmrs_db::dto_dao::PageRequest;

pub(super) fn url_builder(base: &str, path: &str) -> String {
    format!("{base}/opds/v2/{path}")
}

pub(super) fn wp_link(title: &str, rel: &str, href: String, type_: &str) -> WPLinkDto {
    WPLinkDto {
        title: Some(title.to_string()),
        rel: Some(rel.to_string()),
        href: Some(href),
        type_: Some(type_.to_string()),
        ..Default::default()
    }
}

pub(super) fn link_start(base: &str) -> WPLinkDto {
    wp_link(
        "Home",
        rel::START,
        url_builder(base, "catalog"),
        MEDIATYPE_OPDS_JSON,
    )
}

pub(super) fn link_search(base: &str) -> WPLinkDto {
    WPLinkDto {
        title: Some("Search".to_string()),
        rel: Some(rel::SEARCH.to_string()),
        type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
        href: Some(format!("{}{{?query}}", url_builder(base, "search"))),
        templated: Some(true),
        ..Default::default()
    }
}

pub(super) fn link_self_href(href: String) -> WPLinkDto {
    WPLinkDto {
        rel: Some(rel::SELF.to_string()),
        href: Some(href),
        ..Default::default()
    }
}

pub(super) fn link_page(uri: &str, page: &PageRequest, total: i64) -> Vec<WPLinkDto> {
    let size = page.size.max(1) as i64;
    let total_pages = (total + size - 1) / size;
    let number = page.page as i64;
    let mut links = vec![];
    if number > 0 {
        links.push(WPLinkDto {
            rel: Some(rel::PREVIOUS.to_string()),
            href: Some(format!("{uri}?page={}", number - 1)),
            ..Default::default()
        });
    }
    if number + 1 < total_pages {
        links.push(WPLinkDto {
            rel: Some(rel::NEXT.to_string()),
            href: Some(format!("{uri}?page={}", number + 1)),
            ..Default::default()
        });
    }
    links
}

pub(super) fn library_link(base: &str, library: &Library) -> WPLinkDto {
    WPLinkDto {
        title: Some(library.name.clone()),
        href: Some(url_builder(base, &format!("libraries/{}", library.id))),
        type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
        ..Default::default()
    }
}

pub(super) fn series_link(base: &str, series: &SeriesDto) -> WPLinkDto {
    WPLinkDto {
        title: Some(series.metadata.title.clone()),
        href: Some(url_builder(base, &format!("series/{}", series.id))),
        type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
        ..Default::default()
    }
}

pub(super) fn collection_link(
    base: &str,
    collection: &kmrs_core::dto::collection::CollectionDto,
) -> WPLinkDto {
    WPLinkDto {
        title: Some(collection.name.clone()),
        href: Some(url_builder(base, &format!("collections/{}", collection.id))),
        type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
        ..Default::default()
    }
}

pub(super) fn readlist_link(
    base: &str,
    readlist: &kmrs_core::dto::readlist::ReadListDto,
) -> WPLinkDto {
    WPLinkDto {
        title: Some(readlist.name.clone()),
        href: Some(url_builder(base, &format!("readlists/{}", readlist.id))),
        type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
        ..Default::default()
    }
}
