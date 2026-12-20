//! EPUB cover lookup across the OPF cover declarations and file-naming heuristics.

use super::epub_package::{open_epub, parse_xml, EpubPackage, ManifestItem};
use super::href::{normalize_href, percent_decode, resolve_relative};
use crate::container::PageContent;
use crate::error::{MediaError, Result};
use std::path::Path;

/// `EpubExtractor.getCover` with a multi-stage fallback:
/// EPUB 3 `cover-image` property (case-insensitive) → EPUB 2 `meta[name=cover]` →
/// `id="cover-image"` → guide cover (with in-page image extraction for XHTML/HTML) →
/// id containing "cover" → href containing "cover". Candidates are tried in order and
/// the first one that reads from the archive wins.
pub(super) fn get_cover(book_path: &Path) -> Result<Option<PageContent>> {
    let mut pkg = open_epub(book_path)?;
    let cover_image_property = pkg
        .manifest
        .iter()
        .find(|item| {
            item.properties
                .iter()
                .any(|p| p.eq_ignore_ascii_case("cover-image"))
        })
        .cloned();
    let metadata_cover_item = {
        let doc = parse_xml(&pkg.opf_content)
            .map_err(|error| MediaError::unsupported(format!("could not parse OPF: {error}")))?;
        let meta_cover = doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "metadata")
            .flat_map(|m| m.children())
            .find(|c| {
                c.is_element()
                    && c.tag_name().name() == "meta"
                    && c.attribute("name")
                        .is_some_and(|v| v.eq_ignore_ascii_case("cover"))
            })
            .and_then(|m| m.attribute("content"))
            .filter(|c| !c.trim().is_empty());
        meta_cover.and_then(|id| pkg.manifest_item(id.trim()).cloned())
    };
    let id_cover_image = pkg
        .manifest
        .iter()
        .find(|item| item.id == "cover-image")
        .cloned();
    let guide_cover_item = guide_cover_item(&mut pkg);
    let id_cover_heuristic = pkg
        .manifest
        .iter()
        .filter(|item| {
            item.id.to_lowercase().contains("cover") && item.media_type.starts_with("image/")
        })
        .min_by(|a, b| {
            a.id.to_lowercase()
                .cmp(&b.id.to_lowercase())
                .then_with(|| a.href.cmp(&b.href))
        })
        .cloned();
    let href_cover_heuristic = pkg
        .manifest
        .iter()
        .filter(|item| {
            item.href.to_lowercase().contains("cover") && item.media_type.starts_with("image/")
        })
        .min_by(|a, b| {
            a.href
                .to_lowercase()
                .cmp(&b.href.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        })
        .cloned();

    let mut read_error = None;
    for item in [
        cover_image_property,
        metadata_cover_item,
        id_cover_image,
        guide_cover_item,
        id_cover_heuristic,
        href_cover_heuristic,
    ]
    .into_iter()
    .flatten()
    {
        let cover_path = normalize_href(pkg.opf_dir.as_deref(), &item.href);
        let bytes = match pkg.read_entry_bytes(&cover_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                read_error.get_or_insert(error);
                continue;
            }
        };
        return Ok(Some(PageContent {
            bytes,
            media_type: item.media_type,
        }));
    }
    match read_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// Guide cover fallback: `<guide><reference type="cover">`. XHTML/HTML targets
