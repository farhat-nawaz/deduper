pub mod output;
pub mod progress;
pub mod prompt;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use deduper::{
    Action, DedupError, FileFilter, FileSize, KeepPolicy, KeepStrategy, PathPattern, ScanConfig,
};

#[derive(Parser, Debug)]
#[command(name = "deduper", version, about = "Find and remove duplicate files")]
pub struct Options {
    /// One or more root directories (or files) to scan
    #[arg(value_name = "PATH", required_unless_present = "apply_plan")]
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

    /// Whether to include hidden files
    #[arg(long)]
    pub include_hidden_files: bool,

    /// Include 0-byte (empty) files in duplicate detection
    #[arg(long)]
    pub include_empty: bool,

    /// Ordered comma-separated keep policies (earlier takes precedence, later breaks ties)
    #[arg(long, value_enum, value_delimiter = ',', default_value = "newest")]
    pub keep: Vec<KeepPolicyArg>,

    /// Prefer keeping files matching this glob (or `regex:<EXPR>`) pattern (repeatable)
    #[arg(long = "prefer-keep-pattern", value_name = "PATTERN")]
    pub prefer_keep_patterns: Vec<String>,

    /// Prefer deleting files matching this glob (or `regex:<EXPR>`) pattern (repeatable)
    #[arg(long = "prefer-delete-pattern", value_name = "PATTERN")]
    pub prefer_delete_patterns: Vec<String>,

    /// Comma separated list of extensions to be ignored
    #[arg(long, value_delimiter = ',')]
    pub exclude_ext: Option<Vec<String>>,

    /// Comma separated list of directories to be ignored
    #[arg(long, value_delimiter = ',')]
    pub exclude_dir: Option<Vec<String>>,

    /// Files with size greater than this will be ignored
    #[arg(long)]
    pub max_file_size: Option<FileSize>,

    /// Files with size less than this will be ignored
    #[arg(long)]
    pub min_file_size: Option<FileSize>,

    /// Number of worker threads for hashing (defaults to available CPU cores)
    #[arg(short = 'j', long)]
    pub threads: Option<NonZeroUsize>,

    /// Abort immediately on the first non-fatal I/O or permission error
    #[arg(long, alias = "fail-fast")]
    pub strict: bool,
}

impl Options {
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
        let filter = FileFilter {
            exclude_extensions: options.exclude_ext.unwrap_or_default(),
            exclude_dirs: options.exclude_dir.unwrap_or_default(),
            include_hidden_files: options.include_hidden_files,
            include_empty_files: options.include_empty,
            max_file_size: options.max_file_size,
            min_file_size: options.min_file_size,
        };

        let policies: Vec<KeepPolicy> = options.keep.into_iter().map(Into::into).collect();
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

        let mut config = ScanConfig::from_roots(options.roots)
            .with_reference_dirs(options.reference_dirs)
            .with_filter(filter)
            .with_keep_strategy(strategy)
            .with_action(action)
            .with_strict(options.strict)
            .with_verify_bytes(options.verify_bytes)
            .with_prune_empty_dirs(options.prune_empty_dirs);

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
            "--keep",
            "oldest,shortest-path,alphabetical",
            "--prefer-keep-pattern",
            "**/originals/**",
            "--prefer-delete-pattern",
            "*copy*",
            "--exclude-ext",
            "log",
            "--exclude-dir",
            "target",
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
        assert!(config.filter.include_hidden_files);
        assert!(config.filter.include_empty_files);
        assert_eq!(config.filter.exclude_extensions, vec!["log"]);
        assert_eq!(config.filter.exclude_dirs, vec!["target"]);
        assert_eq!(config.filter.max_file_size.unwrap().bytes(), 10 * 1_048_576);
        assert_eq!(config.filter.min_file_size.unwrap().bytes(), 1_000);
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
        assert!(!config.verify_bytes);
        assert!(!config.prune_empty_dirs);
        assert!(!config.filter.include_hidden_files);
        assert!(!config.filter.include_empty_files);
        assert!(config.filter.exclude_extensions.is_empty());
        assert!(config.filter.exclude_dirs.is_empty());
        assert!(config.filter.max_file_size.is_none());
        assert!(config.filter.min_file_size.is_none());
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
        assert!(Options::try_parse_from(["deduper", "--apply-plan", "plan.json"]).is_ok());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--apply-plan", "plan.json"]).is_err());
    }

    #[test]
    fn rejects_missing_root_dir_and_invalid_flag_values() {
        assert!(Options::try_parse_from(["deduper"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--keep", "random"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--min-file-size", "500"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--threads", "0"]).is_err());

        let bad_pat =
            Options::try_parse_from(["deduper", "/tmp", "--prefer-delete-pattern", "regex:[bad"])
                .unwrap();
        assert!(ScanConfig::try_from(bad_pat).is_err());
    }
}
