//! Divina (comic archive) analysis: zip and rar entry listing, with media-type sniffing and
//! dimension probing of each entry.

use super::analysis::media;
use super::io::{open_book_file, read_full};
use super::{Analyzer, CapturedMetadataSources};
use crate::error::{MediaError, Result};
use crate::zip as zip_utils;
use crate::{detect, image};
use kmrs_core::model::media::{BookPage, Media, MediaFile, MediaStatus};
use kmrs_core::sort_locale::compare_natural;
use std::io::Read;
use std::path::Path;

impl Analyzer {
    pub(super) fn analyze_divina(
        &self,
        book_path: &Path,
        media_type: &str,
        analyze_dimensions: bool,
        sources: &mut CapturedMetadataSources,
    ) -> Media {
        let entries = match get_divina_entries(
            book_path,
            media_type,
            analyze_dimensions,
            &mut sources.comicinfo,
        ) {
            Ok(e) => e,
            Err(MediaError::Unsupported { code, .. }) => {
                return media(MediaStatus::Unsupported, None, code)
            }
            Err(e) => {
                tracing::error!("Error while analyzing book {}: {e}", book_path.display());
                return media(MediaStatus::Error, None, Some(format!("ERR_1008: {e}")));
            }
        };

        let (pages, others): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| {
            e.media_type
                .as_deref()
                .map(detect::is_image)
                .unwrap_or(false)
        });

        let error_summary = {
            let names: Vec<&str> = others
                .iter()
                .filter(|e| {
                    e.media_type
                        .as_deref()
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true)
                })
                .map(|e| e.name.as_str())
                .collect();
            if names.is_empty() {
                None
            } else {
                Some(format!("ERR_1007 [{}]", names.join(", ")))
            }
        };

        if pages.is_empty() {
            tracing::warn!("Book {} does not contain any pages", book_path.display());
            return media(MediaStatus::Error, None, Some("ERR_1006".into()));
        }

        let files = others
            .iter()
            .map(|e| MediaFile {
                file_name: e.name.clone(),
                media_type: e.media_type.clone(),
                sub_type: None,
                file_size: e.file_size,
            })
            .collect();

        Media {
            status: MediaStatus::Ready,
            page_count: pages.len() as i32,
            pages: pages
                .into_iter()
                .map(|e| BookPage {
                    file_name: e.name,
                    media_type: e.media_type.expect("pages are images"),
                    width: e.dimension.map(|d| d.0),
                    height: e.dimension.map(|d| d.1),
                    file_hash: String::new(),
                    file_size: e.file_size,
                })
                .collect(),
            files,
            comment: error_summary,
            ..media(MediaStatus::Ready, None, None)
        }
    }
}

/// `MediaContainerEntry.kt`
pub(crate) struct ContainerEntry {
    pub(crate) name: String,
    media_type: Option<String>,
    pub(crate) dimension: Option<(i32, i32)>,
    file_size: Option<i64>,
}

fn get_divina_entries(
    book_path: &Path,
    media_type: &str,
    analyze_dimensions: bool,
    captured_comicinfo: &mut Option<Vec<u8>>,
) -> Result<Vec<ContainerEntry>> {
    match media_type {
        detect::APPLICATION_ZIP => {
            get_zip_entries(book_path, analyze_dimensions, captured_comicinfo)
        }
        "application/x-rar-compressed" | detect::APPLICATION_RAR_4 | detect::APPLICATION_RAR_5 => {
            get_rar_entries(book_path, analyze_dimensions, captured_comicinfo)
        }
        // Kotlin returns UNSUPPORTED with no comment when no extractor matches
        other => Err(MediaError::unsupported(format!(
            "no divina extractor for media type {other}"
        ))),
    }
}

