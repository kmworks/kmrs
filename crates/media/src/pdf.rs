//! PDF page rendering and extraction via hayro, ported from `PdfExtractor.kt`.
//!
//! Documents are memory-mapped: hayro parses from one contiguous byte slice, and reading
//! whole multi-hundred-megabyte comic PDFs into the heap would make the document cache
//! cost its file size per entry. The map only pages in what parsing and rendering touch.
//!
//! Threading: a parsed `Pdf` is `Send + Sync`, so the cache hands out `Arc`s and pages of
//! the same or different books render in parallel; the cache lock only guards lookup.
//! Per-render state (`RenderCache`) borrows the page, so each render builds its own.
//!
//! hayro is pure Rust but still young: parsing and rendering run under `catch_unwind`
//! so a malformed document surfaces as an error for that book instead of a panic in
//! the serving or scanning thread.

use crate::error::{MediaError, Result};
use crate::image;
use crate::lru::{file_key, key_error, FileKey, Lru};
use ::image::{DynamicImage, RgbImage};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{render_into, RenderCache, RenderSettings};
use hayro_write::pdf_writer::{self, Ref};
use hayro_write::{ChunkSettings, ExtractionError, ExtractionQuery};
use memmap2::Mmap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

const RESOLUTION: f32 = 3200.0;
/// Open documents kept process-wide. Page serving revisits the same book constantly;
/// reopening re-parses xref/page tree. The footprint is parsed structures plus the
/// resident part of the map, so a handful of entries covers the hot set (a reader
/// flips through one book at a time).
const DOC_CACHE_CAP: usize = 4;
/// PDFBox's `PDFRenderer.renderImage` refuses pages whose pixel count overflows an int.
const MAX_PIXELS: u64 = i32::MAX as u64;

fn open_error(path: &Path, e: std::io::Error) -> MediaError {
    tracing::warn!(path = %path.display(), error = ?e, "Could not open PDF file");
    if e.kind() == std::io::ErrorKind::NotFound {
        MediaError::NoSuchFile(path.display().to_string())
    } else {
        MediaError::unsupported(format!("could not open pdf document: {e}"))
    }
}

/// Runs `f`, turning a panic inside hayro into `error(message)`.
fn guarded<R>(
    f: impl FnOnce() -> Result<R>,
    error: impl FnOnce(String) -> MediaError,
) -> Result<R> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned());
        Err(error(message))
    })
}

/// Opens a document without entering the render cache; for one-shot consumers.
pub fn open_document(path: &Path) -> Result<Arc<Pdf>> {
    let file = std::fs::File::open(path).map_err(|e| open_error(path, e))?;
    // SAFETY: the map is read-only and never handed out as `&mut`. Truncating or
    // rewriting the file while it is mapped is undefined behavior (SIGBUS on most
    // platforms); library files are not expected to change under a running scan, and a
    // changed size or mtime gives the cache a new key, so a replaced file is reopened.
    let map = unsafe { Mmap::map(&file) }.map_err(|e| open_error(path, e))?;
    let pdf = guarded(
        || Pdf::new(Arc::new(map)).map_err(|e| MediaError::unsupported(e.to_string())),
        |panic| MediaError::unsupported(format!("pdf parser panicked: {panic}")),
    )
    .map_err(|e| {
        tracing::warn!(path = %path.display(), error = %e, "Could not load PDF document");
        MediaError::unsupported(format!("could not open pdf document: {e}"))
    })?;
    Ok(Arc::new(pdf))
}

static DOCS: OnceLock<Mutex<Lru<FileKey, Arc<Pdf>>>> = OnceLock::new();

fn docs() -> &'static Mutex<Lru<FileKey, Arc<Pdf>>> {
    DOCS.get_or_init(|| Mutex::new(Lru::new(DOC_CACHE_CAP)))
}

/// Returns the cached document for `path`, opening (and possibly evicting) as needed.
/// The open happens outside the lock so a slow parse of one book never stalls page
/// serving for the others; two threads racing on the same miss both parse, and the
/// first insert wins. A poisoned lock is recovered, not surfaced.
fn cached_document(path: &Path) -> Result<Arc<Pdf>> {
    let key = file_key(path).map_err(|e| key_error(path, e))?;
    let lock = || docs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(document) = lock().get(&key) {
        return Ok(document.clone());
    }
    let opened = open_document(path)?;
    let mut docs = lock();
    if let Some(document) = docs.get(&key) {
        return Ok(document.clone());
    }
    docs.insert(key, opened.clone());
    Ok(opened)
}

/// `PdfExtractor.getPageContentAsImage`: render the page at `3200 / min(cropBox.w, cropBox.h)`
/// and encode as JPEG. Serves from the render cache.
pub fn get_page_content_as_image(path: &Path, page_number: usize) -> Result<Vec<u8>> {
    render_page(&*cached_document(path)?, page_number)
}

