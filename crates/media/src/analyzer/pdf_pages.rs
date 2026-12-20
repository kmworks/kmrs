//! PDF analysis: one page per document page, sized from its crop box.

use super::analysis::media;
use super::Analyzer;
use crate::error::{MediaError, Result};
use crate::pdf;
use kmrs_core::model::media::{BookPage, Media, MediaStatus};
use std::path::Path;

impl Analyzer {
    pub(super) fn analyze_pdf(&self, book_path: &Path, analyze_dimensions: bool) -> Result<Media> {
        let pages = get_pdf_pages(book_path, analyze_dimensions)?;
        Ok(Media {
            status: MediaStatus::Ready,
            page_count: pages.len() as i32,
            pages,
            ..media(MediaStatus::Ready, None, None)
        })
    }
}

/// `PdfExtractor.getPages`: page name is the 1-based index; dimensions come from the crop box
fn get_pdf_pages(book_path: &Path, analyze_dimensions: bool) -> Result<Vec<BookPage>> {
    let document = pdf::open_document(book_path)?;
    let mut pages = vec![];
    for index in 0..document.pages().len() {
        let page = document
            .pages()
            .get(index)
            .map_err(|e| MediaError::unsupported(format!("could not get pdf page {index}: {e}")))?;
        let dimension = if analyze_dimensions {
            let (w, h) = crop_box_size(&page);
            Some((w.round() as i32, h.round() as i32))
        } else {
            None
        };
        pages.push(BookPage {
            file_name: (index + 1).to_string(),
            media_type: String::new(),
            width: dimension.map(|d| d.0),
            height: dimension.map(|d| d.1),
            file_hash: String::new(),
            file_size: None,
        });
    }
    Ok(pages)
}

/// PDFBox `page.cropBox` semantics: falls back to the media box
fn crop_box_size(page: &pdfium_render::prelude::PdfPage<'_>) -> (f32, f32) {
    let boundaries = page.boundaries();
    match boundaries.crop().or_else(|_| boundaries.media()) {
        Ok(b) => (b.bounds.width().value, b.bounds.height().value),
        Err(_) => (page.width().value, page.height().value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, fixtures};
    use crate::detect;

    #[test]
    fn analyze_pdf_ready() {
        if !pdf::pdf_available() {
            eprintln!("libpdfium not available, skipping");
            return;
        }
        let media = analyzer()
            .analyze(&fixtures().join("pdf/komga.pdf"), true)
            .media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.media_type.as_deref(), Some(detect::APPLICATION_PDF));
        assert!(media.page_count > 0);
        assert_eq!(media.pages[0].file_name, "1");
        assert!(media.pages[0].width.is_some());
    }
}