/// `ZipExtractor.getEntries`
fn get_zip_entries(
    book_path: &Path,
    analyze_dimensions: bool,
    captured_comicinfo: &mut Option<Vec<u8>>,
) -> Result<Vec<ContainerEntry>> {
    let file = open_book_file(book_path)?;
    // an unopenable archive is a generic getEntries failure (ERR_1008), not a coded UNSUPPORTED
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| MediaError::Other(anyhow::anyhow!("could not open zip archive: {e}")))?;
    let entries = zip_entries_from(&mut archive, analyze_dimensions)?;
    // ComicInfo.xml is usually a few KB; read it from the still-open archive handle so the
    // follow-up metadata refresh does not re-open the book file
    if let Ok(mut entry) = archive.by_name(crate::metadata::comicinfo::COMIC_INFO) {
        let mut buf = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut buf).is_ok() {
            *captured_comicinfo = Some(buf);
        }
    }
    Ok(entries)
}

/// Entry loop of `get_zip_entries`, split from file opening so tests can drive it with
/// instrumented readers.
pub(crate) fn zip_entries_from<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    analyze_dimensions: bool,
) -> Result<Vec<ContainerEntry>> {
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        // the central-directory name survives a broken local header, `entry.name_raw()` does not
        let cd_name = match archive.name_for_index(i) {
            Some(Ok(name)) => name.into_owned(),
            _ => "?".to_string(),
        };
        let mut entry = match archive.by_index(i) {
            Ok(entry) => entry,
            Err(e) => {
                // commons-compress lists entries from the central directory alone, so an
                // unreadable local header only fails that entry: it is kept with a null
                // mediaType (feeding ERR_1007) instead of aborting the whole listing
                tracing::warn!("Could not analyze entry: {cd_name}: {e}");
                entries.push(ContainerEntry {
                    name: cd_name,
                    media_type: None,
                    dimension: None,
                    file_size: None,
                });
                continue;
            }
        };
        if entry.is_dir() {
            continue;
        }
        let name = zip_utils::java_entry_name(entry.name_raw());
        let file_size = entry.size() as i64;

        // sniff the first 64 KiB; a read error leaves the entry without a media type
        // (Kotlin logs and keeps it with a null mediaType, which feeds ERR_1007)
        let mut head = vec![0u8; 65536.min(file_size.max(0) as usize)];
        let head = match read_full(&mut entry, &mut head) {
            Ok(n) => {
                head.truncate(n);
                head
            }
            Err(e) => {
                tracing::warn!("Could not analyze entry: {name}: {e}");
                entries.push(ContainerEntry {
                    name,
                    media_type: None,
                    dimension: None,
                    file_size: Some(file_size),
                });
                continue;
            }
        };
        let media_type = detect::detect_media_type(&head);
        let dimension = if analyze_dimensions && detect::is_image(&media_type) {
            // dimensions live in the image header for the common formats, which the sniffed
            // head already covers; only headers spanning the window (e.g. JPEG with a huge
            // EXIF) justify reading the whole entry — on network mounts every byte costs
            let dimension = image::get_dimension(&head).or_else(|| {
                let mut bytes = head.clone();
                if (file_size as usize) > head.len() && entry.read_to_end(&mut bytes).is_err() {
                    bytes = head.clone();
                }
                image::get_dimension(&bytes)
            });
            dimension.map(|(w, h)| (w as i32, h as i32))
        } else {
            None
        };
        entries.push(ContainerEntry {
            name,
            media_type: Some(media_type),
            dimension,
            file_size: Some(file_size),
        });
    }
    entries.sort_by(|a, b| compare_natural(&a.name, &b.name));
    Ok(entries)
}

