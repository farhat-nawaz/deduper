pub mod fingerprint;

use std::fs;
use std::io;
use std::path::Path;

use blake3::{Hash, Hasher};

use crate::error::{DedupError, DedupResult};

/// Computes the full BLAKE3 content hash of a file.
pub fn hash_file(path: &Path) -> DedupResult<Hash> {
    let mut hasher = Hasher::new();
    let mut file = fs::File::open(path).map_err(|source| DedupError::Open {
        path: path.to_path_buf(),
        source,
    })?;
    io::copy(&mut file, &mut hasher).map_err(|source| DedupError::Read {
        path: path.to_path_buf(),
        source,
    })?;

    Ok(hasher.finalize())
}
