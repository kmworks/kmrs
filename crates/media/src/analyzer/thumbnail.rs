//! Poster selection (best archive cover page, PDF first page, EPUB cover) and thumbnail
//! generation from it.

use super::epub_cover::get_cover;
use super::Analyzer;
use crate::container::{self, PageContent};
use crate::error::{MediaError, Result};
use crate::{detect, image, pdf};
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::search::MediaProfile;
use std::path::Path;

pub struct GeneratedThumbnail {
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub width: i32,
    pub height: i32,
    pub file_size: i64,
}

impl Analyzer {
    /// `BookAnalyzer.generateThumbnail`
    pub fn generate_thumbnail(
        &self,
        book_path: &Path,
        media: &Media,
    ) -> Result<GeneratedThumbnail> {
        if media.status != MediaStatus::Ready {
            tracing::warn!(
                "Book media is not ready, cannot generate thumbnail. Book: {}",
                book_path.display()
            );
            return Err(MediaError::NotReady);
        }
        let poster = self
            .get_poster(book_path, media)?
            .ok_or(MediaError::NoThumbnail)?;
        let bytes = image::resize(
            &poster.bytes,
            image::ImageType::Jpeg,
            self.thumbnail_max_edge,
        )?;
        let (w, h) = image::get_dimension(&bytes).unwrap_or((0, 0));
        Ok(GeneratedThumbnail {
            media_type: detect::IMAGE_JPEG.to_string(),
            file_size: bytes.len() as i64,
            width: w as i32,
            height: h as i32,
            bytes,
        })
    }

