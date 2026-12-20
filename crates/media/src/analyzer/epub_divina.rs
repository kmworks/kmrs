//! EPUB divina detection: a book whose spine pages only wrap images is read as a comic.

use super::epub_package::{spine_idrefs, EpubPackage};
use super::href::{
    entry_matches, normalize_href, normalize_zip_path, percent_decode, resolve_relative,
};
use super::Analyzer;
use crate::error::{MediaError, Result};
use crate::{detect, image};
use kmrs_core::model::media::BookPage;
use std::collections::BTreeSet;

/// `EpubExtractor.getDivinaPages`
pub(super) fn get_divina_pages(
    analyzer: &Analyzer,
    pkg: &mut EpubPackage,
    analyze_dimensions: bool,
) -> Result<Vec<BookPage>> {
    let idrefs = spine_idrefs(&pkg.opf_content);
    let spine_paths: Vec<String> = idrefs
        .iter()
        .filter_map(|idref| {
            pkg.manifest_item(idref)
                .map(|item| normalize_href(pkg.opf_dir.as_deref(), &item.href))
        })
        .collect();
    let entry_names: BTreeSet<String> = pkg.entry_metas().into_iter().map(|m| m.name).collect();
    let page_count = entry_names
        .iter()
        .filter(|n| spine_paths.iter().any(|p| entry_matches(p, n)))
        .count();

    let mut pages_with_images: Vec<Vec<String>> = vec![];
    for idref in &idrefs {
        let Some(item) = pkg.manifest_item(idref) else {
            continue;
        };
        let page_path = normalize_href(pkg.opf_dir.as_deref(), &item.href);
        if item.media_type.to_lowercase().starts_with("image") {
            pages_with_images.push(vec![normalize_zip_path(&page_path)]);
            continue;
        }
        let Some(content) = pkg.read_entry_string(&page_path) else {
            pages_with_images.push(vec![]);
            continue;
        };
        match scan_divina_page(&content, &page_path, analyzer.letter_count_threshold) {
            Ok(Some(images)) => pages_with_images.push(images),
            Ok(None) => return Ok(vec![]),
            Err(e) => return Err(e),
        }
    }

    if pages_with_images.len() != page_count {
        tracing::info!(
            "Epub Divina detection failed: book has {} pages with images, but {page_count} total pages",
            pages_with_images.len()
        );
        return Ok(vec![]);
    }
    // unique image path per page only (KCC repeats the same image within a page)
    let mut images_path: Vec<String> = vec![];
    for images in &pages_with_images {
        let mut seen: Vec<String> = vec![];
        for img in images {
            if !seen.contains(img) {
                seen.push(img.clone());
            }
        }
        images_path.extend(seen);
    }
    if images_path.len() != page_count {
        tracing::info!(
            "Epub Divina detection failed: book has {} detected images, but {page_count} total pages",
            images_path.len()
        );
        return Ok(vec![]);
    }

    let mut divina_pages: Vec<BookPage> = vec![];
    let metas = pkg.entry_metas();
    for image_path in &images_path {
        let Some(media_type) = pkg
            .manifest
            .iter()
            .find(|item| {
                entry_matches(
                    &normalize_href(pkg.opf_dir.as_deref(), &item.href),
                    image_path,
                )
            })
            .map(|item| item.media_type.clone())
        else {
            return Ok(vec![]);
        };
        if !detect::is_image(&media_type) {
            return Ok(vec![]);
        }
        let Some(meta) = metas.iter().find(|m| entry_matches(image_path, &m.name)) else {
            // Kotlin NPEs here, which the caller reports as ERR_1038
            return Err(MediaError::EntryNotFound(image_path.clone()));
        };
        let dimension = if analyze_dimensions {
            // same head-first strategy as the zip path: full read only when the header
            // spans the sniff window
            let head = pkg
                .read_entry_head(image_path, 65536)
                .ok_or_else(|| MediaError::EntryNotFound(image_path.clone()))?;
            image::get_dimension(&head)
                .or_else(|| {
                    pkg.read_entry_bytes(image_path)
                        .ok()
                        .and_then(|bytes| image::get_dimension(&bytes))
                })
                .map(|(w, h)| (w as i32, h as i32))
        } else {
            None
        };
        divina_pages.push(BookPage {
            file_name: image_path.clone(),
            media_type,
            width: dimension.map(|d| d.0),
            height: dimension.map(|d| d.1),
            file_hash: String::new(),
            file_size: Some(meta.size),
        });
    }
    if divina_pages.len() != page_count {
        tracing::info!(
            "Epub Divina detection failed: book has {} detected divina pages, but {page_count} total pages",
            divina_pages.len()
        );
        return Ok(vec![]);
    }
    Ok(divina_pages)
}

