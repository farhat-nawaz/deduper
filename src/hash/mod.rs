pub mod fingerprint;

use std::fs;
use std::io::Read;
use std::path::Path;

use blake3::{Hash, Hasher};

use crate::error::{DedupError, DedupResult};

/// Scratch buffer size (128 KiB) used for streaming full-file BLAKE3 hashing.
pub(crate) const HASH_BUF_SIZE: usize = 128 * 1024;

/// Computes the full BLAKE3 content hash of a file.
pub fn hash_file(path: &Path) -> DedupResult<Hash> {
    let mut buffer = vec![0u8; HASH_BUF_SIZE];
    hash_file_with_buf(path, &mut buffer)
}

/// Computes the full BLAKE3 content hash of a file using a caller-supplied
/// scratch buffer to avoid per-file heap allocations.
pub(crate) fn hash_file_with_buf(path: &Path, buffer: &mut [u8]) -> DedupResult<Hash> {
    debug_assert!(!buffer.is_empty());

    let mut hasher = Hasher::new();
    let mut file = fs::File::open(path).map_err(|source| DedupError::Open {
        path: path.to_path_buf(),
        source,
    })?;

    loop {
        let bytes_read = file.read(buffer).map_err(|source| DedupError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }

    Ok(hasher.finalize())
}

/// Performs a full byte-for-byte comparison of two files.
pub fn files_are_byte_identical(a: &Path, b: &Path) -> DedupResult<bool> {
    const COMPARE_BUF_SIZE: usize = 64 * 1024;

    let mut file_a = fs::File::open(a).map_err(|source| DedupError::Open {
        path: a.to_path_buf(),
        source,
    })?;
    let mut file_b = fs::File::open(b).map_err(|source| DedupError::Open {
        path: b.to_path_buf(),
        source,
    })?;

    let mut buf_a = vec![0u8; COMPARE_BUF_SIZE];
    let mut buf_b = vec![0u8; COMPARE_BUF_SIZE];

    loop {
        let n_a = read_full_or_eof(&mut file_a, &mut buf_a).map_err(|source| DedupError::Read {
            path: a.to_path_buf(),
            source,
        })?;
        let n_b = read_full_or_eof(&mut file_b, &mut buf_b).map_err(|source| DedupError::Read {
            path: b.to_path_buf(),
            source,
        })?;

        if n_a != n_b || buf_a[..n_a] != buf_b[..n_b] {
            return Ok(false);
        }
        if n_a == 0 {
            return Ok(true);
        }
    }
}

fn read_full_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}