/// `RarExtractor.getEntries`. junrar extracts solid archives sequentially just fine;
/// the `unrar` crate is used for the same reason (libarchive refuses solid archives).
fn get_rar_entries(
    book_path: &Path,
    analyze_dimensions: bool,
    captured_comicinfo: &mut Option<Vec<u8>>,
) -> Result<Vec<ContainerEntry>> {
    if unrar::Archive::new(book_path).is_multipart() {
        return Err(MediaError::unsupported_coded(
            "Multi-Volume RAR archives are not supported",
            "ERR_1004",
        ));
    }
    let mut archive = unrar::Archive::new(book_path)
        .open_for_processing()
        .map_err(map_unrar_error)?;
    let mut entries = Vec::new();
    loop {
        let header = match archive.read_header() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(e) => return Err(map_unrar_error(e)),
        };
        let e = header.entry();
        let name = e.filename.to_string_lossy().to_string();
        if e.is_directory() {
            archive = header
                .skip()
                .map_err(|e| MediaError::Other(anyhow::anyhow!(e)))?;
            continue;
        }
        let unpacked_size = e.unpacked_size as i64;
        let (bytes, next) = match header.read() {
            Ok(ok) => ok,
            Err(e) => {
                // junrar lists the remaining entries with a null mediaType; unrar cannot
                // recover mid-archive, so they are lost here (broken archives only)
                tracing::warn!("Could not analyze entry: {name}: {e}");
                entries.push(ContainerEntry {
                    name,
                    media_type: None,
                    dimension: None,
                    file_size: Some(unpacked_size),
                });
                break;
            }
        };
        archive = next;
        // the entry bytes are already fully in memory for the dimension scan; hand
        // ComicInfo.xml over for the metadata refresh instead of re-opening the archive
        if name == crate::metadata::comicinfo::COMIC_INFO {
            *captured_comicinfo = Some(bytes.clone());
        }
        let media_type = detect::detect_media_type(&bytes[..bytes.len().min(65536)]);
        let dimension = if analyze_dimensions && detect::is_image(&media_type) {
            image::get_dimension(&bytes).map(|(w, h)| (w as i32, h as i32))
        } else {
            None
        };
        entries.push(ContainerEntry {
            name,
            media_type: Some(media_type),
            dimension,
            file_size: Some(unpacked_size),
        });
    }
    entries.sort_by(|a, b| compare_natural(&a.name, &b.name));
    Ok(entries)
}

