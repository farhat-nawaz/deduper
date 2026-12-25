use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{DedupError, DedupResult};
use crate::pattern::PathPattern;

/// Configuration for running a deduplication scan and planning removals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    /// One or more root directories (or files) to scan for duplicates.
    pub roots: Vec<PathBuf>,
    /// Protected reference directories: files inside are never deleted
    /// or modified, and are always preferred as keepers over non-reference copies.
    pub reference_dirs: Vec<PathBuf>,
    pub filter: FileFilter,
    pub keep: KeepStrategy,
    pub action: Action,
    pub threads: Option<usize>,
    pub strict: bool,
    pub verify_bytes: bool,
    pub prune_empty_dirs: bool,
    /// Only consider files with matching filenames as potential duplicates.
    pub same_name: bool,
    /// Restrict duplicate groups by directory relationship.
    pub dir_scope: DirMatchScope,
    /// Collect and return hard-linked inode alias groups in [`crate::ScanReport`].
    pub report_hardlinks: bool,
}

impl ScanConfig {
    /// Creates a [`ScanConfig`] scanning a single root path.
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self::from_roots([root_dir.into()])
    }

    /// Creates a [`ScanConfig`] scanning multiple root paths in order.
    pub fn from_roots(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            roots: roots.into_iter().collect(),
            reference_dirs: Vec::new(),
            filter: FileFilter::default(),
            keep: KeepStrategy::default(),
            action: Action::default(),
            threads: None,
            strict: false,
            verify_bytes: false,
            prune_empty_dirs: false,
            same_name: false,
            dir_scope: DirMatchScope::default(),
            report_hardlinks: false,
        }
    }

    pub fn with_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.roots = roots;
        self
    }

    pub fn with_reference_dirs(mut self, reference_dirs: Vec<PathBuf>) -> Self {
        self.reference_dirs = reference_dirs;
        self
    }

    pub fn with_filter(mut self, filter: FileFilter) -> Self {
        self.filter = filter;
        self
    }

    pub fn with_keep_policy(mut self, keep: KeepPolicy) -> Self {
        self.keep = KeepStrategy::from(keep);
        self
    }

    pub fn with_keep_strategy(mut self, strategy: KeepStrategy) -> Self {
        self.keep = strategy;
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

    pub fn with_same_name(mut self, same_name: bool) -> Self {
        self.same_name = same_name;
        self
    }

    pub fn with_dir_scope(mut self, dir_scope: DirMatchScope) -> Self {
        self.dir_scope = dir_scope;
        self
    }

    pub fn with_report_hardlinks(mut self, report_hardlinks: bool) -> Self {
        self.report_hardlinks = report_hardlinks;
        self
    }

    /// Returns the first configured root directory, or an empty path if none.
    pub fn primary_root(&self) -> &Path {
        self.roots
            .first()
            .map(PathBuf::as_path)
            .unwrap_or_else(|| Path::new(""))
    }

    /// Validates configuration invariants before running a scan.
    pub fn validate(&self) -> DedupResult<()> {
        if self.roots.is_empty() {
            return Err(DedupError::InvalidArgument {
                message: "at least one root path must be provided".to_string(),
            });
        }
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
        if let (Some(min_d), Some(max_d)) = (self.filter.min_depth, self.filter.max_depth)
            && min_d > max_d
        {
            return Err(DedupError::InvalidArgument {
                message: format!("min-depth ({min_d}) cannot be greater than max-depth ({max_d})"),
            });
        }
        if let (Some(after), Some(before)) =
            (self.filter.modified_after, self.filter.modified_before)
            && after > before
        {
            return Err(DedupError::InvalidArgument {
                message: "modified-after cannot be later than modified-before".to_string(),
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

/// Directory-relationship constraint applied to duplicate groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirMatchScope {
    /// Match duplicates regardless of parent directories.
    #[default]
    Any,
    /// Only report duplicates sharing the exact same parent directory.
    SameDirOnly,
    /// Only report duplicates spanning at least two distinct parent directories.
    CrossDirOnly,
}

/// Criteria used to include or exclude files and directories during traversal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileFilter {
    /// Allowlist of extensions (empty means all extensions allowed).
    pub include_extensions: Vec<String>,
    /// Denylist of extensions.
    pub exclude_extensions: Vec<String>,
    /// Directory names to skip completely during traversal.
    pub exclude_dirs: Vec<String>,
    /// Allowlist of glob/regex path patterns (empty means all paths allowed).
    pub include_patterns: Vec<PathPattern>,
    /// Denylist of glob/regex path patterns.
    pub exclude_patterns: Vec<PathPattern>,
    pub include_hidden_files: bool,
    pub include_empty_files: bool,
    /// Honor `.gitignore` / `.ignore` rules while traversing.
    pub respect_gitignore: bool,
    pub max_depth: Option<usize>,
    pub min_depth: Option<usize>,
    /// Stay on the same filesystem / mount point (`-x`).
    pub one_file_system: bool,
    /// Follow symbolic links with cycle detection (`-L`).
    pub follow_symlinks: bool,
    pub max_file_size: Option<FileSize>,
    pub min_file_size: Option<FileSize>,
    /// Only include files modified at or after this timestamp.
    pub modified_after: Option<SystemTime>,
    /// Only include files modified at or before this timestamp.
    pub modified_before: Option<SystemTime>,
}

/// Single criterion for choosing which file to keep in a duplicate group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeepPolicy {
    #[default]
    Newest,
    Oldest,
    NewestCreated,
    OldestCreated,
    ShortestPath,
    LongestPath,
    Shallowest,
    Deepest,
    ShortestName,
    LongestName,
    Alphabetical,
    ReverseAlphabetical,
    FirstRoot,
    LastRoot,
}

impl FromStr for KeepPolicy {
    type Err = DedupError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "newest" => Ok(Self::Newest),
            "oldest" => Ok(Self::Oldest),
            "newest-created" => Ok(Self::NewestCreated),
            "oldest-created" => Ok(Self::OldestCreated),
            "shortest-path" => Ok(Self::ShortestPath),
            "longest-path" => Ok(Self::LongestPath),
            "shallowest" => Ok(Self::Shallowest),
            "deepest" => Ok(Self::Deepest),
            "shortest-name" => Ok(Self::ShortestName),
            "longest-name" => Ok(Self::LongestName),
            "alphabetical" => Ok(Self::Alphabetical),
            "reverse-alphabetical" => Ok(Self::ReverseAlphabetical),
            "first-root" => Ok(Self::FirstRoot),
            "last-root" => Ok(Self::LastRoot),
            other => Err(DedupError::InvalidArgument {
                message: format!("unknown keep policy `{other}`"),
            }),
        }
    }
}

