use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{DedupError, DedupResult};

/// Configuration for running a deduplication scan and planning removals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    pub root_dir: PathBuf,
    pub filter: FileFilter,
    pub keep: KeepPolicy,
    pub action: Action,
    pub threads: Option<usize>,
    pub strict: bool,
    pub verify_bytes: bool,
    pub prune_empty_dirs: bool,
}

impl ScanConfig {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
            filter: FileFilter::default(),
            keep: KeepPolicy::default(),
            action: Action::default(),
            threads: None,
            strict: false,
            verify_bytes: false,
            prune_empty_dirs: false,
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

    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    pub fn with_verify_bytes(mut self, verify_bytes: bool) -> Self {
        self.verify_bytes = verify_bytes;
        self
    }

    pub fn with_prune_empty_dirs(mut self, prune_empty_dirs: bool) -> Self {
        self.prune_empty_dirs = prune_empty_dirs;
        self
    }

    /// Validates configuration invariants before running a scan.
    pub fn validate(&self) -> DedupResult<()> {
        if let (Some(min), Some(max)) = (self.filter.min_file_size, self.filter.max_file_size)
            && min > max
        {
            return Err(DedupError::InvalidArgument {
                message: format!(
                    "min-file-size ({} B) cannot be greater than max-file-size ({} B)",
                    min.bytes(),
                    max.bytes()
                ),
            });
        }
        Ok(())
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeepPolicy {
    #[default]
    Newest,
    Oldest,
}

/// Action to take on duplicates once a plan has been generated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[default]
    DryRun,
    Delete,
    Trash,
    MoveTo {
        dest_dir: PathBuf,
    },
    Hardlink,
    Symlink {
        relative: bool,
    },
    Reflink,
}

impl Action {
    /// Returns `true` if executing this action mutates files on disk.
    pub fn is_mutating(&self) -> bool {
        !matches!(self, Action::DryRun)
    }
}

/// A parsed file size threshold in bytes.
///
/// Supports both decimal SI units (`KB`, `MB`, `GB`, `TB` — powers of 1000)
/// and binary IEC units (`K`/`KiB`, `M`/`MiB`, `G`/`GiB`, `T`/`TiB` — powers
/// of 1024), optional decimal fractions (e.g. `1.5MB`), and optional
/// whitespace between the number and unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
            message: format!("Invalid file size: {s}"),
        };

        let position = s
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(error)?;

        let (number_str, unit_str) = s.split_at(position);
        let unit = unit_str.trim().to_ascii_lowercase();
        if number_str.is_empty() || unit.is_empty() {
            return Err(error());
        }

        let multiplier: u64 = match unit.as_str() {
            "b" => 1,
            // SI (decimal, powers of 1000)
            "kb" => 1_000,
            "mb" => 1_000_000,
            "gb" => 1_000_000_000,
            "tb" => 1_000_000_000_000,
            // IEC (binary, powers of 1024)
            "k" | "kib" => 1024,
            "m" | "mib" => 1024_u64.pow(2),
            "g" | "gib" => 1024_u64.pow(3),
            "t" | "tib" => 1024_u64.pow(4),
            _ => return Err(error()),
        };

        let bytes = if number_str.contains('.') {
            if number_str.starts_with('.') || number_str.ends_with('.') {
                return Err(error());
            }
            let number: f64 = number_str.parse().map_err(|_| error())?;
            if !number.is_finite() || number < 0.0 {
                return Err(error());
            }
            let scaled = (number * multiplier as f64).round();
            if !scaled.is_finite() || scaled < 0.0 || scaled > u64::MAX as f64 {
                return Err(error());
            }
            scaled as u64
        } else {
            let number: u64 = number_str.parse().map_err(|_| error())?;
            number.checked_mul(multiplier).ok_or_else(error)?
        };

        Ok(FileSize(bytes))
    }
}
