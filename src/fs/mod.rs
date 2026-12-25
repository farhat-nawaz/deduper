pub mod ops;
pub mod walk;

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::error::{DedupError, DedupResult};

/// Metadata and filesystem identity captured for a discovered file.
#[derive(Debug, Clone, Ord, PartialEq, PartialOrd, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub identity: FileIdentity,
}

impl FileInfo {
    /// Constructs a [`FileInfo`] from already-fetched filesystem metadata,
    /// avoiding a redundant `stat` syscall.
    pub fn from_metadata(path: PathBuf, metadata: &std::fs::Metadata) -> DedupResult<Self> {
        let modified = metadata.modified().map_err(|source| DedupError::Metadata {
            path: path.clone(),
            source,
        })?;

        Ok(FileInfo {
            path,
            size: metadata.len(),
            modified,
            identity: FileIdentity {
                dev: metadata.dev(),
                ino: metadata.ino(),
            },
        })
    }
}

impl TryFrom<PathBuf> for FileInfo {
    type Error = DedupError;

    fn try_from(value: PathBuf) -> DedupResult<Self> {
        let metadata = std::fs::metadata(&value).map_err(|source| DedupError::Metadata {
            path: value.clone(),
            source,
        })?;
        Self::from_metadata(value, &metadata)
    }
}

/// Platform-specific stable identity of an underlying file (device + inode on Unix).
#[derive(Debug, Clone, Copy, Ord, Eq, PartialEq, PartialOrd, Hash, Serialize, Deserialize)]
pub struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
}
