pub mod ops;
pub mod walk;

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::error::{DedupError, DedupResult};

/// Metadata and filesystem identity captured for a discovered file.
#[derive(Debug, Clone, Ord, PartialEq, PartialOrd, Eq)]
pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub identity: FileIdentity,
}

impl TryFrom<PathBuf> for FileInfo {
    type Error = DedupError;

    fn try_from(value: PathBuf) -> DedupResult<Self> {
        let error = |source| DedupError::Metadata {
            path: value.clone(),
            source,
        };
        let metadata = std::fs::metadata(&value).map_err(error)?;
        let modified = metadata.modified().map_err(error)?;

        Ok(FileInfo {
            path: value,
            size: metadata.len(),
            modified,
            identity: FileIdentity {
                dev: metadata.dev(),
                ino: metadata.ino(),
            },
        })
    }
}

/// Platform-specific stable identity of an underlying file (device + inode on Unix).
#[derive(Debug, Clone, Copy, Ord, Eq, PartialEq, PartialOrd, Hash)]
pub struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
}