/// Renders several pages with a single document open, in the order given. Network mounts
/// charge per open, so hashing the first and last pages must not reopen the PDF per page.
pub fn get_pages_content_as_images(path: &Path, page_numbers: &[usize]) -> Result<Vec<Vec<u8>>> {
    let document = cached_document(path)?;
    page_numbers
        .iter()
        .map(|&n| render_page(&document, n))
        .collect()
}

/// A PDF document opened once, rendering pages on demand from the same handle. Consumers
/// that must stop early (barcode scan) use this instead of the eager batch render.
/// One-shot by design: a scan touches each book once, so the handle never enters the cache.
pub struct PdfPages {
    document: Arc<Pdf>,
}

impl PdfPages {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            document: open_document(path)?,
        })
    }

    /// Renders one page from the held document; only this page is materialized.
    pub fn render(&self, page_number: usize) -> Result<Vec<u8>> {
        render_page(&self.document, page_number)
    }
}

fn page(document: &Pdf, page_number: usize) -> Result<&Page<'_>> {
    page_number
        .checked_sub(1)
        .and_then(|index| document.pages().get(index))
        .ok_or(MediaError::PageOutOfBounds(page_number))
}

fn render_page(document: &Pdf, page_number: usize) -> Result<Vec<u8>> {
    let page = page(document, page_number)?;
    let image = guarded(
        || rasterize(page, page_number),
        |panic| {
            MediaError::Conversion(format!(
                "pdf renderer panicked on page {page_number}: {panic}"
            ))
        },
    )?;
    image::encode_jpeg(&DynamicImage::ImageRgb8(image))
}

/// Pixel size follows `PDFRenderer.renderImage`: each crop box side times the scale,
/// rounded, swapped for 90°/270° rotation.
fn rasterize(page: &Page<'_>, page_number: usize) -> Result<RgbImage> {
    let (crop_width, crop_height) = crop_box_size(page);
    let scale = RESOLUTION / crop_width.min(crop_height);
    // hayro's view of the page: rotated, with degenerate boxes replaced by A4
    let (width_pt, height_pt) = page.render_dimensions();
    let too_large = || {
        MediaError::Conversion(format!(
            "pdf page {page_number} is too large to render: {width_pt} x {height_pt} pt at scale {scale}"
        ))
    };
    let to_px = |pt: f32| -> Result<u16> {
        let px = (pt * scale).round();
        if px.is_finite() && px >= 1.0 && px <= f32::from(u16::MAX) {
            Ok(px as u16)
        } else {
            Err(too_large())
        }
    };
    let (width, height) = (to_px(width_pt)?, to_px(height_pt)?);
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(too_large());
    }

    // Stretch to the rounded pixel size so the page fills the bitmap edge to edge.
    let transform = Affine::scale_non_uniform(
        f64::from(width) / f64::from(width_pt),
        f64::from(height) / f64::from(height_pt),
    ) * page.initial_transform(true).to_kurbo();
    let mut ctx = RenderContext::new(width, height);
    render_into(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut ctx,
        transform,
    );
    ctx.flush();
    let mut pixmap = Pixmap::new(width, height);
    ctx.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );

    // Opaque white backdrop: every pixel has alpha 255, so premultiplied RGBA is plain RGB.
    let rgb = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, _]| [r, g, b])
        .collect();
    RgbImage::from_raw(u32::from(width), u32::from(height), rgb)
        .ok_or_else(|| MediaError::Conversion(format!("could not convert pdf page {page_number}")))
}

/// `PdfExtractor.getPageContentAsPdf`: a new document containing only the requested page.
/// The source page comes from the render cache.
pub fn get_page_content_as_pdf(path: &Path, page_number: usize) -> Result<Vec<u8>> {
    let document = cached_document(path)?;
    page(&document, page_number)?;
    guarded(
        || extract_page(&document, page_number - 1),
        |panic| MediaError::unsupported(format!("could not extract pdf page: {panic}")),
    )
}

fn extract_page(document: &Pdf, index: usize) -> Result<Vec<u8>> {
    let settings = ChunkSettings { pretty: false };
    let out_of_bounds = |e| match e {
        ExtractionError::InvalidPageIndex(index) => MediaError::PageOutOfBounds(index + 1),
    };
    let mut next = 0;
    let mut new_ref = || {
        next += 1;
        Ref::new(next)
    };
    let extracted = hayro_write::extract(
        document,
        Box::new(&mut new_ref),
        settings,
        &[ExtractionQuery::new_page(index)],
    )
    .map_err(out_of_bounds)?;
    let page = extracted
        .root_refs
        .into_iter()
        .next()
        .ok_or(MediaError::PageOutOfBounds(index + 1))?
        .map_err(out_of_bounds)?;
    let catalog = new_ref();
    let parent = extracted.page_tree_parent_ref;
    let mut out = pdf_writer::Pdf::with_settings(settings);
    out.extend(&extracted.chunk);
    out.catalog(catalog).pages(parent);
    out.pages(parent).kids([page]).count(1);
    Ok(out.finish())
}