fn map_unrar_error(e: unrar::error::UnrarError) -> MediaError {
    let s = e.to_string();
    if s.to_lowercase().contains("password") {
        MediaError::unsupported_coded("Encrypted RAR archives are not supported", "ERR_1002")
    } else {
        // broken archive: a generic getEntries failure (ERR_1008)
        MediaError::Other(anyhow::anyhow!("could not read rar archive: {s}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{
        analyzer, fixtures, make_jpeg, make_png, tmpdir, write_zip,
    };

    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// RAR4 header CRC: the truncated CRC32 libunrar's `Raw::GetCRC15` expects
    /// (`~CRC32(0xffffffff, header_body) & 0xffff`), verified against the `rar4.rar` fixture.
    fn rar_header_crc(body: &[u8]) -> u16 {
        (crc32(body) & 0xFFFF) as u16
    }

    /// Builds a minimal RAR4 archive with stored (uncompressed) entries, so the rar capture
    /// path can be tested without depending on system compression tools. Layout follows RAR
    /// 4.x: signature + main header (0x73) + one file header (0x74) per entry followed by its
    /// raw data + end-of-archive header (0x7B).
    fn write_rar(path: &Path, entries: &[(&str, &[u8])]) {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"Rar!\x1A\x07\x00");

        // main archive header
        let mut main = Vec::new();
        main.push(0x73); // HEAD_TYPE
        main.extend_from_slice(&0x0000u16.to_le_bytes()); // HEAD_FLAGS
        main.extend_from_slice(&13u16.to_le_bytes()); // HEAD_SIZE
        main.extend_from_slice(&0x0000u16.to_le_bytes()); // RESERVED1
        main.extend_from_slice(&0x0000_0000u32.to_le_bytes()); // RESERVED2
        out.extend_from_slice(&rar_header_crc(&main).to_le_bytes());
        out.extend_from_slice(&main);

        for (name, data) in entries {
            let mut head = Vec::new();
            head.push(0x74); // HEAD_TYPE
            head.extend_from_slice(&0x0000u16.to_le_bytes()); // HEAD_FLAGS
            head.extend_from_slice(&(32u16 + name.len() as u16).to_le_bytes()); // HEAD_SIZE
            head.extend_from_slice(&(data.len() as u32).to_le_bytes()); // PACK_SIZE
            head.extend_from_slice(&(data.len() as u32).to_le_bytes()); // UNP_SIZE
            head.push(2); // HOST_OS = Win32
            head.extend_from_slice(&crc32(data).to_le_bytes()); // FILE_CRC
            head.extend_from_slice(&0x0000_0000u32.to_le_bytes()); // FTIME (DOS 1980-01-01)
            head.push(20); // UNP_VER
            head.push(0x30); // METHOD = STORE
            head.extend_from_slice(&(name.len() as u16).to_le_bytes()); // NAME_SIZE
            head.extend_from_slice(&0x0000_0020u32.to_le_bytes()); // ATTR = file
            head.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&rar_header_crc(&head).to_le_bytes());
            out.extend_from_slice(&head);
            out.extend_from_slice(data);
        }

        // end-of-archive header
        let end = [0x7Bu8, 0x00, 0x00, 0x07, 0x00];
        out.extend_from_slice(&rar_header_crc(&end).to_le_bytes());
        out.extend_from_slice(&end);

        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn analyze_zip_ready() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/zip.zip"), false)
            .media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.media_type.as_deref(), Some(detect::APPLICATION_ZIP));
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages[0].file_name, "komga.png");
        assert_eq!(media.pages[0].media_type, detect::IMAGE_PNG);
        assert_eq!(media.pages[0].width, None);
        assert_eq!(media.pages[0].file_size, Some(3108));
        assert_eq!(media.comment, None);
    }

    #[test]
    fn analyze_zip_with_dimensions() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/zip.zip"), true)
            .media;
        assert_eq!(media.pages[0].width, Some(48));
        assert_eq!(media.pages[0].height, Some(48));
    }

    #[test]
    fn analyze_zip_with_dimensions_beyond_sniff_head() {
        let dir = tmpdir("dims-beyond-head");
        let book = dir.join("big-exif.zip");
        // an APP1 segment just large enough to push the SOF past the 64 KiB sniff window:
        // dimensions must come from the fallback full read
        let jpeg = make_jpeg(48, 32);
        let app1_len: u16 = u16::MAX - 2; // segment length includes its own 2 bytes
        let mut padded = vec![0xFF, 0xD8, 0xFF, 0xE1];
        padded.extend_from_slice(&app1_len.to_be_bytes());
        padded.extend(std::iter::repeat_n(0u8, app1_len as usize - 2));
        padded.extend_from_slice(&jpeg[2..]);
        write_zip(&book, &[("p1.jpg", &padded)]);

        let media = analyzer().analyze(&book, true).media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.pages[0].width, Some(48));
        assert_eq!(media.pages[0].height, Some(32));
    }

    #[test]
    fn analyze_zip_tolerates_broken_local_header_offset() {
        let dir = tmpdir("broken-local-header");
        let book = dir.join("book.cbz");
        write_zip(
            &book,
            &[("a.png", &make_png(48, 48)), ("b.png", &make_png(48, 48))],
        );

        // real-world packers sometimes write a wrong local header offset into the central
        // directory; the affected entry must degrade to ERR_1007, not fail the book
        let mut bytes = std::fs::read(&book).unwrap();
        let eocd = bytes.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
        let mut p = u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        loop {
            assert_eq!(&bytes[p..p + 4], b"PK\x01\x02");
            let nlen = u16::from_le_bytes(bytes[p + 28..p + 30].try_into().unwrap()) as usize;
            let elen = u16::from_le_bytes(bytes[p + 30..p + 32].try_into().unwrap()) as usize;
            let clen = u16::from_le_bytes(bytes[p + 32..p + 34].try_into().unwrap()) as usize;
            if &bytes[p + 46..p + 46 + nlen] == b"b.png" {
                bytes[p + 42..p + 46].copy_from_slice(&8u32.to_le_bytes());
                break;
            }
            p += 46 + nlen + elen + clen;
        }
        std::fs::write(&book, &bytes).unwrap();

        let media = analyzer().analyze(&book, false).media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.comment.as_deref(), Some("ERR_1007 [b.png]"));
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages[0].file_name, "a.png");
        assert_eq!(media.files.len(), 1);
        assert_eq!(media.files[0].file_name, "b.png");
        assert_eq!(media.files[0].media_type, None);
        assert_eq!(media.files[0].file_size, None);
    }

    /// Guards the head-first dimension reads: analyzing a big entry must not pull the whole
    /// entry through the reader (kmworks/kmrs#40 — full reads collapse on network mounts)
    #[test]
    fn analyze_zip_dimensions_do_not_read_full_entries() {
        use std::cell::Cell;
        use std::io::{Cursor, Seek, SeekFrom};
        use std::rc::Rc;

        struct CountingCursor {
            inner: Cursor<Vec<u8>>,
            bytes: Rc<Cell<usize>>,
        }
        impl Read for CountingCursor {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.bytes.set(self.bytes.get() + n);
                Ok(n)
            }
        }
        impl Seek for CountingCursor {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(pos)
            }
        }

        // noise compresses badly, keeping the entry well over the 64 KiB sniff window
        let mut img = ::image::RgbImage::new(800, 600);
        let mut state = 0x9e3779b97f4a7c15u64;
        for px in img.pixels_mut() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let v = (state >> 33) as u8;
            *px = ::image::Rgb([v, v, v]);
        }
        let mut jpeg = Cursor::new(Vec::new());
        ::image::DynamicImage::ImageRgb8(img)
            .write_to(&mut jpeg, ::image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = jpeg.into_inner();
        assert!(jpeg.len() > 65536, "entry must exceed the sniff window");

        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_buf);
            writer
                .start_file("p1.jpg", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, &jpeg).unwrap();
            writer.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();

        let read_bytes = Rc::new(Cell::new(0usize));
        let mut archive = zip::ZipArchive::new(CountingCursor {
            inner: Cursor::new(zip_bytes),
            bytes: read_bytes.clone(),
        })
        .unwrap();
        let entries = zip_entries_from(&mut archive, true).unwrap();
        assert_eq!(entries[0].dimension, Some((800, 600)));
        assert!(
            read_bytes.get() < jpeg.len(),
            "dimension analysis pulled {} bytes for a {} byte entry",
            read_bytes.get(),
            jpeg.len()
        );
    }

    #[test]
    fn analyze_zip_compression_variants() {
        for name in [
            "zip-copy.zip",
            "zip-bzip2.zip",
            "zip-lzma.zip",
            "zip-ppmd.zip",
            "zip-deflate64.zip",
        ] {
            let media = analyzer()
                .analyze(&fixtures().join("archives").join(name), false)
                .media;
            assert_eq!(media.status, MediaStatus::Ready, "{name}");
            assert_eq!(media.page_count, 1, "{name}");
        }
    }

    #[test]
    fn analyze_zip_encrypted_is_error() {
        let media = analyzer()
            .analyze(&fixtures().join("archives/zip-encrypted.zip"), false)
            .media;
        assert_eq!(media.status, MediaStatus::Error);
        assert_eq!(media.media_type.as_deref(), Some(detect::APPLICATION_ZIP));
    }

    #[test]
    fn analyze_zip_without_images_is_err_1006() {
        let dir = tmpdir("err1006");
        let book = dir.join("text-only.zip");
        write_zip(&book, &[("readme.txt", b"hello world")]);
        let media = analyzer().analyze(&book, false).media;
        assert_eq!(media.status, MediaStatus::Error);
        assert_eq!(media.comment.as_deref(), Some("ERR_1006"));
    }

    #[test]
    fn analyze_zip_captures_comicinfo_for_metadata_refresh() {
        let dir = tmpdir("capture-comicinfo");
        let book = dir.join("comic.cbz");
        let png = make_png(48, 48);
        let comicinfo: &[u8] =
            br#"<?xml version="1.0"?><ComicInfo><Title>Captured</Title></ComicInfo>"#;
        write_zip(&book, &[("ComicInfo.xml", comicinfo), ("p1.png", &png)]);

        let analysis = analyzer().analyze(&book, false);
        assert_eq!(analysis.media.status, MediaStatus::Ready);
        assert_eq!(
            analysis.metadata_sources.comicinfo.as_deref(),
            Some(comicinfo)
        );
        assert!(analysis.metadata_sources.epub_opf.is_none());
    }

    #[test]
    fn analyze_zip_with_unreadable_entry_is_err_1007() {
        let dir = tmpdir("err1007");
        let book = dir.join("mixed.zip");
        let png = make_png(48, 48);
        write_zip(&book, &[("good.png", &png), ("bad.png", &png)]);

        // patch bad.png's compressed data: the read then fails on CRC / inflation
        let mut bytes = std::fs::read(&book).unwrap();
        let name = b"bad.png";
        let pos = bytes
            .windows(name.len())
            .position(|w| w == name)
            .expect("bad.png local header");
        let header = pos - 30;
        assert!(bytes[header..pos].starts_with(b"PK\x03\x04"));
        let extra_len = u16::from_le_bytes([bytes[header + 28], bytes[header + 29]]) as usize;
        let data_start = pos + name.len() + extra_len;
        for b in &mut bytes[data_start..data_start + 16] {
            *b ^= 0xFF;
        }
        std::fs::write(&book, &bytes).unwrap();

        let media = analyzer().analyze(&book, true).media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.page_count, 1);
        assert_eq!(media.pages[0].file_name, "good.png");
        assert_eq!(media.pages[0].width, Some(48));
        assert_eq!(media.comment.as_deref(), Some("ERR_1007 [bad.png]"));
        let bad = media
            .files
            .iter()
            .find(|f| f.file_name == "bad.png")
            .unwrap();
        assert_eq!(bad.media_type, None);
    }

    #[test]
    fn analyze_rar_ready() {
        for (name, pages, first_page) in
            [("rar4.rar", 3, "komga-1.png"), ("rar5.rar", 1, "komga.png")]
        {
            let media = analyzer()
                .analyze(&fixtures().join("archives").join(name), false)
                .media;
            assert_eq!(media.status, MediaStatus::Ready, "{name}");
            assert_eq!(media.page_count, pages, "{name}");
            assert!(media
                .media_type
                .as_deref()
                .unwrap()
                .starts_with("application/x-rar-compressed"));
            assert_eq!(media.pages[0].file_name, first_page, "{name}");
        }
    }

    #[test]
    fn analyze_rar_solid_ready() {
        for name in ["rar4-solid.rar", "rar5-solid.rar"] {
            let media = analyzer()
                .analyze(&fixtures().join("archives").join(name), false)
                .media;
            assert_eq!(media.status, MediaStatus::Ready, "{name}");
            assert_eq!(media.page_count, 3, "{name}");
        }
    }

    /// RAR capture: the entry bytes are already fully in memory for the dimension scan, so a
    /// ComicInfo.xml entry is captured while the archive is open — the metadata refresh can
    /// reuse it instead of re-opening the archive. Locks the branch the zip/EPUB tests can't
    /// reach (the fixture is generated, since no system rar writer is assumed).
    #[test]
    fn analyze_rar_captures_comicinfo_for_metadata_refresh() {
        let dir = tmpdir("capture-comicinfo-rar");
        let book = dir.join("comic.rar");
        let png = make_png(48, 48);
        let comicinfo: &[u8] =
            br#"<?xml version="1.0"?><ComicInfo><Title>Captured</Title></ComicInfo>"#;
        write_rar(&book, &[("ComicInfo.xml", comicinfo), ("p1.png", &png)]);

        let analysis = analyzer().analyze(&book, false);
        assert_eq!(analysis.media.status, MediaStatus::Ready);
        assert_eq!(analysis.media.page_count, 1);
        assert_eq!(analysis.media.pages[0].file_name, "p1.png");
        assert_eq!(
            analysis.metadata_sources.comicinfo.as_deref(),
            Some(comicinfo)
        );
        assert!(analysis.metadata_sources.epub_opf.is_none());
    }

    #[test]
    fn analyze_rar_encrypted_is_err_1002() {
        for name in ["rar4-encrypted.rar", "rar5-encrypted.rar"] {
            let media = analyzer()
                .analyze(&fixtures().join("archives").join(name), false)
                .media;
            assert_eq!(media.status, MediaStatus::Unsupported, "{name}");
            assert_eq!(media.comment.as_deref(), Some("ERR_1002"), "{name}");
        }
    }
}
