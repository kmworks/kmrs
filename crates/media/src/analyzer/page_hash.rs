//! Page content hashing: which pages get hashed, and how a page is hashed.

use super::Analyzer;
use crate::container;
use crate::error::{MediaError, Result};
use crate::{detect, hash, image};
use kmrs_core::model::media::{BookPage, Media};
use std::path::Path;

impl Analyzer {
    /// `BookAnalyzer.hashPages`: hashes the first and last `page_hashing` pages whose hash is
    /// blank. All pages are read with a single container open (network mounts charge per
    /// open), instead of reopening the archive/document for every page.
    pub fn hash_pages(&self, book_path: &Path, media: &Media) -> Result<Media> {
        let page_count = media.page_count as usize;
        let indices: Vec<usize> = media
            .pages
            .iter()
            .enumerate()
            .filter(|(index, page)| {
                page.file_hash.trim().is_empty()
                    && (*index < self.page_hashing as usize
                        || *index >= page_count.saturating_sub(self.page_hashing as usize))
            })
            .map(|(index, _)| index)
            .collect();
        let mut hashed = media.clone();
        if indices.is_empty() {
            return Ok(hashed);
        }
        let numbers: Vec<usize> = indices.iter().map(|i| i + 1).collect();
        let contents = container::get_pages_content(book_path, media, &numbers)?;
        for (index, content) in indices.iter().zip(contents.iter()) {
            hashed.pages[*index].file_hash = self.hash_page(&media.pages[*index], content)?;
        }
        Ok(hashed)
    }

    /// `BookAnalyzer.hashPage`: JPEG pages are decoded and re-encoded first (EXIF removal),
    /// everything else is hashed as-is
    /// `BookAnalyzer.hashPage`: JPEG pages are decoded and re-encoded first (EXIF removal),
    /// everything else is hashed as-is
    pub fn hash_page(&self, page: &BookPage, content: &[u8]) -> Result<String> {
        if page.media_type == detect::IMAGE_JPEG {
            let img_reader = ::image::ImageReader::new(std::io::Cursor::new(content))
                .with_guessed_format()
                .map_err(|e| {
                    MediaError::Conversion(format!("could not read jpeg page for hashing: {e}"))
                })?;
            let img = img_reader.decode().map_err(|e| {
                MediaError::Conversion(format!("could not decode jpeg page for hashing: {e}"))
            })?;
            let bytes = image::encode_jpeg(&img)?;
            return Ok(hash::compute_hash_bytes(&bytes));
        }
        Ok(hash::compute_hash_bytes(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, make_jpeg, make_png, tmpdir, write_zip};

    #[test]
    fn hash_pages_first_and_last_three() {
        let dir = tmpdir("hashpages");
        let book = dir.join("book.zip");
        let jpeg = make_jpeg(48, 48);
        let png = make_png(48, 48);
        let mut entries: Vec<(String, Vec<u8>)> = vec![];
        entries.push(("p00.jpg".to_string(), jpeg.clone()));
        for i in 1..11 {
            entries.push((format!("p{i:02}.png"), png.clone()));
        }
        entries.push(("p11.jpg".to_string(), jpeg.clone()));
        let refs: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        write_zip(&book, &refs);

        let a = analyzer();
        let media = a.analyze(&book, false).media;
        assert_eq!(media.page_count, 12);
        let hashed = a.hash_pages(&book, &media).unwrap();

        let hashed_indexes: Vec<usize> = hashed
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.file_hash.is_empty())
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hashed_indexes, vec![0, 1, 2, 9, 10, 11]);

        // JPEG pages are hashed after decode + re-encode
        let img_reader = ::image::ImageReader::new(std::io::Cursor::new(&jpeg))
            .with_guessed_format()
            .unwrap();
        let expected_jpeg_hash =
            hash::compute_hash_bytes(&image::encode_jpeg(&img_reader.decode().unwrap()).unwrap());
        assert_eq!(hashed.pages[0].file_hash, expected_jpeg_hash);
        assert_eq!(hashed.pages[11].file_hash, expected_jpeg_hash);
        // PNG pages are hashed on raw bytes
        assert_eq!(hashed.pages[1].file_hash, hash::compute_hash_bytes(&png));
    }

    #[test]
    fn hash_page_jpeg_reencodes() {
        let a = analyzer();
        let jpeg = make_jpeg(48, 48);
        let page = BookPage {
            file_name: "p1.jpg".into(),
            media_type: detect::IMAGE_JPEG.into(),
            width: None,
            height: None,
            file_hash: String::new(),
            file_size: None,
        };
        let h = a.hash_page(&page, &jpeg).unwrap();
        let img_reader = ::image::ImageReader::new(std::io::Cursor::new(&jpeg))
            .with_guessed_format()
            .unwrap();
        let expected =
            hash::compute_hash_bytes(&image::encode_jpeg(&img_reader.decode().unwrap()).unwrap());
        assert_eq!(h, expected);
    }
}
