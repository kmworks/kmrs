//! EPUB analysis: assembles resources, navigation, divina pages, layout and positions into
//! the `Media` and its EPUB extension.

use super::analysis::media;
use super::epub_divina::get_divina_pages;
use super::epub_nav::{get_landmarks, get_page_list, get_toc};
use super::epub_package::{get_resources, open_epub, parse_xml, spine_idrefs, EpubPackage};
use super::epub_positions::{compute_positions, is_kepub};
use super::href::{entry_matches, normalize_href};
use super::{Analyzer, CapturedMetadataSources, MediaExtensionEpub};
use crate::error::Result;
use kmrs_core::model::media::{Media, MediaStatus};
use std::path::Path;

impl Analyzer {
    pub(super) fn analyze_epub(
        &self,
        book_path: &Path,
        analyze_dimensions: bool,
        sources: &mut CapturedMetadataSources,
    ) -> Result<(Media, MediaExtensionEpub, Option<u64>)> {
        let mut pkg = open_epub(book_path)?;
        // the OPF document is already fully in memory from open_epub; hand it over for the
        // metadata refresh instead of letting it re-open the file
        sources.epub_opf = Some(pkg.opf_content.clone().into_bytes());

        let all_resources = get_resources(&mut pkg);
        let (resources, missing): (Vec<_>, Vec<_>) = all_resources
            .into_iter()
            .partition(|r| r.file_size.is_some());
        let is_kepub = is_kepub(&mut pkg, &resources);

        let mut errors: Vec<String> = vec![];
        let toc = match get_toc(&mut pkg) {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("Error while getting EPUB TOC: {e}");
                errors.push("ERR_1035".into());
                vec![]
            }
        };
        let landmarks = match get_landmarks(&mut pkg) {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("Error while getting EPUB Landmarks: {e}");
                errors.push("ERR_1036".into());
                vec![]
            }
        };
        let page_list = match get_page_list(&mut pkg) {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("Error while getting EPUB page list: {e}");
                errors.push("ERR_1037".into());
                vec![]
            }
        };
        let divina_pages = match get_divina_pages(self, &mut pkg, analyze_dimensions) {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("Error while getting EPUB Divina pages: {e}");
                errors.push("ERR_1038".into());
                vec![]
            }
        };

        let is_fixed_layout = !divina_pages.is_empty() || is_fixed_layout(&pkg);

        let (positions, kepub_file_size) = match compute_positions(
            &mut pkg,
            &resources,
            is_fixed_layout,
            is_kepub,
            book_path,
            self.kepubify_path.as_deref(),
        ) {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("Error while getting EPUB positions: {e}");
                errors.push("ERR_1039".into());
                (vec![], None)
            }
        };

        let missing_summary = if missing.is_empty() {
            None
        } else {
            Some(format!(
                "ERR_1033 [{}]",
                missing
                    .iter()
                    .map(|m| m.file_name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        };
        let comment = {
            let mut parts = errors;
            if let Some(s) = missing_summary {
                parts.push(s);
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" "))
            }
        };

        let divina_compatible = !divina_pages.is_empty();
        let page_count = if divina_compatible {
            divina_pages.len() as i32
        } else {
            compute_page_count(&mut pkg)
        };

        let extension = MediaExtensionEpub {
            toc,
            landmarks,
            page_list,
            is_fixed_layout,
            positions,
        };
        let media = Media {
            status: MediaStatus::Ready,
            page_count,
            pages: divina_pages,
            files: resources,
            epub_divina_compatible: divina_compatible,
            epub_is_kepub: is_kepub,
            comment,
            ..media(MediaStatus::Ready, None, None)
        };
        Ok((media, extension, kepub_file_size))
    }
}

/// `EpubExtractor.computePageCount`: 1 page per 1024 bytes of COMPRESSED data per spine entry
fn compute_page_count(pkg: &mut EpubPackage) -> i32 {
    let spine_paths: Vec<String> = spine_idrefs(&pkg.opf_content)
        .iter()
        .filter_map(|idref| {
            pkg.manifest_item(idref)
                .map(|item| normalize_href(pkg.opf_dir.as_deref(), &item.href))
        })
        .collect();
    pkg.entry_metas()
        .into_iter()
        .filter(|m| spine_paths.iter().any(|p| entry_matches(p, &m.name)))
        .map(|m| (m.compressed_size as f64 / 1024.0).ceil() as i64)
        .sum::<i64>() as i32
}