/// `PdfExtractor.scaleDimension`: dimensions after applying the render scale
pub fn scale_dimension(width: i32, height: i32) -> (i32, i32) {
    let scale = RESOLUTION / (width.min(height) as f32);
    (
        (width as f32 * scale).round() as i32,
        (height as f32 * scale).round() as i32,
    )
}

/// PDFBox `page.cropBox`: the inherited crop box clipped to the media box, falling back
/// to the media box when none is set. Unrotated, like PDFBox.
pub fn crop_box_size(page: &Page<'_>) -> (f32, f32) {
    let crop_box = page.intersected_crop_box();
    (crop_box.width() as f32, crop_box.height() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resources/pdf/komga.pdf")
    }

    /// A one-page PDF whose page has the given media box size in points.
    fn write_pdf(dir: &Path, width: f32, height: f32) -> PathBuf {
        let mut pdf = pdf_writer::Pdf::new();
        let (catalog, pages, page, content) = (Ref::new(1), Ref::new(2), Ref::new(3), Ref::new(4));
        pdf.catalog(catalog).pages(pages);
        pdf.pages(pages).kids([page]).count(1);
        pdf.page(page)
            .parent(pages)
            .media_box(pdf_writer::Rect::new(0.0, 0.0, width, height))
            .contents(content);
        pdf.stream(content, b"0 0 1 rg 0 0 5 5 re f");
        let path = dir.join(format!("{width}x{height}.pdf"));
        std::fs::write(&path, pdf.finish()).unwrap();
        path
    }

    #[test]
    fn render_first_page_as_jpeg() {
        let bytes = get_page_content_as_image(&fixture(), 1).unwrap();
        assert_eq!(&bytes[0..3], b"\xFF\xD8\xFF");
        let (w, h) = image::get_dimension(&bytes).unwrap();
        assert_eq!(w.min(h), 3200);
    }

    #[test]
    fn rendered_size_matches_scale_dimension() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_pdf(dir.path(), 400.0, 300.0);
        let bytes = get_page_content_as_image(&path, 1).unwrap();
        let (w, h) = image::get_dimension(&bytes).unwrap();
        let (sw, sh) = scale_dimension(400, 300);
        assert_eq!((w as i32, h as i32), (sw, sh));
    }

    #[test]
    fn render_pages_batch_matches_individual() {
        let batch = get_pages_content_as_images(&fixture(), &[1, 1]).unwrap();
        assert_eq!(batch.len(), 2);
        for bytes in &batch {
            assert_eq!(&bytes[0..3], b"\xFF\xD8\xFF");
        }
        assert_eq!(batch[0], get_page_content_as_image(&fixture(), 1).unwrap());
        // deterministic render: both entries identical
        assert_eq!(batch[0], batch[1]);
    }

    /// Renders from several threads at once must be correct and deterministic.
    #[test]
    fn render_from_multiple_threads() {
        let handles: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| get_page_content_as_image(&fixture(), 1).unwrap()))
            .collect();
        let renders: Vec<Vec<u8>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for bytes in &renders {
            assert_eq!(&bytes[0..3], b"\xFF\xD8\xFF");
        }
        assert!(renders.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn extract_single_page_pdf() {
        let bytes = get_page_content_as_pdf(&fixture(), 1).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let extracted = Pdf::new(bytes).unwrap();
        assert_eq!(extracted.pages().len(), 1);
    }

    #[test]
    fn out_of_bounds_page() {
        for page in [0, 999] {
            assert!(matches!(
                get_page_content_as_image(&fixture(), page),
                Err(MediaError::PageOutOfBounds(p)) if p == page
            ));
            assert!(matches!(
                get_page_content_as_pdf(&fixture(), page),
                Err(MediaError::PageOutOfBounds(p)) if p == page
            ));
        }
    }

    /// A long strip page scales past what a bitmap can hold; it must fail cleanly.
    #[test]
    fn oversized_page_is_a_conversion_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_pdf(dir.path(), 100.0, 3000.0);
        assert!(matches!(
            get_page_content_as_image(&path, 1),
            Err(MediaError::Conversion(_))
        ));
    }

    #[test]
    fn missing_file_is_no_such_file() {
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resources/pdf/nope.pdf");
        assert!(matches!(
            get_page_content_as_image(&missing, 1),
            Err(MediaError::NoSuchFile(_))
        ));
    }

    #[test]
    fn invalid_file_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            ("empty.pdf", &b""[..]),
            ("garbage.pdf", b"not a pdf at all"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            assert!(matches!(
                open_document(&path),
                Err(MediaError::Unsupported { .. })
            ));
        }
    }

    #[test]
    fn scale_dimension_math() {
        assert_eq!(scale_dimension(100, 200), (3200, 6400));
        assert_eq!(scale_dimension(3200, 3200), (3200, 3200));
    }
}
