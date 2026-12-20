//! Fixtures and book builders shared by the analyzer test modules.

use super::Analyzer;
use std::path::Path;

pub(super) fn fixtures() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resources")
}

pub(super) fn analyzer() -> Analyzer {
    Analyzer::new(3, 300, 15, None)
}

pub(super) fn make_png(w: u32, h: u32) -> Vec<u8> {
    let img = ::image::DynamicImage::ImageRgba8(::image::RgbaImage::from_pixel(
        w,
        h,
        ::image::Rgba([10, 200, 30, 255]),
    ));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
    out.into_inner()
}

pub(super) fn make_jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = ::image::DynamicImage::ImageRgb8(::image::RgbImage::from_pixel(
        w,
        h,
        ::image::Rgb([200, 30, 10]),
    ));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ::image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

pub(super) fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    for (name, bytes) in entries {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut writer, bytes).unwrap();
    }
    writer.finish().unwrap();
}

pub(super) fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kmrs-analyzer-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn write_epub(
    dir: &Path,
    name: &str,
    opf: &str,
    entries: &[(&str, &[u8])],
) -> std::path::PathBuf {
    let path = dir.join(name);
    let mimetype: &[u8] = b"application/epub+zip";
    let container: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
<rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let mut refs: Vec<(&str, &[u8])> = vec![
        ("mimetype", mimetype),
        ("META-INF/container.xml", container),
        ("content.opf", opf.as_bytes()),
    ];
    refs.extend_from_slice(entries);
    write_zip(&path, &refs);
    path
}
