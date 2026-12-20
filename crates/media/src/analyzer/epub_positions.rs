//! Kobo spans: kepub detection, and the reading positions mapped onto kobo spans (native, or
//! from an on-the-fly kepubify conversion).

use super::epub_package::EpubPackage;
use crate::error::Result;
use kmrs_core::dto::progression::{R2Location, R2Locator};
use kmrs_core::model::media::{MediaFile, MediaFileSubType};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// `EpubExtractor.isKepub`: any spine page whose class list contains the koboSpan token.
/// A cheap byte pre-filter skips most pages; hits then reuse the same class-token check as
/// `scan_kobo_spans` (no full HTML parse, and no false positives from stylesheets,
/// `koboSpan2` classes or prose mentions).
pub(super) fn is_kepub(pkg: &mut EpubPackage, resources: &[MediaFile]) -> bool {
    for file in resources
        .iter()
        .filter(|r| r.sub_type == Some(MediaFileSubType::EpubPage))
    {
        let Ok(content) = pkg.read_entry_bytes(&file.file_name) else {
            continue;
        };
        if contains_kobo_span_class(&content) {
            return true;
        }
    }
    false
}

/// Precise koboSpan detection: element `class` attribute whose whitespace-separated token
/// list contains `koboSpan` (same rule as `scan_kobo_spans`), over all elements.
fn contains_kobo_span_class(content: &[u8]) -> bool {
    if find_subslice(content, b"koboSpan", 0).is_none() {
        return false;
    }
    let html = String::from_utf8_lossy(content);
    let hay = html.as_bytes();
    let mut search_from = 0;
    while let Some(start) = find_subslice(hay, b"<", search_from) {
        let Some(tag_end) = find_subslice(hay, b">", start) else {
            break;
        };
        let tag = &html[start..=tag_end];
        if extract_attr(tag, "class")
            .map(|c| c.split_whitespace().any(|c| c == "koboSpan"))
            .unwrap_or(false)
        {
            return true;
        }
        search_from = tag_end + 1;
    }
    false
}

/// `EpubExtractor.computePositions`; also reports the file size of the kepub conversion, when
/// one was produced (stored as a book projection by the caller).
pub(super) fn compute_positions(
    pkg: &mut EpubPackage,
    resources: &[MediaFile],
    is_fixed_layout: bool,
    is_kepub: bool,
    book_path: &Path,
    kepubify_path: Option<&Path>,
) -> Result<(Vec<R2Locator>, Option<u64>)> {
    let reading_order: Vec<&MediaFile> = resources
        .iter()
        .filter(|r| r.sub_type == Some(MediaFileSubType::EpubPage))
        .collect();

    let (kobo_positions, kepub_file_size): (KoboSpans, Option<u64>) = if is_fixed_layout {
        (HashMap::new(), None)
    } else if is_kepub {
        (
            compute_positions_from_kobo_span(&reading_order, &mut |name| {
                pkg.read_entry_string(name)
            })?,
            None,
        )
    } else if let Some(kepubify_path) = kepubify_path {
        let (spans, size) = positions_via_kepubify(kepubify_path, book_path, &reading_order);
        (
            spans.unwrap_or_else(|| {
                tracing::warn!(
                    "Could not convert to Kepub to compute positions: {}",
                    book_path.display()
                );
                HashMap::new()
            }),
            size,
        )
    } else {
        (HashMap::new(), None)
    };

    let mut start_position = 1i32;
    let mut positions: Vec<R2Locator> = vec![];
    if is_fixed_layout {
        for file in &reading_order {
            positions.push(R2Locator {
                href: file.file_name.clone(),
                type_: file
                    .media_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".into()),
                title: None,
                locations: Some(R2Location {
                    fragments: vec![],
                    progression: Some(0.0),
                    position: Some(start_position),
                    total_progression: None,
                }),
                text: None,
                kobo_span: Some("kobo.1.1".into()),
            });
            start_position += 1;
        }
    } else {
        for file in &reading_order {
            let position_count =
                ((file.file_size.unwrap_or(0) as f64 / 1024.0).ceil() as i32).max(1);
            for p in 0..position_count {
                let progression = p as f32 / position_count as f32;
                let kobo_span = if position_count == 1 || p == 0 {
                    Some("kobo.1.1".to_string())
                } else {
                    kobo_positions.get(&file.file_name).and_then(|entries| {
                        entries
                            .iter()
                            .min_by(|a, b| {
                                (progression - a.1)
                                    .abs()
                                    .partial_cmp(&(progression - b.1).abs())
                                    .expect("progressions are finite")
                            })
                            .map(|e| e.0.clone())
                    })
                };
                positions.push(R2Locator {
                    href: file.file_name.clone(),
                    type_: file
                        .media_type
                        .clone()
                        .unwrap_or_else(|| "application/octet-stream".into()),
                    title: None,
                    locations: Some(R2Location {
                        fragments: vec![],
                        progression: Some(progression),
                        position: Some(start_position),
                        total_progression: None,
                    }),
                    text: None,
                    kobo_span,
                });
                start_position += 1;
            }
        }
    }

    let total = positions.len() as f32;
    Ok((
        positions
            .into_iter()
            .map(|mut l| {
                if let Some(loc) = &mut l.locations {
                    loc.total_progression = loc.position.map(|p| p as f32 / total);
                }
                l
            })
            .collect(),
        kepub_file_size,
    ))
}

