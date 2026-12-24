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
