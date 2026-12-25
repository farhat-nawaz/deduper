use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DedupError {
    #[error("failed to open file `{path}`")]
    Open {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to read file `{path}`")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to read metadata for `{path}`")]
    Metadata {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to read directory `{path}`")]
    WalkDir {
        path: PathBuf,
        #[source]
        source: walkdir::Error,
    },

    #[error("failed to traverse `{path}`")]
    Ignore {
        path: PathBuf,
        #[source]
        source: ignore::Error,
    },

    #[error("{message}")]
    InvalidArgument { message: String },

    #[error("file identity changed since discovery: `{path}`")]
    IdentityChanged { path: PathBuf },

    #[error("failed to delete file `{path}`")]
    Delete {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to {action} `{path}`: {message}")]
    Action {
        action: &'static str,
        path: PathBuf,
        message: String,
    },

    #[error("failed to process plan file `{path}`: {message}")]
    PlanIo { path: PathBuf, message: String },

    #[error("failed to process hash cache `{path}`: {message}")]
    CacheIo { path: PathBuf, message: String },
}

/// A non-fatal I/O error encountered during scanning when running in
/// warn-and-continue mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanWarning {
    pub path: PathBuf,
    pub message: String,
}

impl ScanWarning {
    pub fn from_error(err: &DedupError) -> Self {
        let (path, detail) = match err {
            DedupError::Open { path, source }
            | DedupError::Read { path, source }
            | DedupError::Metadata { path, source }
            | DedupError::Delete { path, source } => (path.clone(), format!("{err}: {source}")),
            DedupError::WalkDir { path, source } => (path.clone(), format!("{err}: {source}")),
            DedupError::Ignore { path, source } => (path.clone(), format!("{err}: {source}")),
            DedupError::IdentityChanged { path }
            | DedupError::Action { path, .. }
            | DedupError::PlanIo { path, .. }
            | DedupError::CacheIo { path, .. } => (path.clone(), err.to_string()),
            DedupError::InvalidArgument { message } => (PathBuf::new(), message.clone()),
        };

        Self {
            path,
            message: detail,
        }
    }
}

impl fmt::Display for ScanWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub type DedupResult<T> = Result<T, DedupError>;