/// koboSpan id → progression, per resource file name
type KoboSpans = HashMap<String, Vec<(String, f32)>>;

/// `EpubExtractor`: plain EPUBs are converted to a temporary KEPUB so positions can be read
/// from real kobo spans; the converted file is deleted right after. The spans are `None` when
/// the converted file could not be parsed; the converted file size is reported either way.
fn positions_via_kepubify(
    kepubify_path: &Path,
    book_path: &Path,
    reading_order: &[&MediaFile],
) -> (Option<KoboSpans>, Option<u64>) {
    // the output name is derived from the source file stem, so same-named EPUBs converted
    // concurrently would clobber each other in the shared temp dir — isolate per call
    let Some(tmp) = tempfile::tempdir().ok() else {
        return (None, None);
    };
    let Some(kepub) = crate::kepubify::convert(kepubify_path, book_path, Some(tmp.path())) else {
        return (None, None);
    };
    let size = std::fs::metadata(&kepub).ok().map(|m| m.len());
    let spans = std::fs::File::open(&kepub)
        .ok()
        .and_then(|f| zip::ZipArchive::new(f).ok())
        .and_then(|mut archive| {
            compute_positions_from_kobo_span(reading_order, &mut |name| {
                let mut entry = archive.by_name(name).ok()?;
                let mut buf = Vec::new();
                entry.read_to_end(&mut buf).ok()?;
                Some(String::from_utf8_lossy(&buf).into_owned())
            })
            .ok()
        });
    (spans, size)
}

