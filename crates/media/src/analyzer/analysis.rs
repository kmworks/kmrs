//! The `analyze` state machine: book media-type detection, dispatch to the profile analyzers,
//! and the mapping of every failure to a `Media` status.

use super::io::{open_book_file, read_full};
use super::{Analyzer, MediaExtensionEpub};
use crate::error::{MediaError, Result};
use crate::zip as zip_utils;
use crate::{container, detect};
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::search::MediaProfile;
use kmrs_core::time_codec;
use std::io::{Read, Seek};
use std::path::Path;

pub struct Analysis {
    pub media: Media,
    pub epub_extension: Option<MediaExtensionEpub>,
    /// file size of the on-the-fly kepub conversion, when one was produced for positions
    pub kepub_file_size: Option<u64>,
    /// Raw metadata documents captured while the file was open, so a follow-up metadata
    /// refresh can reuse them without re-opening the book. Empty for media types without a
    /// document.
    pub metadata_sources: CapturedMetadataSources,
}

/// Raw metadata documents captured during analysis (the file is already being read once).
///
/// `None` means the document was not present / not captured; consumers fall back to
/// re-reading the book file in that case.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapturedMetadataSources {
    /// Raw `ComicInfo.xml` entry bytes (zip/rar books), when the archive contains one.
    pub comicinfo: Option<Vec<u8>>,
    /// Raw EPUB OPF document (`content.opf`) bytes, for EPUB books.
    pub epub_opf: Option<Vec<u8>>,
}

impl Analyzer {
    /// `BookAnalyzer.analyze`: errors are reported as Media, never as Err
    pub fn analyze(&self, book_path: &Path, analyze_dimensions: bool) -> Analysis {
        match self.analyze_internal(book_path, analyze_dimensions) {
            Ok(a) => a,
            Err(e) => {
                tracing::error!("Error while analyzing book {}: {e}", book_path.display());
                Analysis {
                    media: error_media(&e),
                    epub_extension: None,
                    kepub_file_size: None,
                    metadata_sources: CapturedMetadataSources::default(),
                }
            }
        }
    }

    fn analyze_internal(&self, book_path: &Path, analyze_dimensions: bool) -> Result<Analysis> {
        let mut metadata_sources = CapturedMetadataSources::default();
        let detected = detect_book_media_type(book_path)?;
        let mut media_type = match container::media_profile(Some(&detected)) {
            Some(_) => detected,
            None => {
                return Ok(Analysis {
                    media: media(
                        MediaStatus::Unsupported,
                        Some(detected),
                        Some("ERR_1001".into()),
                    ),
                    epub_extension: None,
                    kepub_file_size: None,
                    metadata_sources: CapturedMetadataSources::default(),
                })
            }
        };

        if is_epub_extension(book_path)
            && container::media_profile(Some(&media_type)) != Some(MediaProfile::Epub)
        {
            if is_epub_file(book_path) {
                media_type = detect::APPLICATION_EPUB.to_string();
            } else {
                tracing::warn!(
                    "Epub file is malformed, file is probably broken: {}",
                    book_path.display()
                );
                return Ok(Analysis {
                    media: media(
                        MediaStatus::Error,
                        Some(media_type),
                        Some("ERR_1032".into()),
                    ),
                    epub_extension: None,
                    kepub_file_size: None,
                    metadata_sources: CapturedMetadataSources::default(),
                });
            }
        }

        match container::media_profile(Some(&media_type)) {
            Some(MediaProfile::Divina) => {
                let media = self.analyze_divina(
                    book_path,
                    &media_type,
                    analyze_dimensions,
                    &mut metadata_sources,
                );
                Ok(Analysis {
                    media: Media {
                        media_type: Some(media_type),
                        ..media
                    },
                    epub_extension: None,
                    kepub_file_size: None,
                    metadata_sources,
                })
            }
            Some(MediaProfile::Pdf) => {
                let media = self.analyze_pdf(book_path, analyze_dimensions)?;
                Ok(Analysis {
                    media: Media {
                        media_type: Some(media_type),
                        ..media
                    },
                    epub_extension: None,
                    kepub_file_size: None,
                    metadata_sources: CapturedMetadataSources::default(),
                })
            }
            Some(MediaProfile::Epub) => {
                let (media, extension, kepub_file_size) =
                    self.analyze_epub(book_path, analyze_dimensions, &mut metadata_sources)?;
                Ok(Analysis {
                    media: Media {
                        media_type: Some(media_type),
                        ..media
                    },
                    epub_extension: Some(extension),
                    kepub_file_size,
                    metadata_sources,
                })
            }
            // media_profile returned Some above, so one of the profiles must match
            None => unreachable!(),
        }
    }
}

