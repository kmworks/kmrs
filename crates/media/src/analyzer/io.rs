//! Book file access shared by the container readers.

use crate::error::{MediaError, Result};
use std::io::Read;
use std::path::Path;

pub(super) fn open_book_file(book_path: &Path) -> Result<std::fs::File> {
    std::fs::File::open(book_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => MediaError::NoSuchFile(book_path.display().to_string()),
        _ => MediaError::Other(e.into()),
    })
}

pub(super) fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader
            .read(&mut buf[filled..])
            .map_err(|e| MediaError::Other(e.into()))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}