/// Single streaming pass over one spine page: counts body text in jsoup
/// `body().text()` semantics and collects `img@src` anywhere plus `image@href`/`*:href`
/// whose parent is `svg`, keeping the upstream all-`img`-then-`svg` order.
/// `Ok(None)` means the page text exceeds the threshold (book not divina compatible).
fn scan_divina_page(
    content: &str,
    page_path: &str,
    letter_count_threshold: usize,
) -> Result<Option<Vec<String>>> {
    let mut reader = quick_xml::Reader::from_reader(content.as_bytes());
    reader.config_mut().trim_text(false);
    // real-world EPUB pages carry bare `&`; the default treats them as ill-formed
    // and fails the whole page
    reader.config_mut().allow_dangling_amp = true;
    let mut buffer = Vec::new();
    // ancestor element local names; lets us detect `image` whose parent is `svg`
    let mut stack: Vec<String> = Vec::new();
    let mut inside_body = false;
    // jsoup `body().text()` parity: non-whitespace UTF-16 units accumulate and each
    // whitespace run closing a word counts as the single normalized space jsoup inserts
    let mut in_word = false;
    let mut word_count = 0usize;
    let mut non_ws_units = 0usize;
    let mut images: Vec<String> = vec![];
    let mut svg_images: Vec<String> = vec![];

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(quick_xml::events::Event::Start(e)) => {
                let qname = e.name();
                let name = xml_local_name(qname.as_ref());
                if name == "body" {
                    inside_body = true;
                } else if name == "img" {
                    push_image_attr(e.attributes().flatten(), "src", page_path, &mut images);
                } else if name == "image" && stack.last().map(|p| p == "svg").unwrap_or(false) {
                    push_image_href(e.attributes().flatten(), page_path, &mut svg_images);
                }
                stack.push(name.to_string());
            }
            Ok(quick_xml::events::Event::Empty(e)) => {
                let qname = e.name();
                let name = xml_local_name(qname.as_ref());
                if name == "img" {
                    push_image_attr(e.attributes().flatten(), "src", page_path, &mut images);
                } else if name == "image" && stack.last().map(|p| p == "svg").unwrap_or(false) {
                    push_image_href(e.attributes().flatten(), page_path, &mut svg_images);
                }
            }
            Ok(quick_xml::events::Event::End(e)) => {
                let qname = e.name();
                let name = xml_local_name(qname.as_ref());
                if name == "body" {
                    inside_body = false;
                }
                if stack.last().map(|p| p == name).unwrap_or(false) {
                    stack.pop();
                }
            }
            Ok(quick_xml::events::Event::Text(t)) if inside_body => {
                add_body_text(&t, &mut in_word, &mut word_count, &mut non_ws_units);
            }
            Ok(quick_xml::events::Event::GeneralRef(r)) if inside_body => {
                // only the 5 predefined entities and `&#...;` char refs resolve;
                // anything else (e.g. XHTML's `&nbsp;`) counts as its raw `&name;`
                // text instead of being silently dropped
                let resolved = match r.as_ref() {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "amp" => Some('&'),
                    "apos" => Some('\''),
                    "quot" => Some('"'),
                    _ => r.resolve_char_ref().ok().flatten(),
                };
                match resolved {
                    Some(c) => add_body_text(
                        c.encode_utf8(&mut [0; 4]),
                        &mut in_word,
                        &mut word_count,
                        &mut non_ws_units,
                    ),
                    None => add_body_text(
                        &format!("&{};", r.as_ref()),
                        &mut in_word,
                        &mut word_count,
                        &mut non_ws_units,
                    ),
                }
            }
            Ok(quick_xml::events::Event::CData(t)) if inside_body => {
                add_body_text(&t, &mut in_word, &mut word_count, &mut non_ws_units);
            }
            Ok(quick_xml::events::Event::Eof) => break,
            Err(e) => return Err(MediaError::Other(anyhow::anyhow!(e))),
            _ => {}
        }
        buffer.clear();
    }

    if in_word {
        word_count += 1;
    }
    let text_len = non_ws_units + word_count.saturating_sub(1);
    if text_len > letter_count_threshold {
        return Ok(None);
    }
    // upstream collects every img before every svg image; a single pass must bucket them
    images.extend(svg_images);
    Ok(Some(images))
}

/// XML local name: `xhtml:body` -> `body`
fn xml_local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// One character chunk of body text, in jsoup `body().text()` semantics: non-whitespace
/// UTF-16 units accumulate, and each whitespace run that closes a word counts as the
/// single normalized space jsoup would insert between words.
fn add_body_text(
    chunk: &str,
    in_word: &mut bool,
    word_count: &mut usize,
    non_ws_units: &mut usize,
) {
    for c in chunk.chars() {
        if c.is_whitespace() {
            if *in_word {
                *word_count += 1;
                *in_word = false;
            }
        } else {
            *in_word = true;
            *non_ws_units += c.len_utf16();
        }
    }
}

/// XML-unescaped attribute value (`&amp;` -> `&`), raw text on unescape failure.
fn attr_value(attr: &quick_xml::events::attributes::Attribute<'_>) -> String {
    quick_xml::escape::unescape(&attr.value)
        .map(|cow| cow.into_owned())
        .unwrap_or_else(|_| attr.value.clone().into_owned())
}