pub(super) fn media(
    status: MediaStatus,
    media_type: Option<String>,
    comment: Option<String>,
) -> Media {
    Media {
        book_id: String::new(),
        status,
        media_type,
        comment,
        page_count: 0,
        pages: vec![],
        files: vec![],
        extension_class: None,
        extension_value: None,
        epub_divina_compatible: false,
        epub_is_kepub: false,
        created_date: time_codec::now_utc(),
        last_modified_date: time_codec::now_utc(),
    }
}

fn error_media(e: &MediaError) -> Media {
    let comment = match e {
        MediaError::NoSuchFile(_) => "ERR_1018".to_string(),
        MediaError::Other(err)
            if err
                .downcast_ref::<std::io::Error>()
                .map(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
                .unwrap_or(false) =>
        {
            "ERR_1000".to_string()
        }
        // the bare code tells the user nothing; keep the underlying cause with it
        _ => format!("ERR_1005: {e}"),
    };
    media(MediaStatus::Error, None, Some(comment))
}

fn is_epub_extension(book_path: &Path) -> bool {
    book_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("epub"))
        .unwrap_or(false)
}

/// `EpubExtractor.isEpub`
fn is_epub_file(book_path: &Path) -> bool {
    zip_utils::get_entry_bytes(book_path, "mimetype")
        .map(|b| b.trim_ascii() == b"application/epub+zip")
        .unwrap_or(false)
}

/// `ContentDetector.detectMediaType(Path)`: sniffs the head; for zip containers the `mimetype`
/// entry is inspected with random access (Tika's ZipContainerDetector behavior) without
/// buffering the whole book.
fn detect_book_media_type(book_path: &Path) -> Result<String> {
    let mut file = open_book_file(book_path)?;
    let mut head = vec![0u8; 65536];
    let n = read_full(&mut file, &mut head)?;
    head.truncate(n);
    if head.starts_with(b"PK\x03\x04") {
        // reuse the same handle instead of a second open: on network mounts every open
        // is a round trip. A seek on a regular file cannot realistically fail; if it
        // did, we fall back to the head sniff below rather than abort the whole detect
        if file.seek(std::io::SeekFrom::Start(0)).is_ok() {
            if let Ok(mut archive) = zip::ZipArchive::new(file) {
                if let Ok(mut entry) = archive.by_name("mimetype") {
                    let mut content = String::new();
                    if entry.read_to_string(&mut content).is_ok() {
                        let trimmed = content.trim();
                        if !trimmed.is_empty() {
                            return Ok(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    Ok(detect::detect_media_type(&head))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, fixtures, make_png, tmpdir};

    #[test]
    fn analyze_7z_is_err_1001() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/7zip.7z"), false)
            .media;
        assert_eq!(media.status, MediaStatus::Unsupported);
        assert_eq!(media.comment.as_deref(), Some("ERR_1001"));
        assert_eq!(
            media.media_type.as_deref(),
            Some("application/x-7z-compressed")
        );
    }

    #[test]
    fn analyze_image_file_is_err_1001() {
        let dir = tmpdir("err1001");
        let book = dir.join("not-a-book.png");
        std::fs::write(&book, make_png(48, 48)).unwrap();
        let media = analyzer().analyze(&book, false).media;
        assert_eq!(media.status, MediaStatus::Unsupported);
        assert_eq!(media.comment.as_deref(), Some("ERR_1001"));
        assert_eq!(media.media_type.as_deref(), Some(detect::IMAGE_PNG));
    }

    #[test]
    fn analyze_missing_file_is_err_1018() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/does-not-exist.zip"), false)
            .media;
        assert_eq!(media.status, MediaStatus::Error);
        assert_eq!(media.comment.as_deref(), Some("ERR_1018"));
    }

    #[test]
    fn analyze_fake_epub_is_err_1032() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/zip-as-epub.epub"), false)
            .media;
        assert_eq!(media.status, MediaStatus::Error);
        assert_eq!(media.comment.as_deref(), Some("ERR_1032"));
        assert_eq!(media.media_type.as_deref(), Some(detect::APPLICATION_ZIP));
        assert!(media.pages.is_empty());
    }
}