/// `EpubExtractor.isFixedLayout`
///
/// Attribute values and meta text are compared
/// case-insensitively and whitespace-trimmed, and both the EPUB 3 text form
/// (`<meta property="rendition:layout">pre-paginated</meta>`) and the
/// non-standard self-closing attribute form
/// (`<meta property="rendition:layout" content="pre-paginated"/>`) are accepted,
/// in addition to the EPUB 2 form (`<meta name="fixed-layout" content="true"/>`).
fn is_fixed_layout(pkg: &EpubPackage) -> bool {
    let Ok(doc) = parse_xml(&pkg.opf_content) else {
        return false;
    };
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "metadata")
        .flat_map(|m| m.children())
        .filter(|c| c.is_element() && c.tag_name().name() == "meta")
        .any(|meta| {
            let attr = |name: &str| {
                meta.attributes()
                    .find(|a| a.name() == name)
                    .map(|a| a.value().trim())
            };
            // EPUB 3: rendition:layout, either as element text or as a content attribute
            if attr("property").is_some_and(|v| v.eq_ignore_ascii_case("rendition:layout")) {
                let by_content =
                    attr("content").is_some_and(|v| v.eq_ignore_ascii_case("pre-paginated"));
                let by_text = meta
                    .text()
                    .map(|t| t.trim().eq_ignore_ascii_case("pre-paginated"))
                    .unwrap_or(false);
                return by_content || by_text;
            }
            // EPUB 2: <meta name="fixed-layout" content="true"/>
            if attr("name").is_some_and(|v| v.eq_ignore_ascii_case("fixed-layout")) {
                return attr("content").is_some_and(|v| v.eq_ignore_ascii_case("true"));
            }
            false
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, fixtures, tmpdir, write_epub};
    use crate::detect;

    #[test]
    fn analyze_epub_captures_opf_for_metadata_refresh() {
        let analysis = analyzer().analyze(&fixtures().join("archives/epub3.epub"), false);
        assert_eq!(analysis.media.status, MediaStatus::Ready);
        let opf = analysis
            .metadata_sources
            .epub_opf
            .as_deref()
            .expect("OPF document should be captured during EPUB analysis");
        let text = std::str::from_utf8(opf).unwrap();
        assert!(
            text.contains("<package") || text.contains("package "),
            "captured bytes should be the OPF document, got: {text:.120}"
        );
        assert!(analysis.metadata_sources.comicinfo.is_none());
    }

    #[test]
    fn analyze_epub3_ready_divina() {
        let analysis = analyzer().analyze(&fixtures().join("archives/epub3.epub"), false);
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.media_type.as_deref(), Some(detect::APPLICATION_EPUB));
        assert!(media.epub_divina_compatible);
        assert!(!media.epub_is_kepub);
        assert_eq!(media.page_count, 2);
        assert_eq!(media.pages[0].file_name, "cover.jpeg");
        assert_eq!(media.pages[0].media_type, detect::IMAGE_JPEG);
        assert_eq!(media.pages[0].file_size, Some(1638));
        assert_eq!(media.pages[1].file_name, "0_0.png");
        assert_eq!(media.pages[1].media_type, detect::IMAGE_PNG);
        assert_eq!(media.comment, None);
        assert_eq!(media.files.len(), 7);

        let ext = analysis.epub_extension.as_ref().expect("epub extension");
        assert!(ext.is_fixed_layout);
        assert_eq!(ext.toc.len(), 1);
        assert_eq!(ext.toc[0].title, "Page 1");
        assert_eq!(ext.toc[0].href.as_deref(), Some("page_1.xhtml"));
        assert_eq!(ext.landmarks.len(), 1);
        assert_eq!(ext.landmarks[0].title, "Cover");
        assert_eq!(ext.landmarks[0].href.as_deref(), Some("titlepage.xhtml"));
        assert!(ext.page_list.is_empty());

        assert_eq!(ext.positions.len(), 2);
        let p0 = &ext.positions[0];
        assert_eq!(p0.href, "titlepage.xhtml");
        assert_eq!(p0.type_, "application/xhtml+xml");
        assert_eq!(p0.kobo_span.as_deref(), Some("kobo.1.1"));
        let loc0 = p0.locations.as_ref().unwrap();
        assert_eq!(loc0.progression, Some(0.0));
        assert_eq!(loc0.position, Some(1));
        assert_eq!(loc0.total_progression, Some(0.5));
        let p1 = &ext.positions[1];
        assert_eq!(p1.href, "page_1.xhtml");
        assert_eq!(p1.locations.as_ref().unwrap().position, Some(2));
        assert_eq!(p1.locations.as_ref().unwrap().total_progression, Some(1.0));
    }

    fn write_minimal_epub(dir: &Path, name: &str, metadata_xml: &str) -> std::path::PathBuf {
        let opf = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata>{metadata_xml}</metadata>
  <manifest/>
  <spine/>
</package>"#
        );
        write_epub(dir, name, &opf, &[])
    }

    #[test]
    fn epub_fixed_layout_detection_variants() {
        let dir = tmpdir("fixed-layout-variants");

        // EPUB 3 text form
        let prop_text = write_minimal_epub(
            &dir,
            "prop-text.epub",
            r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        );
        assert!(is_fixed_layout(&open_epub(&prop_text).unwrap()));

        // whitespace and casing around the rendition value
        let prop_text_loose = write_minimal_epub(
            &dir,
            "prop-text-loose.epub",
            r#"<meta property="rendition:layout"> Pre-Paginated </meta>"#,
        );
        assert!(is_fixed_layout(&open_epub(&prop_text_loose).unwrap()));

        // non-standard self-closing attribute form
        let prop_attr = write_minimal_epub(
            &dir,
            "prop-attr.epub",
            r#"<meta property="rendition:layout" content="pre-paginated"/>"#,
        );
        assert!(is_fixed_layout(&open_epub(&prop_attr).unwrap()));

        // EPUB 2 name form with case-insensitive content value
        let name_form = write_minimal_epub(
            &dir,
            "name-form.epub",
            r#"<meta name="fixed-layout" content="TRUE"/>"#,
        );
        assert!(is_fixed_layout(&open_epub(&name_form).unwrap()));

        // reflowable must not be fixed
        let reflowable = write_minimal_epub(
            &dir,
            "reflowable.epub",
            r#"<meta property="rendition:layout">reflowable</meta>"#,
        );
        assert!(!is_fixed_layout(&open_epub(&reflowable).unwrap()));

        // unrelated metadata is ignored
        let unrelated = write_minimal_epub(
            &dir,
            "unrelated.epub",
            r#"<meta name="cover" content="cover.png"/>"#,
        );
        assert!(!is_fixed_layout(&open_epub(&unrelated).unwrap()));
    }
}