/// Composable keeper selection rules: ordered tie-breaker policies plus
/// optional keep/delete path pattern preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepStrategy {
    /// Ordered list of keep policies (earlier takes precedence, later breaks ties).
    pub policies: Vec<KeepPolicy>,
    /// Paths matching any of these patterns are preferred as keepers.
    pub prefer_keep_patterns: Vec<PathPattern>,
    /// Paths matching any of these patterns are preferred for deletion.
    pub prefer_delete_patterns: Vec<PathPattern>,
}

impl Default for KeepStrategy {
    fn default() -> Self {
        Self::from(KeepPolicy::default())
    }
}

impl From<KeepPolicy> for KeepStrategy {
    fn from(policy: KeepPolicy) -> Self {
        Self {
            policies: vec![policy],
            prefer_keep_patterns: Vec::new(),
            prefer_delete_patterns: Vec::new(),
        }
    }
}

impl KeepStrategy {
    pub fn from_policies(policies: Vec<KeepPolicy>) -> Self {
        let policies = if policies.is_empty() {
            vec![KeepPolicy::default()]
        } else {
            policies
        };
        Self {
            policies,
            prefer_keep_patterns: Vec::new(),
            prefer_delete_patterns: Vec::new(),
        }
    }

    pub fn with_prefer_keep_patterns(mut self, patterns: Vec<PathPattern>) -> Self {
        self.prefer_keep_patterns = patterns;
        self
    }

