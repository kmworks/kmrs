//! Book analysis state machine, ported from `BookAnalyzer.kt` and the mediacontainer
//! extractors (`ZipExtractor` / `RarExtractor` / `PdfExtractor` / `EpubExtractor`).
//!
//! The `analyze` state machine never fails outwardly: every outcome becomes a `Media` with
//! status READY / ERROR (with an ERR_ comment) / UNSUPPORTED, exactly like the Java side.

mod analysis;
mod divina;
mod epub;
mod epub_cover;
mod epub_divina;
mod epub_extension;
mod epub_nav;
mod epub_package;
mod epub_positions;
mod href;
mod io;
mod page_hash;
mod pdf_pages;
#[cfg(test)]
mod test_support;
mod thumbnail;

pub use analysis::{Analysis, CapturedMetadataSources};
#[cfg(test)]
pub(crate) use divina::zip_entries_from;
pub use epub_extension::{
    encode_epub_extension_gz, EpubTocEntry, MediaExtensionEpub, EPUB_EXTENSION_CLASS,
};
pub use href::normalize_zip_path;
pub use thumbnail::GeneratedThumbnail;

pub struct Analyzer {
    page_hashing: u32,
    thumbnail_max_edge: u32,
    letter_count_threshold: usize,
    /// Probed kepubify executable; plain EPUBs are converted on the fly to extract real kobo
    /// span positions (`EpubExtractor.computePositions`).
    kepubify_path: Option<std::path::PathBuf>,
}

impl Analyzer {
    pub fn new(
        page_hashing: u32,
        thumbnail_max_edge: u32,
        letter_count_threshold: usize,
        kepubify_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            page_hashing,
            thumbnail_max_edge,
            letter_count_threshold,
            kepubify_path,
        }
    }
}