/// Push the value of the exact-named attribute (e.g. `src` on `img`) into `images`.
fn push_image_attr<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
    key: &'static str,
    page_path: &str,
    images: &mut Vec<String>,
) {
    for attr in attrs {
        if attr.key.as_ref() == key {
            images.push(resolve_relative(
                page_path,
                &percent_decode(&attr_value(&attr)),
            ));
        }
    }
}

/// Push `href` or namespaced `xlink:href` values into `images` (svg:image).
fn push_image_href<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
    page_path: &str,
    images: &mut Vec<String>,
) {
    for attr in attrs {
        let key = attr.key.as_ref();
        if key == "href" || key.ends_with(":href") {
            images.push(resolve_relative(
                page_path,
                &percent_decode(&attr_value(&attr)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, make_png, tmpdir, write_epub, write_zip};
    use kmrs_core::model::media::MediaStatus;

    #[test]
    fn analyze_epub_divina_svg_xlink_href() {
        let dir = tmpdir("divina-xlink-href");
        let path = dir.join("svg-xlink.epub");
        let mimetype: &[u8] = b"application/epub+zip";
        let container: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
        let opf: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">t</dc:title></metadata>
  <manifest>
    <item id="page" href="page.xhtml" media-type="application/xhtml+xml"/>
    <item id="img" href="page.png" media-type="image/png"/>
  </manifest>
  <spine><itemref idref="page"/></spine>
</package>"#;
        let page: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:xlink="http://www.w3.org/1999/xlink">
<head><title>page</title></head>
<body><svg xmlns="http://www.w3.org/2000/svg" width="1200" height="800"><image xlink:href="page.png" width="1200" height="800"/></svg></body>
</html>"#;
        write_zip(
            &path,
            &[
                ("mimetype", mimetype),
                ("META-INF/container.xml", container),
                ("content.opf", opf),
                ("page.xhtml", page),
                ("page.png", make_png(10, 10).as_slice()),
            ],
        );

        let analysis = analyzer().analyze(&path, false);
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert!(
            media.epub_divina_compatible,
            "svg page referencing its image via xlink:href should be divina compatible"
        );
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages[0].file_name, "page.png");
        assert_eq!(media.pages[0].media_type, detect::IMAGE_PNG);
        let ext = analysis.epub_extension.as_ref().expect("epub extension");
        assert!(ext.is_fixed_layout);
        assert_eq!(ext.positions.len(), 1);
    }

    #[test]
    fn analyze_epub_divina_percent_encoded_image_path() {
        let dir = tmpdir("divina-percent-encoded");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">t</dc:title></metadata>
  <manifest>
    <item id="page" href="page.xhtml" media-type="application/xhtml+xml"/>
    <item id="img" href="img/page%2001.png" media-type="image/png"/>
  </manifest>
  <spine><itemref idref="page"/></spine>
</package>"#;
        let page: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="img/page%2001.png"/></body></html>"#;
        let img = make_png(10, 10);
        let path = write_epub(
            &dir,
            "percent.epub",
            opf,
            &[("page.xhtml", page), ("img/page 01.png", img.as_slice())],
        );
        let analysis = analyzer().analyze(&path, false);
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert!(
            media.epub_divina_compatible,
            "percent-encoded image path should resolve to the real zip entry"
        );
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages[0].file_name, "img/page 01.png");
        assert_eq!(media.pages[0].media_type, detect::IMAGE_PNG);
        let ext = analysis.epub_extension.as_ref().expect("epub extension");
        assert!(ext.is_fixed_layout);
    }

    #[test]
    fn divina_text_counts_normalized_whitespace() {
        // jsoup parity: a whitespace run counts as one space, also across chunk
        // boundaries ("aaaa" + "  " + "bbbb" -> "aaaa bbbb" = 9 units)
        let html = r#"<html><body><p>aaaa</p>  <p>bbbb</p><img src="i.png"/></body></html>"#;
        assert!(matches!(scan_divina_page(html, "page.xhtml", 8), Ok(None)));
        assert!(matches!(
            scan_divina_page(html, "page.xhtml", 9),
            Ok(Some(_))
        ));
    }

    #[test]
    fn divina_text_unescape_failure_counts_raw_chunk() {
        // `&nbsp;` is not a predefined XML entity: the raw chunk still counts
        // ("a&nbsp;b" = 8 units) instead of being dropped
        let html = r"<html><body><p>a&nbsp;b</p></body></html>";
        assert!(matches!(scan_divina_page(html, "page.xhtml", 5), Ok(None)));
    }

    #[test]
    fn divina_image_src_is_xml_unescaped() {
        let html = r#"<html><body><img src="a&amp;b.png"/></body></html>"#;
        let images = scan_divina_page(html, "page.xhtml", 100).unwrap().unwrap();
        assert_eq!(images, vec!["a&b.png"]);
    }

    #[test]
    fn divina_images_keep_img_then_svg_order() {
        let html =
            r#"<html><body><svg><image xlink:href="s.png"/></svg><img src="i.png"/></body></html>"#;
        let images = scan_divina_page(html, "page.xhtml", 100).unwrap().unwrap();
        assert_eq!(images, vec!["i.png", "s.png"]);
    }
}
