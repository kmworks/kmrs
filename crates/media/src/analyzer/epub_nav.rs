//! EPUB navigation: table of contents, page list and landmarks, from the nav document with
//! the NCX and the OPF guide as fallbacks.

use super::epub_package::{parse_xml, EpubPackage};
use super::href::{normalize_href, parent_dir};
use super::EpubTocEntry;
use crate::error::Result;

struct ResourceContent {
    path: String,
    content: String,
}

/// `EpubPackage.getNavResource()`
fn get_nav_resource(pkg: &mut EpubPackage) -> Option<ResourceContent> {
    let nav = pkg
        .manifest
        .iter()
        .find(|item| item.properties.contains("nav"))?
        .clone();
    let href = normalize_href(pkg.opf_dir.as_deref(), &nav.href);
    let content = pkg.read_entry_string(&href)?;
    Some(ResourceContent {
        path: href,
        content,
    })
}

/// `EpubPackage.getNcxResource()`
fn get_ncx_resource(pkg: &mut EpubPackage) -> Option<ResourceContent> {
    const NCX_IDS: [&str; 3] = ["toc", "ncx", "ncxtoc"];
    let ncx = pkg
        .manifest
        .iter()
        .find(|item| item.media_type == "application/x-dtbncx+xml")
        .or_else(|| {
            pkg.manifest
                .iter()
                .find(|item| NCX_IDS.contains(&item.id.as_str()))
        })?
        .clone();
    let href = normalize_href(pkg.opf_dir.as_deref(), &ncx.href);
    let content = pkg.read_entry_string(&href)?;
    Some(ResourceContent {
        path: href,
        content,
    })
}

/// `EpubExtractor.getToc`
pub(super) fn get_toc(pkg: &mut EpubPackage) -> Result<Vec<EpubTocEntry>> {
    if let Some(nav) = get_nav_resource(pkg) {
        let entries = process_nav(&nav.content, parent_dir(&nav.path), "toc");
        if !entries.is_empty() {
            return Ok(entries);
        }
    }
    if let Some(ncx) = get_ncx_resource(pkg) {
        return Ok(process_ncx(
            &ncx.content,
            parent_dir(&ncx.path),
            "navMap",
            "navPoint",
        ));
    }
    Ok(vec![])
}

/// `EpubExtractor.getPageList`
pub(super) fn get_page_list(pkg: &mut EpubPackage) -> Result<Vec<EpubTocEntry>> {
    if let Some(nav) = get_nav_resource(pkg) {
        let entries = process_nav(&nav.content, parent_dir(&nav.path), "page-list");
        if !entries.is_empty() {
            return Ok(entries);
        }
    }
    if let Some(ncx) = get_ncx_resource(pkg) {
        return Ok(process_ncx(
            &ncx.content,
            parent_dir(&ncx.path),
            "pageList",
            "pageTarget",
        ));
    }
    Ok(vec![])
}

/// `EpubExtractor.getLandmarks`
pub(super) fn get_landmarks(pkg: &mut EpubPackage) -> Result<Vec<EpubTocEntry>> {
    if let Some(nav) = get_nav_resource(pkg) {
        let entries = process_nav(&nav.content, parent_dir(&nav.path), "landmarks");
        if !entries.is_empty() {
            return Ok(entries);
        }
    }
    Ok(process_opf_guide(pkg))
}

/// `processNav`
fn process_nav(content: &str, nav_dir: Option<String>, nav_type: &str) -> Vec<EpubTocEntry> {
    let Ok(doc) = parse_xml(content) else {
        return vec![];
    };
    let Some(nav) = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "nav")
        .find(|n| {
            n.attributes()
                .any(|a| a.name().ends_with("type") && a.value() == nav_type)
        })
    else {
        return vec![];
    };
    let Some(ol) = nav
        .children()
        .find(|c| c.is_element() && c.tag_name().name() == "ol")
    else {
        return vec![];
    };
    ol.children()
        .filter(|c| c.is_element() && c.tag_name().name() == "li")
        .filter_map(|li| nav_li_to_toc_entry(&li, nav_dir.as_deref()))
        .collect()
}

fn nav_li_to_toc_entry(
    li: &roxmltree::Node<'_, '_>,
    nav_dir: Option<&str>,
) -> Option<EpubTocEntry> {
    let title = li
        .children()
        .find(|c| c.is_element() && (c.tag_name().name() == "a" || c.tag_name().name() == "span"))
        .map(|c| text_content(&c))?;
    let href = li
        .children()
        .find(|c| c.is_element() && c.tag_name().name() == "a")
        .and_then(|a| a.attribute("href"))
        .map(|h| normalize_href(nav_dir, h));
    let children = li
        .children()
        .find(|c| c.is_element() && c.tag_name().name() == "ol")
        .map(|ol| {
            ol.children()
                .filter(|c| c.is_element() && c.tag_name().name() == "li")
                .filter_map(|li2| nav_li_to_toc_entry(&li2, nav_dir))
                .collect()
        })
        .unwrap_or_default();
    Some(EpubTocEntry {
        title,
        href,
        children,
    })
}

