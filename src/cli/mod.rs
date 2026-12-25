pub mod config_file;
pub mod output;
pub mod progress;
pub mod prompt;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use clap_complete::Shell;
use deduper::{
    Action, DedupError, DirMatchScope, FileFilter, FileSize, HashAlgorithm, KeepPolicy,
    KeepStrategy, PathPattern, ScanConfig, SortBy, TimeSpec, default_cache_path,
};

use crate::cli::output::{
    ColorChoice, OutputFormat, OutputOptions, SizeUnitMode, resolve_stdout_color,
};

#[derive(Parser, Debug)]
#[command(name = "deduper", version, about = "Find and remove duplicate files")]
pub struct Options {
    /// One or more root directories (or files) to scan
    #[arg(
        value_name = "PATH",
        required_unless_present_any = ["apply_plan", "generate_completions", "generate_man"]
    )]
    pub roots: Vec<PathBuf>,

    /// Protected reference directories: files inside are never deleted and are always preferred as keepers
    #[arg(long = "reference", alias = "keep-in", value_name = "DIR")]
    pub reference_dirs: Vec<PathBuf>,

    /// Permanently delete duplicate files
    #[arg(long, group = "action")]
    pub delete: bool,

    /// Move duplicate files to the OS Trash / Recycle Bin
    #[arg(long, group = "action")]
    pub trash: bool,

    /// Quarantine duplicate files into a directory (preserving relative paths)
    #[arg(long, value_name = "DIR", group = "action")]
    pub move_to: Option<PathBuf>,

    /// Replace duplicate files with hard links to the keeper (same filesystem)
    #[arg(long, group = "action")]
    pub hardlink: bool,

    /// Replace duplicate files with symbolic links to the keeper
    #[arg(long, group = "action")]
    pub symlink: bool,

    /// Use relative target paths when creating symlinks (requires --symlink)
    #[arg(long, requires = "symlink")]
    pub relative_symlinks: bool,

    /// Deduplicate using copy-on-write reflinks (APFS / Btrfs / XFS)
    #[arg(long, group = "action")]
    pub reflink: bool,

    /// Skip confirmation prompt on mutating actions
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Interactively choose which file(s) to keep in each duplicate group
    #[arg(short = 'i', long, conflicts_with = "apply_plan")]
    pub interactive: bool,

    /// Export the generated plan to a JSON file instead of executing it
    #[arg(long, value_name = "FILE", conflicts_with = "apply_plan")]
    pub export_plan: Option<PathBuf>,

    /// Load and execute a previously exported JSON plan file
    #[arg(long, value_name = "FILE", conflicts_with = "roots")]
    pub apply_plan: Option<PathBuf>,

    /// Write a reviewable POSIX shell script instead of executing directly
    #[arg(long, value_name = "FILE")]
    pub output_script: Option<PathBuf>,

    /// Remove directories left empty after removing or moving duplicates
    #[arg(long)]
    pub prune_empty_dirs: bool,

    /// Perform full byte-for-byte comparison after hash matches (paranoid mode)
    #[arg(long)]
    pub verify_bytes: bool,

    /// Output format
    #[arg(long, value_enum, conflicts_with = "null_output")]
    pub format: Option<OutputFormatArg>,

    /// Shorthand for `--format null` (NUL-delimited duplicate paths for `xargs -0`)
    #[arg(short = '0', long = "null", conflicts_with = "format")]
    pub null_output: bool,

    /// Sort order for duplicate groups (default: reclaimable)
    #[arg(long, value_enum)]
    pub sort: Option<SortByArg>,

    /// Reverse the sort order of duplicate groups
    #[arg(long)]
    pub reverse: bool,

    /// Show only the top N duplicate groups after sorting
    #[arg(long, value_name = "N")]
    pub top: Option<usize>,

    /// Print only aggregate summary without per-group listings
    #[arg(long)]
    pub summary_only: bool,

    /// Suppress non-essential output, progress, and warnings
    #[arg(short = 'q', long, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Print per-stage timing and candidate statistics to stderr
    #[arg(short = 'v', long, conflicts_with = "quiet")]
    pub verbose: bool,

    /// Disable live progress output on stderr
    #[arg(long)]
    pub no_progress: bool,

    /// When to emit ANSI color codes (respects NO_COLOR in `auto` mode; default: auto)
    #[arg(long, value_enum)]
    pub color: Option<ColorChoiceArg>,

    /// Display sizes using decimal SI units (KB/MB/GB, powers of 1000)
    #[arg(long, conflicts_with = "bytes")]
    pub si: bool,

    /// Display exact raw byte counts instead of scaled units
    #[arg(long, conflicts_with = "si")]
    pub bytes: bool,

    /// Exit with status code 2 when duplicates are found (useful in CI)
    #[arg(long, alias = "exit-code")]
    pub check: bool,

    /// Whether to include hidden files
    #[arg(long)]
    pub include_hidden_files: bool,

    /// Include 0-byte (empty) files in duplicate detection
    #[arg(long)]
    pub include_empty: bool,

    /// Honor .gitignore and .ignore files while scanning
    #[arg(long, overrides_with = "no_ignore")]
    pub respect_gitignore: bool,

    /// Do not honor .gitignore / .ignore files (default)
    #[arg(long, overrides_with = "respect_gitignore")]
    pub no_ignore: bool,

    /// Maximum directory traversal depth
    #[arg(long, value_name = "N")]
    pub max_depth: Option<usize>,

    /// Minimum directory traversal depth
    #[arg(long, value_name = "N")]
    pub min_depth: Option<usize>,

    /// Stay on the same filesystem / mount point
    #[arg(short = 'x', long)]
    pub one_file_system: bool,

    /// Follow symbolic links during traversal (with cycle detection)
    #[arg(short = 'L', long)]
    pub follow_symlinks: bool,

    /// Report hard-linked inode aliases separately in the output
    #[arg(long)]
    pub report_hardlinks: bool,

    /// Only include files modified at or after this time/age (e.g. `30d`, `2025-01-01`)
    #[arg(long, value_name = "TIME")]
    pub modified_after: Option<TimeSpec>,

    /// Only include files modified at or before this time/age (e.g. `7d`, `2025-06-01`)
    #[arg(long, value_name = "TIME")]
    pub modified_before: Option<TimeSpec>,

    /// Only consider files sharing the exact same filename as potential duplicates
    #[arg(long)]
    pub same_name: bool,

    /// Only report duplicates residing in the exact same parent directory
    #[arg(long, conflicts_with = "cross_dir_only")]
    pub same_dir_only: bool,

    /// Only report duplicates spanning at least two distinct parent directories
    #[arg(long, conflicts_with = "same_dir_only")]
    pub cross_dir_only: bool,

    /// Ordered comma-separated keep policies (earlier takes precedence, later breaks ties; default: newest)
    #[arg(long, value_enum, value_delimiter = ',')]
    pub keep: Option<Vec<KeepPolicyArg>>,

    /// Prefer keeping files matching this glob (or `regex:<EXPR>`) pattern (repeatable)
    #[arg(long = "prefer-keep-pattern", value_name = "PATTERN")]
    pub prefer_keep_patterns: Vec<String>,

    /// Prefer deleting files matching this glob (or `regex:<EXPR>`) pattern (repeatable)
    #[arg(long = "prefer-delete-pattern", value_name = "PATTERN")]
    pub prefer_delete_patterns: Vec<String>,

    /// Comma-separated allowlist of extensions to include (leading `.` optional)
    #[arg(long, value_delimiter = ',')]
    pub include_ext: Option<Vec<String>>,

    /// Comma separated list of extensions to be ignored
    #[arg(long, value_delimiter = ',')]
    pub exclude_ext: Option<Vec<String>>,

    /// Comma separated list of directories to be ignored
    #[arg(long, value_delimiter = ',')]
    pub exclude_dir: Option<Vec<String>>,

    /// Only include paths matching this glob pattern (repeatable)
    #[arg(long = "include", value_name = "GLOB")]
    pub include_globs: Vec<String>,

    /// Exclude paths matching this glob pattern (repeatable)
    #[arg(long = "exclude", value_name = "GLOB")]
    pub exclude_globs: Vec<String>,

    /// Only include paths matching this regular expression (repeatable)
    #[arg(long = "regex", value_name = "PATTERN")]
    pub include_regexes: Vec<String>,

    /// Exclude paths matching this regular expression (repeatable)
    #[arg(long = "exclude-regex", value_name = "PATTERN")]
    pub exclude_regexes: Vec<String>,

    /// Files with size greater than this will be ignored
    #[arg(long)]
    pub max_file_size: Option<FileSize>,

    /// Files with size less than this will be ignored
    #[arg(long)]
    pub min_file_size: Option<FileSize>,

    /// Number of worker threads for hashing (defaults to available CPU cores)
    #[arg(short = 'j', long)]
    pub threads: Option<NonZeroUsize>,

    /// Content hash algorithm to use (default: blake3)
    #[arg(long = "hash", value_enum, value_name = "ALGO")]
    pub hash: Option<HashAlgorithmArg>,

    /// Enable persistent on-disk hash cache (optionally at `--cache=PATH`)
    #[arg(
        long = "cache",
        value_name = "PATH",
        num_args = 0..=1,
        require_equals = true,
        conflicts_with = "no_cache"
    )]
    pub cache: Option<Option<PathBuf>>,

    /// Disable persistent hash cache (overrides any cache setting in config files)
    #[arg(long, conflicts_with = "cache")]
    pub no_cache: bool,

    /// Load configuration from a specific TOML file instead of default locations
    #[arg(long, value_name = "FILE", conflicts_with = "no_config")]
    pub config: Option<PathBuf>,

    /// Ignore `~/.config/deduper/config.toml` and `.deduper.toml`
    #[arg(long, conflicts_with = "config")]
    pub no_config: bool,

    /// Generate shell completions for the given shell and print to stdout
    #[arg(
        long,
        value_enum,
        value_name = "SHELL",
        conflicts_with_all = ["roots", "apply_plan", "generate_man"]
    )]
    pub generate_completions: Option<Shell>,

    /// Generate a roff man page for `deduper` and print to stdout
    #[arg(
        long,
        conflicts_with_all = ["roots", "apply_plan", "generate_completions"]
    )]
    pub generate_man: bool,

    /// Abort immediately on the first non-fatal I/O or permission error
    #[arg(long, alias = "fail-fast")]
    pub strict: bool,
}