    /// `BookAnalyzer.getPoster`
    pub fn get_poster(&self, book_path: &Path, media: &Media) -> Result<Option<PageContent>> {
        match container::media_profile(media.media_type.as_deref()) {
            Some(MediaProfile::Divina) => self.find_best_cover_page(book_path, media),
            Some(MediaProfile::Pdf) => {
                let bytes = pdf::get_page_content_as_image(book_path, 1)?;
                Ok(Some(PageContent {
                    bytes,
                    media_type: detect::IMAGE_JPEG.to_string(),
                }))
            }
            Some(MediaProfile::Epub) => {
                match get_cover(book_path) {
                    Ok(Some(cover)) => return Ok(Some(cover)),
                    Err(error) if !media.epub_divina_compatible || media.pages.is_empty() => {
                        return Err(error);
                    }
                    _ => {}
                }
                if media.epub_divina_compatible {
                    let Some(page) = media.pages.first() else {
                        return Ok(None);
                    };
                    let bytes = container::get_page_content(book_path, media, 1)?;
                    Ok(Some(PageContent {
                        bytes,
                        media_type: page.media_type.clone(),
                    }))
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }

    /// Pick the first suitable cover page among the first three archive pages, falling
    /// back to the first page when none qualifies.
    ///
    /// Blank/undecodable first pages are skipped in favor of a later candidate; when
    /// every candidate fails, the first page is returned anyway so a cover is produced
    /// rather than lost.
    fn find_best_cover_page(&self, book_path: &Path, media: &Media) -> Result<Option<PageContent>> {
        let page_count = media.page_count.max(0) as usize;
        let numbers: Vec<usize> = (1..=page_count).take(3).collect();
        if numbers.is_empty() {
            return Ok(None);
        }

        // one container open covers the whole search, fallback included (network mounts
        // charge per open); a per-page failure is logged and skipped instead of aborting
        let mut reader = container::PagesReader::open(book_path, media, &numbers)?;
        // page 1 doubles as the fallback, so keep its bytes when it read but did not qualify
        let mut fallback = None;
        let mut read_error = None;
        for number in &numbers {
            let bytes = match reader.read_page(*number) {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::warn!(
                        "Error while reading cover candidate page {number} of {}: {e}",
                        book_path.display()
                    );
                    read_error.get_or_insert(e);
                    continue;
                }
            };
            let media_type = media.pages[*number - 1].media_type.clone();
            if image::is_suitable_cover_image(&bytes) {
                return Ok(Some(PageContent { bytes, media_type }));
            }
            tracing::debug!("Page {number} is not a suitable cover (blank or undecodable)");
            if *number == 1 {
                fallback = Some(PageContent { bytes, media_type });
            }
        }
        match (fallback, read_error) {
            (Some(page), _) => Ok(Some(page)),
            (None, Some(error)) => Err(error),
            (None, None) => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::analysis::media;
    use crate::analyzer::test_support::{
        analyzer, fixtures, make_jpeg, make_png, tmpdir, write_epub, write_zip,
    };
    use crate::zip as zip_utils;
    use kmrs_core::model::media::BookPage;
    use kmrs_core::time_codec;

    fn divina_media(file_names: &[(&str, &str)]) -> Media {
        Media {
            book_id: "b1".into(),
            status: MediaStatus::Ready,
            media_type: Some(detect::APPLICATION_ZIP.into()),
            comment: None,
            page_count: file_names.len() as i32,
            pages: file_names
                .iter()
                .map(|(name, media_type)| BookPage {
                    file_name: name.to_string(),
                    media_type: media_type.to_string(),
                    width: None,
                    height: None,
                    file_hash: String::new(),
                    file_size: None,
                })
                .collect(),
            files: vec![],
            extension_class: None,
            extension_value: None,
            epub_divina_compatible: false,
            epub_is_kepub: false,
            created_date: time_codec::now_utc(),
            last_modified_date: time_codec::now_utc(),
        }
    }

    fn make_solid_rgb(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let img = ::image::DynamicImage::ImageRgb8(::image::RgbImage::from_pixel(
            w,
            h,
            ::image::Rgb(rgb),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn make_white_png(w: u32, h: u32) -> Vec<u8> {
        make_solid_rgb(w, h, [255, 255, 255])
    }

    #[test]
    fn cover_skips_blank_first_page_for_second() {
        let dir = tmpdir("cover-skip-blank");
        let book = dir.join("book.cbz");
        let p1 = make_white_png(100, 100);
        let p2 = make_png(48, 48);
        write_zip(&book, &[("p1.png", &p1), ("p2.png", &p2)]);
        let media = divina_media(&[("p1.png", "image/png"), ("p2.png", "image/png")]);

        let poster = analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.bytes, p2);
        assert_eq!(poster.media_type, detect::IMAGE_PNG);
    }

    #[test]
    fn cover_uses_first_suitable_page() {
        let dir = tmpdir("cover-first-suitable");
        let book = dir.join("book.cbz");
        let p1 = make_png(48, 48);
        let p2 = make_png(100, 80);
        write_zip(&book, &[("p1.png", &p1), ("p2.png", &p2)]);
        let media = divina_media(&[("p1.png", "image/png"), ("p2.png", "image/png")]);

        let poster = analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.bytes, p1);
    }

    #[test]
    fn cover_falls_back_to_first_page_when_all_blank() {
        let dir = tmpdir("cover-all-blank");
        let book = dir.join("book.cbz");
        let p1 = make_white_png(100, 100);
        // a distinct p2, otherwise the assertion cannot tell fallback-to-first from
        // wrongly returning the second page
        let p2 = make_white_png(120, 80);
        write_zip(&book, &[("p1.png", &p1), ("p2.png", &p2)]);
        let media = divina_media(&[("p1.png", "image/png"), ("p2.png", "image/png")]);

        let poster = analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.bytes, p1);
    }

    #[test]
    fn cover_single_page_returns_it() {
        let dir = tmpdir("cover-single");
        let book = dir.join("book.cbz");
        let p1 = make_png(48, 48);
        write_zip(&book, &[("p1.png", &p1)]);
        let media = divina_media(&[("p1.png", "image/png")]);

        let poster = analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.bytes, p1);
    }

    #[test]
    fn cover_empty_media_returns_none() {
        let dir = tmpdir("cover-empty");
        let book = dir.join("book.cbz");
        write_zip(&book, &[]);
        let media = divina_media(&[]);

        assert!(analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .is_none());
    }

    #[test]
    fn cover_skips_undecodable_first_page_for_second() {
        let dir = tmpdir("cover-broken-first");
        let book = dir.join("book.cbz");
        let p2 = make_png(48, 48);
        write_zip(&book, &[("p1.png", b"not an image"), ("p2.png", &p2)]);
        let media = divina_media(&[("p1.png", "image/png"), ("p2.png", "image/png")]);

        let poster = analyzer()
            .find_best_cover_page(&book, &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.bytes, p2);
    }

    #[test]
    fn cover_skips_missing_first_page_for_second() {
        let dir = tmpdir("cover-missing-first");
        let book = dir.join("book.cbz");
        let image = make_png(48, 48);
        write_zip(&book, &[("page.png", &image)]);
        let media = divina_media(&[("missing.png", "image/png"), ("page.png", "image/png")]);

        let poster = analyzer().get_poster(&book, &media).unwrap().unwrap();
        assert_eq!(poster.bytes, image);
    }

    #[test]
    fn cover_keeps_blank_first_page_when_later_entry_is_missing() {
        let dir = tmpdir("cover-missing-later");
        let book = dir.join("book.cbz");
        let image = make_white_png(100, 100);
        write_zip(&book, &[("page.png", &image)]);
        let media = divina_media(&[("page.png", "image/png"), ("missing.png", "image/png")]);

        let poster = analyzer().get_poster(&book, &media).unwrap().unwrap();
        assert_eq!(poster.bytes, image);
    }

    #[test]
    fn get_poster_epub_without_cover_returns_none() {
        let dir = tmpdir("epub-without-cover");
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata/>
  <manifest/>
  <spine/>
</package>"#;
        let path = write_epub(&dir, "book.epub", opf, &[]);
        let media = media(
            MediaStatus::Ready,
            Some(detect::APPLICATION_EPUB.into()),
            None,
        );
        assert!(analyzer().get_poster(&path, &media).unwrap().is_none());
        assert!(matches!(
            analyzer().generate_thumbnail(&path, &media),
            Err(MediaError::NoThumbnail)
        ));
    }

    #[test]
    fn get_poster_epub_divina_falls_back_from_missing_cover() {
        let dir = tmpdir("epub-divina-missing-cover");
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata/>
  <manifest>
    <item id="cover" href="missing.png" media-type="image/png" properties="cover-image"/>
    <item id="page" href="page.png" media-type="image/png"/>
  </manifest>
  <spine/>
</package>"#;
        let image = make_png(48, 48);
        let path = write_epub(&dir, "book.epub", opf, &[("page.png", &image)]);
        let mut media = divina_media(&[("page.png", detect::IMAGE_PNG)]);
        media.media_type = Some(detect::APPLICATION_EPUB.into());
        assert!(matches!(
            analyzer().generate_thumbnail(&path, &media),
            Err(MediaError::EntryNotFound(_))
        ));

        media.epub_divina_compatible = true;
        let poster = analyzer().get_poster(&path, &media).unwrap().unwrap();
        assert_eq!(poster.bytes, image);
    }

    #[test]
    fn generate_thumbnail_from_zip() {
        let a = analyzer();
        let media = a.analyze(&fixtures().join("archives/zip.zip"), false).media;
        let thumb = a
            .generate_thumbnail(&fixtures().join("archives/zip.zip"), &media)
            .unwrap();
        assert_eq!(thumb.media_type, detect::IMAGE_JPEG);
        // source is 48x48: no upscale
        assert_eq!((thumb.width, thumb.height), (48, 48));
        assert_eq!(thumb.file_size as usize, thumb.bytes.len());
        assert_eq!(&thumb.bytes[0..3], b"\xFF\xD8\xFF");
    }

    #[test]
    fn generate_thumbnail_not_ready() {
        let media = media(MediaStatus::Unknown, None, None);
        assert!(matches!(
            analyzer().generate_thumbnail(&fixtures().join("archives/zip.zip"), &media),
            Err(MediaError::NotReady)
        ));
    }

    #[test]
    fn generate_thumbnail_preserves_extraction_errors() {
        let dir = tmpdir("thumbnail-extraction-errors");
        let missing = dir.join("missing-book");
        for media_type in [
            detect::APPLICATION_PDF,
            detect::APPLICATION_ZIP,
            detect::APPLICATION_EPUB,
        ] {
            let mut media = divina_media(&[("page.png", detect::IMAGE_PNG)]);
            media.media_type = Some(media_type.to_string());
            let result = analyzer().generate_thumbnail(&missing, &media);
            assert!(
                matches!(result, Err(MediaError::NoSuchFile(_))),
                "{media_type}: {:?}",
                result.err()
            );
        }
    }

    #[test]
    fn generate_thumbnail_reports_missing_archive_entries_as_errors() {
        let dir = tmpdir("thumbnail-missing-entries");
        let book = dir.join("book.cbz");
        write_zip(&book, &[]);
        let media = divina_media(&[("missing.png", detect::IMAGE_PNG)]);
        assert!(matches!(
            analyzer().generate_thumbnail(&book, &media),
            Err(MediaError::EntryNotFound(_))
        ));
    }

    #[test]
    fn get_poster_zip_first_page() {
        let a = analyzer();
        let media = a.analyze(&fixtures().join("archives/zip.zip"), false).media;
        let poster = a
            .get_poster(&fixtures().join("archives/zip.zip"), &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.media_type, detect::IMAGE_PNG);
        assert_eq!(&poster.bytes[0..4], b"\x89PNG");
    }

    #[test]
    fn get_poster_epub_cover() {
        let a = analyzer();
        let media = a
            .analyze(&fixtures().join("archives/epub3.epub"), false)
            .media;
        let poster = a
            .get_poster(&fixtures().join("archives/epub3.epub"), &media)
            .unwrap()
            .unwrap();
        assert_eq!(poster.media_type, detect::IMAGE_JPEG);
        assert_eq!(&poster.bytes[0..3], b"\xFF\xD8\xFF");
    }

    /// Windows tools write non-ASCII entry names without the UTF-8 flag; analysis still
    /// works (it enumerates by index), and cover/page reads must resolve those entries by
    /// the same decoded name that analysis stored.
    #[test]
    fn generate_thumbnail_from_zip_with_non_utf8_entry_names() {
        let dir = tmpdir("non-utf8-names");
        let path = dir.join("gbk.zip");
        // GBK "封面.jpg"
        let name_gbk: &[u8] = &[0xB7, 0xE2, 0xC3, 0xE6, 0x2E, 0x6A, 0x70, 0x67];
        zip_utils::write_zip_raw(&path, &[(name_gbk, &make_jpeg(48, 48))]);

        let a = analyzer();
        let analysis = a.analyze(&path, true);
        assert_eq!(analysis.media.status, MediaStatus::Ready);
        assert_eq!(analysis.media.page_count, 1);
        // the stored page name is the commons-compress decoding of the raw bytes
        assert_eq!(analysis.media.pages[0].file_name, "????.jpg");

        let thumb = a.generate_thumbnail(&path, &analysis.media).unwrap();
        assert_eq!(thumb.media_type, detect::IMAGE_JPEG);
        assert_eq!(&thumb.bytes[0..3], b"\xFF\xD8\xFF");
    }
}