    pub fn with_prefer_delete_patterns(mut self, patterns: Vec<PathPattern>) -> Self {
        self.prefer_delete_patterns = patterns;
        self
    }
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

/// A parsed time point for `--modified-after` / `--modified-before`.
///
/// Accepts either:
/// - Relative ages subtracted from now: `<N>s`, `<N>m`, `<N>h`, `<N>d`, `<N>w`, `<N>y` (e.g. `30d`, `12h`).
/// - UTC ISO-8601 dates/timestamps: `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SS[Z]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeSpec(SystemTime);

impl TimeSpec {
    pub fn into_system_time(self) -> SystemTime {
        self.0
    }
}

impl FromStr for TimeSpec {
    type Err = DedupError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_time_spec(s).map(TimeSpec)
    }
}

/// Parses a relative age (`30d`, `24h`, `2w`) or UTC ISO-8601 date (`2025-01-01`,
/// `2025-01-01T12:30:00Z`) into a [`SystemTime`].
pub fn parse_time_spec(s: &str) -> DedupResult<SystemTime> {
    let s = s.trim();
    let error = || DedupError::InvalidArgument {
        message: format!(
            "Invalid time specification `{s}` (expected e.g. `30d`, `12h`, `2025-01-01`, or `2025-01-01T12:00:00Z`)"
        ),
    };

    if s.is_empty() {
        return Err(error());
    }

    // Try ISO-8601 date / timestamp if it contains `-`.
    if s.contains('-') {
        let secs = parse_iso8601_utc(s).ok_or_else(error)?;
        return if secs >= 0 {
            UNIX_EPOCH
                .checked_add(Duration::from_secs(secs as u64))
                .ok_or_else(error)
        } else {
            UNIX_EPOCH
                .checked_sub(Duration::from_secs(secs.unsigned_abs()))
                .ok_or_else(error)
        };
    }

    // Otherwise parse relative duration `<N><unit>` ago from now.
    let pos = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(error)?;
    let (num_str, unit) = s.split_at(pos);
    let amount: u64 = num_str.parse().map_err(|_| error())?;
    let unit_secs: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 3_600,
        "d" | "day" | "days" => 86_400,
        "w" | "wk" | "wks" => 7 * 86_400,
        "y" | "yr" | "yrs" => 365 * 86_400,
        _ => return Err(error()),
    };

    let delta = Duration::from_secs(amount.checked_mul(unit_secs).ok_or_else(error)?);
    SystemTime::now().checked_sub(delta).ok_or_else(error)
}

fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let s = s
        .strip_suffix('Z')
        .or_else(|| s.strip_suffix('z'))
        .unwrap_or(s);
    let (date_part, time_part) = match s.split_once('T').or_else(|| s.split_once(' ')) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };

    let mut date_iter = date_part.split('-');
    let year: i64 = date_iter.next()?.parse().ok()?;
    let month: u32 = date_iter.next()?.parse().ok()?;
    let day: u32 = date_iter.next()?.parse().ok()?;
    if date_iter.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day > max_day {
        return None;
    }

    let (hour, min, sec) = if let Some(t) = time_part {
        let mut time_iter = t.split(':');
        let h: u32 = time_iter.next()?.parse().ok()?;
        let m: u32 = time_iter.next()?.parse().ok()?;
        let sc: u32 = time_iter.next().unwrap_or("0").parse().ok()?;
        if time_iter.next().is_some() || h > 23 || m > 59 || sc > 59 {
            return None;
        }
        (h, m, sc)
    } else {
        (0, 0, 0)
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(min) * 60 + i64::from(sec))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Converts a proleptic Gregorian calendar date into days since 1970-01-01
/// (Howard Hinnant's civil-to-days algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}