impl Options {
    pub fn sort_by(&self) -> SortBy {
        self.sort.map(Into::into).unwrap_or_default()
    }

    pub fn resolved_cache_path(&self) -> Result<Option<PathBuf>, DedupError> {
        if self.no_cache {
            return Ok(None);
        }
        match &self.cache {
            None => Ok(None),
            Some(None) => default_cache_path()
                .ok_or_else(|| DedupError::InvalidArgument {
                    message: "could not determine default cache path (HOME/XDG_CACHE_HOME not set); pass --cache=PATH".to_string(),
                })
                .map(Some),
            Some(Some(path)) => Ok(Some(path.clone())),
        }
    }
    pub fn action(&self) -> Action {
        if self.delete {
            Action::Delete
        } else if self.trash {
            Action::Trash
        } else if let Some(dest_dir) = &self.move_to {
            Action::MoveTo {
                dest_dir: dest_dir.clone(),
            }
        } else if self.hardlink {
            Action::Hardlink
        } else if self.symlink {
            Action::Symlink {
                relative: self.relative_symlinks,
            }
        } else if self.reflink {
            Action::Reflink
        } else {
            Action::DryRun
        }
    }

    pub fn output_options(&self) -> OutputOptions {
        let format = if self.null_output {
            OutputFormat::Null
        } else {
            self.format.map(Into::into).unwrap_or(OutputFormat::Human)
        };
        let unit_mode = if self.bytes {
            SizeUnitMode::Bytes
        } else if self.si {
            SizeUnitMode::Si
        } else {
            SizeUnitMode::Binary
        };
        let use_color = resolve_stdout_color(self.color.map(Into::into).unwrap_or_default());

        OutputOptions {
            format,
            unit_mode,
            summary_only: self.summary_only,
            quiet: self.quiet,
            verbose: self.verbose,
            use_color,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HashAlgorithmArg {
    Blake3,
    Sha256,
    Xxh3,
}

impl From<HashAlgorithmArg> for HashAlgorithm {
    fn from(value: HashAlgorithmArg) -> Self {
        match value {
            HashAlgorithmArg::Blake3 => HashAlgorithm::Blake3,
            HashAlgorithmArg::Sha256 => HashAlgorithm::Sha256,
            HashAlgorithmArg::Xxh3 => HashAlgorithm::Xxh3,
        }
    }
}

impl From<HashAlgorithm> for HashAlgorithmArg {
    fn from(value: HashAlgorithm) -> Self {
        match value {
            HashAlgorithm::Blake3 => HashAlgorithmArg::Blake3,
            HashAlgorithm::Sha256 => HashAlgorithmArg::Sha256,
            HashAlgorithm::Xxh3 => HashAlgorithmArg::Xxh3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormatArg {
    Human,
    Json,
    Jsonl,
    Csv,
    Paths,
    Null,
}

impl From<OutputFormatArg> for OutputFormat {
    fn from(value: OutputFormatArg) -> Self {
        match value {
            OutputFormatArg::Human => OutputFormat::Human,
            OutputFormatArg::Json => OutputFormat::Json,
            OutputFormatArg::Jsonl => OutputFormat::Jsonl,
            OutputFormatArg::Csv => OutputFormat::Csv,
            OutputFormatArg::Paths => OutputFormat::Paths,
            OutputFormatArg::Null => OutputFormat::Null,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SortByArg {
    Reclaimable,
    Size,
    Count,
    Path,
    Mtime,
}

impl From<SortByArg> for SortBy {
    fn from(value: SortByArg) -> Self {
        match value {
            SortByArg::Reclaimable => SortBy::Reclaimable,
            SortByArg::Size => SortBy::Size,
            SortByArg::Count => SortBy::Count,
            SortByArg::Path => SortBy::Path,
            SortByArg::Mtime => SortBy::Mtime,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoiceArg {
    Auto,
    Always,
    Never,
}

impl From<ColorChoiceArg> for ColorChoice {
    fn from(value: ColorChoiceArg) -> Self {
        match value {
            ColorChoiceArg::Auto => ColorChoice::Auto,
            ColorChoiceArg::Always => ColorChoice::Always,
            ColorChoiceArg::Never => ColorChoice::Never,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KeepPolicyArg {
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

impl From<KeepPolicyArg> for KeepPolicy {
    fn from(value: KeepPolicyArg) -> Self {
        match value {
            KeepPolicyArg::Newest => KeepPolicy::Newest,
            KeepPolicyArg::Oldest => KeepPolicy::Oldest,
            KeepPolicyArg::NewestCreated => KeepPolicy::NewestCreated,
            KeepPolicyArg::OldestCreated => KeepPolicy::OldestCreated,
            KeepPolicyArg::ShortestPath => KeepPolicy::ShortestPath,
            KeepPolicyArg::LongestPath => KeepPolicy::LongestPath,
            KeepPolicyArg::Shallowest => KeepPolicy::Shallowest,
            KeepPolicyArg::Deepest => KeepPolicy::Deepest,
            KeepPolicyArg::ShortestName => KeepPolicy::ShortestName,
            KeepPolicyArg::LongestName => KeepPolicy::LongestName,
            KeepPolicyArg::Alphabetical => KeepPolicy::Alphabetical,
            KeepPolicyArg::ReverseAlphabetical => KeepPolicy::ReverseAlphabetical,
            KeepPolicyArg::FirstRoot => KeepPolicy::FirstRoot,
            KeepPolicyArg::LastRoot => KeepPolicy::LastRoot,
        }
    }
}

impl TryFrom<Options> for ScanConfig {
    type Error = DedupError;

    fn try_from(options: Options) -> Result<Self, Self::Error> {
        let action = options.action();
        let cache_path = options.resolved_cache_path()?;
        let hash_algorithm = options.hash.map(Into::into).unwrap_or_default();

        let mut include_patterns = Vec::new();
        for g in &options.include_globs {
            include_patterns.push(PathPattern::parse_glob(g)?);
        }
        for r in &options.include_regexes {
            include_patterns.push(PathPattern::parse_regex(r)?);
        }

        let mut exclude_patterns = Vec::new();
        for g in &options.exclude_globs {
            exclude_patterns.push(PathPattern::parse_glob(g)?);
        }
        for r in &options.exclude_regexes {
            exclude_patterns.push(PathPattern::parse_regex(r)?);
        }

        let filter = FileFilter {
            include_extensions: options.include_ext.unwrap_or_default(),
            exclude_extensions: options.exclude_ext.unwrap_or_default(),
            exclude_dirs: options.exclude_dir.unwrap_or_default(),
            include_patterns,
            exclude_patterns,
            include_hidden_files: options.include_hidden_files,
            include_empty_files: options.include_empty,
            respect_gitignore: options.respect_gitignore && !options.no_ignore,
            max_depth: options.max_depth,
            min_depth: options.min_depth,
            one_file_system: options.one_file_system,
            follow_symlinks: options.follow_symlinks,
            max_file_size: options.max_file_size,
            min_file_size: options.min_file_size,
            modified_after: options.modified_after.map(TimeSpec::into_system_time),
            modified_before: options.modified_before.map(TimeSpec::into_system_time),
        };

        let policies: Vec<KeepPolicy> = options
            .keep
            .unwrap_or_else(|| vec![KeepPolicyArg::Newest])
            .into_iter()
            .map(Into::into)
            .collect();
        let prefer_keep_patterns: Vec<PathPattern> = options
            .prefer_keep_patterns
            .iter()
            .map(|p| PathPattern::parse(p))
            .collect::<Result<_, _>>()?;
        let prefer_delete_patterns: Vec<PathPattern> = options
            .prefer_delete_patterns
            .iter()
            .map(|p| PathPattern::parse(p))
            .collect::<Result<_, _>>()?;

        let strategy = KeepStrategy::from_policies(policies)
            .with_prefer_keep_patterns(prefer_keep_patterns)
            .with_prefer_delete_patterns(prefer_delete_patterns);

        let dir_scope = if options.same_dir_only {
            DirMatchScope::SameDirOnly
        } else if options.cross_dir_only {
            DirMatchScope::CrossDirOnly
        } else {
            DirMatchScope::Any
        };

        let mut config = ScanConfig::from_roots(options.roots)
            .with_reference_dirs(options.reference_dirs)
            .with_filter(filter)
            .with_keep_strategy(strategy)
            .with_action(action)
            .with_strict(options.strict)
            .with_verify_bytes(options.verify_bytes)
            .with_prune_empty_dirs(options.prune_empty_dirs)
            .with_same_name(options.same_name)
            .with_dir_scope(dir_scope)
            .with_report_hardlinks(options.report_hardlinks)
            .with_hash_algorithm(hash_algorithm);

        if let Some(cache_path) = cache_path {
            config = config.with_cache_path(cache_path);
        }
        if let Some(threads) = options.threads {
            config = config.with_threads(threads.get());
        }

        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_map_every_field_into_scan_config() {
        let options = Options::try_parse_from([
            "deduper",
            "/root_a",
            "/root_b",
            "--reference",
            "/photos",
            "--keep-in",
            "/archive",
            "--delete",
            "-y",
            "--prune-empty-dirs",
            "--verify-bytes",
            "--include-hidden-files",
            "--include-empty",
            "--respect-gitignore",
            "--min-depth",
            "1",
            "--max-depth",
            "4",
            "-x",
            "-L",
            "--report-hardlinks",
            "--modified-after",
            "2024-01-01",
            "--modified-before",
            "2026-01-01",
            "--same-name",
            "--cross-dir-only",
            "--keep",
            "oldest,shortest-path,alphabetical",
            "--prefer-keep-pattern",
            "**/originals/**",
            "--prefer-delete-pattern",
            "*copy*",
            "--include-ext",
            "jpg,png",
            "--exclude-ext",
            "log",
            "--exclude-dir",
            "target",
            "--include",
            "*.jpg",
            "--exclude",
            "**/tmp/**",
            "--regex",
            "IMG_\\d+",
            "--exclude-regex",
            "thumb",
            "--max-file-size",
            "10MiB",
            "--min-file-size",
            "1KB",
            "-j",
            "4",
            "--strict",
        ])
        .unwrap();

        let config: ScanConfig = options.try_into().unwrap();

        assert_eq!(
            config.roots,
            vec![PathBuf::from("/root_a"), PathBuf::from("/root_b")]
        );
        assert_eq!(
            config.reference_dirs,
            vec![PathBuf::from("/photos"), PathBuf::from("/archive")]
        );
        assert_eq!(config.action, Action::Delete);
        assert_eq!(
            config.keep.policies,
            vec![
                KeepPolicy::Oldest,
                KeepPolicy::ShortestPath,
                KeepPolicy::Alphabetical,
            ]
        );
        assert_eq!(config.keep.prefer_keep_patterns.len(), 1);
        assert_eq!(config.keep.prefer_delete_patterns.len(), 1);
        assert_eq!(config.threads, Some(4));
        assert!(config.strict);
        assert!(config.verify_bytes);
        assert!(config.prune_empty_dirs);
        assert!(config.same_name);
        assert_eq!(config.dir_scope, DirMatchScope::CrossDirOnly);
        assert!(config.report_hardlinks);
        assert!(config.filter.include_hidden_files);
        assert!(config.filter.include_empty_files);
        assert!(config.filter.respect_gitignore);
        assert_eq!(config.filter.min_depth, Some(1));
        assert_eq!(config.filter.max_depth, Some(4));
        assert!(config.filter.one_file_system);
        assert!(config.filter.follow_symlinks);
        assert!(config.filter.modified_after.is_some());
        assert!(config.filter.modified_before.is_some());
        assert_eq!(config.filter.include_extensions, vec!["jpg", "png"]);
        assert_eq!(config.filter.exclude_extensions, vec!["log"]);
        assert_eq!(config.filter.exclude_dirs, vec!["target"]);
        assert_eq!(config.filter.include_patterns.len(), 2);
        assert_eq!(config.filter.exclude_patterns.len(), 2);
        assert_eq!(config.filter.max_file_size.unwrap().bytes(), 10 * 1_048_576);
        assert_eq!(config.filter.min_file_size.unwrap().bytes(), 1_000);
    }

    #[test]
    fn parses_output_sorting_verbosity_and_exit_code_flags() {
        let opts = Options::try_parse_from([
            "deduper",
            "/tmp",
            "--format",
            "json",
            "--sort",
            "count",
            "--reverse",
            "--top",
            "5",
            "--summary-only",
            "-v",
            "--no-progress",
            "--color",
            "always",
            "--si",
            "--exit-code",
        ])
        .unwrap();

        let out = opts.output_options();
        assert_eq!(out.format, OutputFormat::Json);
        assert_eq!(out.unit_mode, SizeUnitMode::Si);
        assert!(out.summary_only);
        assert!(out.verbose);
        assert!(!out.quiet);
        assert!(out.use_color);
        assert_eq!(opts.sort_by(), SortBy::Count);
        assert!(opts.reverse);
        assert_eq!(opts.top, Some(5));
        assert!(opts.no_progress);
        assert!(opts.check);

        // `-0` selects Null format
        let null_opts = Options::try_parse_from(["deduper", "/tmp", "-0", "--bytes"]).unwrap();
        assert_eq!(null_opts.output_options().format, OutputFormat::Null);
        assert_eq!(null_opts.output_options().unit_mode, SizeUnitMode::Bytes);

        // Conflicts enforced
        assert!(Options::try_parse_from(["deduper", "/tmp", "-q", "-v"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--si", "--bytes"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "-0", "--format", "csv"]).is_err());
    }

    #[test]
    fn options_with_no_optional_filters_map_to_defaults() {
        let options = Options::try_parse_from(["deduper", "/wherever"]).unwrap();
        let config: ScanConfig = options.try_into().unwrap();

        assert_eq!(config.roots, vec![PathBuf::from("/wherever")]);
        assert!(config.reference_dirs.is_empty());
        assert_eq!(config.action, Action::DryRun);
        assert_eq!(config.keep, KeepStrategy::default());
        assert_eq!(config.threads, None);
        assert!(!config.strict);
        assert!(!config.same_name);
        assert_eq!(config.dir_scope, DirMatchScope::Any);
        assert!(!config.report_hardlinks);
        assert!(!config.filter.respect_gitignore);
        assert!(!config.filter.one_file_system);
        assert!(!config.filter.follow_symlinks);
        assert!(config.filter.include_extensions.is_empty());
        assert!(config.filter.include_patterns.is_empty());
        assert!(config.filter.exclude_patterns.is_empty());
    }

    #[test]
    fn parses_all_action_modes_and_enforces_mutual_exclusion() {
        assert_eq!(
            Options::try_parse_from(["deduper", "/tmp", "--trash"])
                .unwrap()
                .action(),
            Action::Trash
        );
        assert_eq!(
            Options::try_parse_from(["deduper", "/tmp", "--move-to", "/quarantine"])
                .unwrap()
                .action(),
            Action::MoveTo {
                dest_dir: PathBuf::from("/quarantine")
            }
        );
        assert_eq!(
            Options::try_parse_from(["deduper", "/tmp", "--hardlink"])
                .unwrap()
                .action(),
            Action::Hardlink
        );
        assert_eq!(
            Options::try_parse_from(["deduper", "/tmp", "--symlink", "--relative-symlinks"])
                .unwrap()
                .action(),
            Action::Symlink { relative: true }
        );
        assert_eq!(
            Options::try_parse_from(["deduper", "/tmp", "--reflink"])
                .unwrap()
                .action(),
            Action::Reflink
        );

        assert!(Options::try_parse_from(["deduper", "/tmp", "--delete", "--trash"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--hardlink", "--symlink"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--relative-symlinks"]).is_err());
        assert!(
            Options::try_parse_from(["deduper", "/tmp", "--same-dir-only", "--cross-dir-only"])
                .is_err()
        );
        assert!(Options::try_parse_from(["deduper", "--apply-plan", "plan.json"]).is_ok());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--apply-plan", "plan.json"]).is_err());

        let opts =
            Options::try_parse_from(["deduper", "/tmp", "--respect-gitignore", "--no-ignore"])
                .unwrap();
        let cfg: ScanConfig = opts.try_into().unwrap();
        assert!(!cfg.filter.respect_gitignore);
    }

    #[test]
    fn rejects_missing_root_dir_and_invalid_flag_values() {
        assert!(Options::try_parse_from(["deduper"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--keep", "random"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--min-file-size", "500"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--threads", "0"]).is_err());
        assert!(
            Options::try_parse_from(["deduper", "/tmp", "--modified-after", "notadate"]).is_err()
        );

        let bad_pat =
            Options::try_parse_from(["deduper", "/tmp", "--prefer-delete-pattern", "regex:[bad"])
                .unwrap();
        assert!(ScanConfig::try_from(bad_pat).is_err());
    }

    #[test]
    fn parses_hash_cache_config_completions_and_man_flags() {
        // --hash + --cache=PATH
        let opts = Options::try_parse_from([
            "deduper",
            "/tmp",
            "--hash",
            "sha256",
            "--cache=/var/tmp/deduper.cache",
        ])
        .unwrap();
        let cfg: ScanConfig = opts.try_into().unwrap();
        assert_eq!(cfg.hash_algorithm, HashAlgorithm::Sha256);
        assert_eq!(
            cfg.cache_path.as_deref(),
            Some(std::path::Path::new("/var/tmp/deduper.cache"))
        );

        // --cache without `=PATH` does not swallow the positional root path
        let bare_cache = Options::try_parse_from(["deduper", "--cache", "/tmp"]).unwrap();
        assert_eq!(bare_cache.roots, vec![PathBuf::from("/tmp")]);
        assert_eq!(bare_cache.cache, Some(None));

        // --hash xxh3 + --no-cache
        let xxh =
            Options::try_parse_from(["deduper", "/tmp", "--hash", "xxh3", "--no-cache"]).unwrap();
        let cfg: ScanConfig = xxh.try_into().unwrap();
        assert_eq!(cfg.hash_algorithm, HashAlgorithm::Xxh3);
        assert!(cfg.cache_path.is_none());

        // --generate-completions and --generate-man do not require PATH
        let comp = Options::try_parse_from(["deduper", "--generate-completions", "zsh"]).unwrap();
        assert_eq!(comp.generate_completions, Some(Shell::Zsh));

        let man = Options::try_parse_from(["deduper", "--generate-man"]).unwrap();
        assert!(man.generate_man);

        // Mutual exclusions
        assert!(Options::try_parse_from(["deduper", "/tmp", "--cache", "--no-cache"]).is_err());
        assert!(
            Options::try_parse_from(["deduper", "/tmp", "--config", "a.toml", "--no-config"])
                .is_err()
        );
        assert!(
            Options::try_parse_from([
                "deduper",
                "--generate-completions",
                "bash",
                "--generate-man"
            ])
            .is_err()
        );
        assert!(Options::try_parse_from(["deduper", "/tmp", "--hash", "md5"]).is_err());
    }
}
