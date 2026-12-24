use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::str::FromStr;

use crate::error::DedupError;

/// Configuration for running a deduplication scan and planning removals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    pub root_dir: PathBuf,
    pub filter: FileFilter,
    pub keep: KeepPolicy,
    pub action: Action,
    pub threads: Option<usize>,
}

impl ScanConfig {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
            filter: FileFilter::default(),
            keep: KeepPolicy::default(),
            action: Action::default(),
            threads: None,
        }
    }

    pub fn with_filter(mut self, filter: FileFilter) -> Self {
        self.filter = filter;
        self
    }

    pub fn with_keep_policy(mut self, keep: KeepPolicy) -> Self {
        self.keep = keep;
        self
    }

    pub fn with_action(mut self, action: Action) -> Self {
        self.action = action;
        self
    }

    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = Some(threads.max(1));
        self
    }

    /// Returns the number of worker threads to use for hashing stages.
    pub fn effective_threads(&self) -> usize {
        self.threads
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(NonZeroUsize::get)
                    .unwrap_or(1)
            })
            .max(1)
    }
}

/// Criteria used to include or exclude files and directories during traversal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileFilter {
    pub exclude_extensions: Vec<String>,
    pub exclude_dirs: Vec<String>,
    pub include_hidden_files: bool,
    pub include_empty_files: bool,
    pub max_file_size: Option<FileSize>,
    pub min_file_size: Option<FileSize>,
}

/// Policy determining which file is retained in each duplicate group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeepPolicy {
    #[default]
    Newest,
    Oldest,
}

/// Action to take on duplicates once a plan has been generated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    DryRun,
    Delete,
}

/// A parsed file size threshold in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileSize(u64);

impl FileSize {
    pub const fn from_bytes(bytes: u64) -> Self {
        Self(bytes)
    }

    pub const fn bytes(&self) -> u64 {
        self.0
    }
}

impl FromStr for FileSize {
    type Err = DedupError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let error = || DedupError::InvalidArgument {
            message: format!("Invalid file size: {}", s),
        };
        let position = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(error)?;

        let (number, unit) = s.split_at(position);
        let number: u64 = number.parse().map_err(|_| error())?;

        let multiplier = match unit.to_ascii_lowercase().as_str() {
            "b" => 1,
            "kb" | "kib" => 1024,
            "mb" | "mib" => 1_048_576,
            "gb" | "gib" => 1_073_741_824,
            _ => return Err(error()),
        };

        Ok(FileSize(number.checked_mul(multiplier).ok_or_else(error)?))
    }
}