/// `EpubExtractor.computePositionsFromKoboSpan`: koboSpan id → progression per resource.
/// Byte offsets approximate jsoup's UTF-16 `sourceRange().endPos()` (identical for ASCII).
fn compute_positions_from_kobo_span(
    reading_order: &[&MediaFile],
    supplier: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<KoboSpans> {
    let mut map = HashMap::new();
    for file in reading_order {
        let entries = supplier(&file.file_name)
            .map(|html| scan_kobo_spans(&html, file.file_size.unwrap_or(0)))
            .unwrap_or_default();
        map.insert(file.file_name.clone(), entries);
    }
    Ok(map)
}

fn scan_kobo_spans(html: &str, file_size: i64) -> Vec<(String, f32)> {
    let hay = html.as_bytes();
    let mut out = vec![];
    let mut search_from = 0;
    while let Some(start) = find_subslice(hay, b"<span", search_from) {
        let Some(tag_end) = find_subslice(hay, b">", start) else {
            break;
        };
        let tag = &html[start..=tag_end];
        let is_kobo_span = extract_attr(tag, "class")
            .map(|c| c.split_whitespace().any(|c| c == "koboSpan"))
            .unwrap_or(false);
        if is_kobo_span {
            if let Some(id) = extract_attr(tag, "id") {
                if !id.is_empty() {
                    let end_pos = find_subslice(hay, b"</span>", tag_end)
                        .map(|i| i + "</span>".len())
                        .unwrap_or(tag_end + 1);
                    out.push((id, end_pos as f32 / file_size.max(1) as f32));
                }
            }
        }
        search_from = tag_end + 1;
    }
    out
}

fn find_subslice(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
}

/// Attribute extraction from a raw HTML/XML tag string; handles single and double quotes
fn extract_attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(i) = tag.find(&needle) {
            let rest = &tag[i + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, fixtures, tmpdir, write_zip};
    use crate::analyzer::Analyzer;
    use kmrs_core::model::media::MediaStatus;

    #[test]
    fn analyze_epub_text_book_positions() {
        let analysis = analyzer().analyze(
            &fixtures().join("epub/The Incomplete Theft - Ralph Burke.epub"),
            false,
        );
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert!(!media.epub_divina_compatible);
        assert!(!media.epub_is_kepub);
        assert_eq!(media.page_count, 14);
        assert_eq!(media.files.len(), 8);
        assert_eq!(media.comment, None);

        let ext = analysis.epub_extension.as_ref().unwrap();
        assert!(!ext.is_fixed_layout);
        assert_eq!(ext.toc.len(), 1);
        assert_eq!(ext.toc[0].title, "The Incomplete Theft");
        assert_eq!(
            ext.toc[0].href.as_deref(),
            Some("OEBPS/@public@vhost@g@gutenberg@html@files@65659@65659-h@65659-h-0.htm_split_001.html")
        );
        assert_eq!(ext.landmarks.len(), 1);
        assert_eq!(ext.landmarks[0].title, "Cover");

        let positions = &ext.positions;
        assert_eq!(positions.len(), 35);
        let at = |i: usize| positions[i].locations.as_ref().unwrap();
        assert_eq!(positions[0].href, "titlepage.xhtml");
        assert_eq!(at(0).position, Some(1));
        assert_eq!(positions[0].kobo_span.as_deref(), Some("kobo.1.1"));
        assert!((at(0).total_progression.unwrap() - 1.0 / 35.0).abs() < 1e-6);

        assert!(positions[1].href.ends_with("split_000.html"));
        assert_eq!(at(1).position, Some(2));
        assert_eq!(at(1).progression, Some(0.0));
        assert_eq!(at(2).position, Some(3));
        assert_eq!(at(2).progression, Some(0.5));
        assert_eq!(positions[2].kobo_span, None);

        assert!(positions[3].href.ends_with("split_001.html"));
        assert_eq!(at(3).position, Some(4));

        assert!(positions[4].href.ends_with("split_002.html"));
        assert_eq!(at(4).position, Some(5));
        assert_eq!(at(4).progression, Some(0.0));
        assert_eq!(at(34).position, Some(35));
        assert!((at(34).progression.unwrap() - 30.0 / 31.0).abs() < 1e-6);
        assert_eq!(at(34).total_progression, Some(1.0));
    }

    fn executable_script(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn kepub_fixture_paths(
        dir: &Path,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let source = dir.join("plain-book.epub");
        let converted = dir.join("converted.epub");
        let script = dir.join("kepubify");
        (source, converted, script)
    }

    /// Builds a plain EPUB and its would-be kepubify output (same page with kobo spans).
    /// The plain page is 2440 bytes: 3 positions at progressions 0, 1/3, 2/3. In the converted
    /// page the kobo.9.9 span ends at byte 1303 (progression 1303/2440 ≈ 0.53), the nearest
    /// span for both p1 and p2.
    fn write_plain_and_converted_epubs(source: &Path, converted: &Path) {
        let text1 = "lorem ".repeat(200);
        let text2 = "ipsum ".repeat(200);
        let container = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
        let opf = br#"<?xml version="1.0" encoding="UTF-8"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf" unique-identifier="id">
  <metadata><dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/">id</dc:identifier></metadata>
  <manifest><item id="p1" href="page1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="p1"/></spine>
</package>"#;
        let plain_page = format!("<html><body><p>{text1}</p><p>{text2}</p></body></html>");
        assert_eq!(
            plain_page.len(),
            2440,
            "position math depends on the page size"
        );
        let converted_page = format!(
            "<html><body><span class=\"koboSpan\" id=\"kobo.1.1\"></span><p>{text1}<span class=\"koboSpan\" id=\"kobo.9.9\"></span></p><p>{text2}<span class=\"koboSpan\" id=\"kobo.9.10\"></span></p></body></html>"
        );
        write_zip(
            source,
            &[
                ("mimetype", b"application/epub+zip".as_slice()),
                ("META-INF/container.xml", container.as_slice()),
                ("content.opf", opf.as_slice()),
                ("page1.xhtml", plain_page.as_bytes()),
            ],
        );
        write_zip(
            converted,
            &[
                ("mimetype", b"application/epub+zip".as_slice()),
                ("META-INF/container.xml", container.as_slice()),
                ("content.opf", opf.as_slice()),
                ("page1.xhtml", converted_page.as_bytes()),
            ],
        );
    }

    #[test]
    fn analyze_epub_positions_from_kepubify_conversion() {
        let dir = tmpdir("kepub-positions");
        let (source, converted, script) = kepub_fixture_paths(&dir);
        write_plain_and_converted_epubs(&source, &converted);
        executable_script(
            &script,
            &format!("#!/bin/sh\ncp \"{}\" \"$3\"\n", converted.display()),
        );

        let analysis = Analyzer::new(3, 300, 15, Some(script.clone())).analyze(&source, false);
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert!(!media.epub_is_kepub);
        assert_eq!(
            analysis.kepub_file_size,
            Some(std::fs::metadata(&converted).unwrap().len())
        );

        let ext = analysis.epub_extension.as_ref().unwrap();
        assert!(!ext.is_fixed_layout);
        let positions = &ext.positions;
        // 2440 bytes -> 3 positions; p0 is hardcoded, p1/p2 map to spans of the converted file
        assert_eq!(positions.len(), 3);
        assert_eq!(positions[0].kobo_span.as_deref(), Some("kobo.1.1"));
        assert_eq!(positions[1].kobo_span.as_deref(), Some("kobo.9.9"));
        assert_eq!(positions[2].kobo_span.as_deref(), Some("kobo.9.9"));
        // conversion runs in a per-call temp dir, nothing leaks into the shared one
        assert!(!std::env::temp_dir().join("plain-book.kepub.epub").exists());
    }

    #[test]
    fn analyze_epub_positions_kepubify_failure_degrades() {
        let dir = tmpdir("kepub-positions-fail");
        let (source, converted, script) = kepub_fixture_paths(&dir);
        write_plain_and_converted_epubs(&source, &converted);
        executable_script(&script, "#!/bin/sh\nexit 1\n");

        let analysis = Analyzer::new(3, 300, 15, Some(script.clone())).analyze(&source, false);
        assert_eq!(analysis.media.status, MediaStatus::Ready);
        assert_eq!(analysis.kepub_file_size, None);
        let ext = analysis.epub_extension.as_ref().unwrap();
        let positions = &ext.positions;
        assert_eq!(positions.len(), 3);
        assert_eq!(positions[0].kobo_span.as_deref(), Some("kobo.1.1"));
        assert_eq!(positions[1].kobo_span, None);
        assert_eq!(positions[2].kobo_span, None);
    }

    #[test]
    fn scan_kobo_spans_offsets() {
        let html = r#"<html><body><p><span class="koboSpan" id="kobo.1.1"></span>some text<span id="kobo.2.1" class="koboSpan other"></span></p></body></html>"#;
        let spans = scan_kobo_spans(html, html.len() as i64);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].0, "kobo.1.1");
        assert_eq!(spans[1].0, "kobo.2.1");
        assert!(spans[0].1 > 0.0 && spans[0].1 < spans[1].1 && spans[1].1 <= 1.0);
    }

    #[test]
    fn kobo_span_requires_class_token() {
        assert!(contains_kobo_span_class(
            b"<html><body><span class=\"koboSpan\"/></body></html>"
        ));
        assert!(contains_kobo_span_class(
            b"<html><body><span class=\"other koboSpan\"/></body></html>"
        ));
        assert!(!contains_kobo_span_class(
            b"<html><head><style>.koboSpan{}</style></head></html>"
        ));
        assert!(!contains_kobo_span_class(
            b"<html><body><span class=\"koboSpan2\"/></body></html>"
        ));
        assert!(!contains_kobo_span_class(
            b"<html><body><p>koboSpan</p></body></html>"
        ));
    }
}
