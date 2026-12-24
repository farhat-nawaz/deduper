use std::fs;
use std::os::unix::fs::MetadataExt;

use crate::error::{DedupError, DedupResult};
use crate::fs::FileInfo;

/// Checks whether the directory entry on disk (without following symlinks)
/// is still a regular file with the same identity, size, and modification
/// timestamp recorded when it was discovered.
pub fn file_identity_is_preserved(file: &FileInfo) -> bool {
    let Ok(metadata) = fs::symlink_metadata(&file.path) else {
        return false;
    };

    if !metadata.file_type().is_file() {
        return false;
    }

    let Ok(modified) = metadata.modified() else {
        return false;
    };

    file.identity.dev == metadata.dev()
        && file.identity.ino == metadata.ino()
        && file.size == metadata.len()
        && file.modified == modified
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