/// have their first in-page image extracted (`img@src`, `svg:image@xlink:href`,
/// `image@xlink:href`, `image@href`), then resolved back into the manifest.
fn guide_cover_item(pkg: &mut EpubPackage) -> Option<ManifestItem> {
    let guide_href = {
        let doc = parse_xml(&pkg.opf_content).ok()?;
        doc.descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "guide")?
            .children()
            .find(|c| {
                c.is_element()
                    && c.tag_name().name() == "reference"
                    && c.attribute("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("cover"))
            })?
            .attribute("href")
            .filter(|h| !h.trim().is_empty())
            .map(str::to_string)?
    };
    let normalized_href = normalize_href(pkg.opf_dir.as_deref(), &guide_href);
    if normalized_href.to_lowercase().ends_with(".xhtml")
        || normalized_href.to_lowercase().ends_with(".html")
    {
        let content = pkg.read_entry_string(&normalized_href)?;
        let doc = parse_xml(&content).ok()?;
        let img_href = doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "img")
            .find_map(|img| img.attribute("src"))
            .or_else(|| {
                doc.descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "image")
                    .find_map(|img| {
                        img.attributes()
                            .find(|a| a.name() == "href" || a.name().ends_with(":href"))
                            .map(|a| a.value())
                    })
            })?;
        let resolved = resolve_relative(&normalized_href, &percent_decode(img_href));
        pkg.manifest
            .iter()
            .find(|item| normalize_href(pkg.opf_dir.as_deref(), &item.href) == resolved)
            .cloned()
    } else {
        pkg.manifest
            .iter()
            .find(|item| normalize_href(pkg.opf_dir.as_deref(), &item.href) == normalized_href)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use crate::analyzer::test_support::{analyzer, make_png, tmpdir, write_epub};
    use crate::detect;

    #[test]
    fn get_cover_guide_xhtml_extracts_utf8_encoded_image() {
        let dir = tmpdir("cover-guide-utf8");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata></metadata>
  <manifest>
    <item id="cover-img" href="images/caf%C3%A9.png" media-type="image/png"/>
    <item id="cover-page" href="cover.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="cover-page"/></spine>
  <guide><reference type="cover" href="cover.xhtml"/></guide>
</package>"#;
        let page: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="images/caf%C3%A9.png"/></body></html>"#;
        let img = make_png(8, 8);
        let path = write_epub(
            &dir,
            "guide-utf8.epub",
            opf,
            &[("cover.xhtml", page), ("images/café.png", img.as_slice())],
        );
        let a = analyzer();
        let media = a.analyze(&path, false).media;
        let poster = a
            .get_poster(&path, &media)
            .unwrap()
            .expect("cover via guide xhtml img with utf8 percent-encoded path");
        assert_eq!(poster.media_type, detect::IMAGE_PNG);
        assert_eq!(poster.bytes, img);
    }

    #[test]
    fn get_cover_guide_direct_image() {
        let dir = tmpdir("cover-guide-direct");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata></metadata>
  <manifest>
    <item id="img1" href="images/cover.png" media-type="image/png"/>
  </manifest>
  <spine/>
  <guide><reference type="Cover" href="images/cover.png"/></guide>
</package>"#;
        let img = make_png(8, 8);
        let path = write_epub(
            &dir,
            "guide-direct.epub",
            opf,
            &[("images/cover.png", img.as_slice())],
        );
        let a = analyzer();
        let media = a.analyze(&path, false).media;
        let poster = a
            .get_poster(&path, &media)
            .unwrap()
            .expect("cover via guide direct image");
        assert_eq!(poster.media_type, detect::IMAGE_PNG);
        assert_eq!(poster.bytes, img);
    }

    #[test]
    fn get_cover_property_and_meta_case_insensitive() {
        let dir = tmpdir("cover-case-insensitive");

        // properties="Cover-Image" (capitalized) must match
        let opf_prop = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata></metadata>
  <manifest>
    <item id="c" href="cover.png" media-type="image/png" properties="Cover-Image"/>
  </manifest>
  <spine/>
</package>"#;
        let img = make_png(8, 8);
        let p1 = write_epub(
            &dir,
            "prop-case.epub",
            opf_prop,
            &[("cover.png", img.as_slice())],
        );
        let a = analyzer();
        let media = a.analyze(&p1, false).media;
        assert_eq!(a.get_poster(&p1, &media).unwrap().unwrap().bytes, img);

        // <meta name="Cover" content="custom-id"/>
        let opf_meta = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata><meta name="Cover" content="custom-id"/></metadata>
  <manifest>
    <item id="custom-id" href="cover.png" media-type="image/png"/>
  </manifest>
  <spine/>
</package>"#;
        let p2 = write_epub(
            &dir,
            "meta-case.epub",
            opf_meta,
            &[("cover.png", img.as_slice())],
        );
        let media = a.analyze(&p2, false).media;
        assert_eq!(a.get_poster(&p2, &media).unwrap().unwrap().bytes, img);
    }

    #[test]
    fn get_cover_id_and_href_cover_heuristics() {
        let dir = tmpdir("cover-heuristics");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata></metadata>
  <manifest>
    <item id="page1" href="page1.png" media-type="image/png"/>
    <item id="coverArt" href="coverArt.png" media-type="image/png"/>
    <item id="img2" href="images/COVER.png" media-type="image/png"/>
  </manifest>
  <spine/>
</package>"#;
        let img = make_png(8, 8);
        let path = write_epub(
            &dir,
            "heuristics.epub",
            opf,
            &[
                ("page1.png", img.as_slice()),
                ("coverArt.png", img.as_slice()),
                ("images/COVER.png", img.as_slice()),
            ],
        );
        let a = analyzer();
        let media = a.analyze(&path, false).media;
        let poster = a
            .get_poster(&path, &media)
            .unwrap()
            .expect("cover via id/href heuristics");
        assert_eq!(poster.media_type, detect::IMAGE_PNG);
    }

    #[test]
    fn get_cover_skips_unreadable_high_priority_candidate() {
        let dir = tmpdir("cover-skip-missing");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata></metadata>
  <manifest>
    <item id="missing-cover" href="missing.png" media-type="image/png" properties="cover-image"/>
    <item id="cover-image" href="real.png" media-type="image/png"/>
  </manifest>
  <spine/>
</package>"#;
        let img = make_png(8, 8);
        let path = write_epub(
            &dir,
            "skip-missing.epub",
            opf,
            &[("real.png", img.as_slice())],
        );
        let a = analyzer();
        let media = a.analyze(&path, false).media;
        let poster = a
            .get_poster(&path, &media)
            .unwrap()
            .expect("cover falls back past the missing candidate");
        assert_eq!(poster.bytes, img);
    }
}