/// `processNcx`
fn process_ncx(
    content: &str,
    ncx_dir: Option<String>,
    level1: &str,
    level2: &str,
) -> Vec<EpubTocEntry> {
    let Ok(doc) = parse_xml(content) else {
        return vec![];
    };
    let mut out = vec![];
    for map in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == level1)
    {
        for el in map
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == level2)
        {
            if let Some(entry) = ncx_el_to_toc_entry(&el, level2, ncx_dir.as_deref()) {
                out.push(entry);
            }
        }
    }
    out
}

fn ncx_el_to_toc_entry(
    el: &roxmltree::Node<'_, '_>,
    level2: &str,
    ncx_dir: Option<&str>,
) -> Option<EpubTocEntry> {
    let title = el
        .children()
        .find(|c| c.is_element() && c.tag_name().name() == "navLabel")
        .and_then(|l| {
            l.children()
                .find(|c| c.is_element() && c.tag_name().name() == "text")
        })
        .map(|t| text_content(&t))?;
    let href = el
        .children()
        .find(|c| c.is_element() && c.tag_name().name() == "content")
        .and_then(|c| c.attribute("src"))
        .map(|s| normalize_href(ncx_dir, s));
    let children = el
        .children()
        .filter(|c| c.is_element() && c.tag_name().name() == level2)
        .filter_map(|c| ncx_el_to_toc_entry(&c, level2, ncx_dir))
        .collect();
    Some(EpubTocEntry {
        title,
        href,
        children,
    })
}

/// `processOpfGuide`
fn process_opf_guide(pkg: &EpubPackage) -> Vec<EpubTocEntry> {
    let Ok(doc) = parse_xml(&pkg.opf_content) else {
        return vec![];
    };
    let Some(guide) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "guide")
    else {
        return vec![];
    };
    guide
        .descendants()
        .filter(|c| c.is_element() && c.tag_name().name() == "reference")
        .map(|r| EpubTocEntry {
            title: r.attribute("title").unwrap_or_default().to_string(),
            href: r
                .attribute("href")
                .filter(|h| !h.is_empty())
                .map(|h| normalize_href(pkg.opf_dir.as_deref(), h)),
            children: vec![],
        })
        .collect()
}

/// jsoup `element.text()`: descendant text nodes, whitespace-normalized
fn text_content(node: &roxmltree::Node<'_, '_>) -> String {
    let text: String = node
        .descendants()
        .filter(|n| n.is_text())
        .map(|n| n.text().unwrap_or(""))
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::fixtures;

    #[test]
    fn ncx_toc_parsing() {
        let content = std::fs::read_to_string(fixtures().join("epub/toc.ncx")).unwrap();
        let toc = process_ncx(&content, None, "navMap", "navPoint");
        assert!(toc.len() >= 3);
        assert_eq!(toc[0].title, "COVER");
        assert_eq!(
            toc[0].href.as_deref(),
            Some("Text/Mart_9780553897852_epub_cvi_r1.htm#b02-cvi")
        );
        assert_eq!(toc[1].title, "BRAN");
        assert_eq!(toc[2].title, "APPENDIX");
        assert!(!toc[2].children.is_empty());
        assert_eq!(toc[2].children[0].title, "THE KINGS AND THEIR COURTS");
        assert_eq!(
            toc[2].children[0].href.as_deref(),
            Some("Text/Mart_9780553897852_epub_app_r1.htm#apps01.00")
        );
    }

    #[test]
    fn nav_toc_landmarks_pagelist_parsing() {
        let content = std::fs::read_to_string(fixtures().join("epub/nav.xhtml")).unwrap();

        let toc = process_nav(&content, None, "toc");
        assert_eq!(toc.len(), 7);
        assert_eq!(toc[0].title, "Cover");
        assert_eq!(toc[0].href.as_deref(), Some("cover.xhtml"));
        assert_eq!(toc[4].title, "An unlinked heading");
        assert_eq!(toc[4].href, None);
        assert_eq!(toc[5].title, "Introduction");
        assert_eq!(toc[5].children.len(), 4);
        assert_eq!(toc[5].children[0].title, "Spring");
        assert_eq!(
            toc[5].children[0].href.as_deref(),
            Some("chapter 001.xhtml")
        );
        assert_eq!(
            toc[5].children[1].href.as_deref(),
            Some("chapter 027.xhtml")
        );
        assert_eq!(
            toc[5].children[2].href.as_deref(),
            Some("chapter053.xhtml#what:why")
        );

        let landmarks = process_nav(&content, None, "landmarks");
        assert_eq!(landmarks.len(), 2);
        assert_eq!(landmarks[0].title, "Begin Reading");
        assert_eq!(landmarks[0].href.as_deref(), Some("cover.xhtml#coverimage"));

        let page_list = process_nav(&content, None, "page-list");
        assert_eq!(page_list.len(), 8);
        assert_eq!(page_list[0].title, "Cover Page");
        assert_eq!(page_list[0].href.as_deref(), Some("xhtml/cover.xhtml"));
        assert_eq!(
            page_list[1].href.as_deref(),
            Some("xhtml/title.xhtml#pg_iii")
        );
        assert_eq!(page_list[7].title, "iv");
    }
}
