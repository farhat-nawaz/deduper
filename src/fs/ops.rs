use std::fs;

use crate::error::{DedupError, DedupResult};
use crate::fs::FileInfo;

/// Checks whether a file on disk still matches the identity, size, and
/// modification timestamp recorded when it was discovered.
pub fn file_identity_is_preserved(file: &FileInfo) -> bool {
    let Ok(current) = FileInfo::try_from(file.path.clone()) else {
        return false;
    };

    file.identity == current.identity
        && file.size == current.size
        && file.modified == current.modified
}

/// Verifies that `file` has not changed since discovery, then removes it.
pub fn remove_verified_file(file: &FileInfo) -> DedupResult<()> {
    if !file_identity_is_preserved(file) {
        return Err(DedupError::IdentityChanged {
            path: file.path.clone(),
        });
    }

    fs::remove_file(&file.path).map_err(|source| DedupError::Delete {
        path: file.path.clone(),
        source,
    })
}
