pub mod output;
pub mod progress;
pub mod prompt;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use deduper::{Action, FileFilter, FileSize, KeepPolicy, ScanConfig};

#[derive(Parser, Debug)]
#[command(name = "deduper", version, about = "Find and remove duplicate files")]
pub struct Options {
    /// Root directory to scan
    #[arg(required_unless_present = "apply_plan")]
    pub root_dir: Option<PathBuf>,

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
    #[arg(long, value_name = "FILE", conflicts_with = "root_dir")]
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

    /// Which file to keep from a duplicate group
    #[arg(long, value_enum, default_value_t = KeepPolicyArg::Newest)]
    pub keep: KeepPolicyArg,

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

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum KeepPolicyArg {
    Newest,
    Oldest,
}

impl From<KeepPolicyArg> for KeepPolicy {
    fn from(value: KeepPolicyArg) -> Self {
        match value {
            KeepPolicyArg::Newest => KeepPolicy::Newest,
            KeepPolicyArg::Oldest => KeepPolicy::Oldest,
        }
    }
}

impl From<Options> for ScanConfig {
    fn from(options: Options) -> Self {
        let action = options.action();
        let filter = FileFilter {
            exclude_extensions: options.exclude_ext.unwrap_or_default(),
            exclude_dirs: options.exclude_dir.unwrap_or_default(),
            include_hidden_files: options.include_hidden_files,
            include_empty_files: options.include_empty,
            max_file_size: options.max_file_size,
            min_file_size: options.min_file_size,
        };

        let mut config = ScanConfig::new(options.root_dir.unwrap_or_default())
            .with_filter(filter)
            .with_keep_policy(options.keep.into())
            .with_action(action)
            .with_strict(options.strict)
            .with_verify_bytes(options.verify_bytes)
            .with_prune_empty_dirs(options.prune_empty_dirs);

        if let Some(threads) = options.threads {
            config = config.with_threads(threads.get());
        }

        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_map_every_field_into_scan_config() {
        let options = Options {
            root_dir: Some(PathBuf::from("/wherever")),
            delete: true,
            trash: false,
            move_to: None,
            hardlink: false,
            symlink: false,
            relative_symlinks: false,
            reflink: false,
            yes: true,
            interactive: false,
            export_plan: None,
            apply_plan: None,
            output_script: None,
            prune_empty_dirs: true,
            verify_bytes: true,
            include_hidden_files: true,
            include_empty: true,
            keep: KeepPolicyArg::Oldest,
            exclude_ext: Some(vec!["log".to_string()]),
            exclude_dir: Some(vec!["target".to_string()]),
            max_file_size: Some("10MiB".parse().unwrap()),
            min_file_size: Some("1KB".parse().unwrap()),
            threads: Some(NonZeroUsize::new(4).unwrap()),
            strict: true,
        };

        let config: ScanConfig = options.into();

        assert_eq!(config.root_dir, PathBuf::from("/wherever"));
        assert_eq!(config.action, Action::Delete);
        assert_eq!(config.keep, KeepPolicy::Oldest);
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
        let config: ScanConfig = options.into();

        assert_eq!(config.action, Action::DryRun);
        assert_eq!(config.keep, KeepPolicy::Newest);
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

        // Mutually exclusive actions must fail to parse
        assert!(Options::try_parse_from(["deduper", "/tmp", "--delete", "--trash"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--hardlink", "--symlink"]).is_err());
        // --relative-symlinks requires --symlink
        assert!(Options::try_parse_from(["deduper", "/tmp", "--relative-symlinks"]).is_err());
        // --apply-plan works without root_dir, and conflicts with root_dir
        assert!(Options::try_parse_from(["deduper", "--apply-plan", "plan.json"]).is_ok());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--apply-plan", "plan.json"]).is_err());
    }

    #[test]
    fn parses_all_cli_flags_and_comma_delimited_lists() {
        let options = Options::try_parse_from([
            "deduper",
            "/tmp/scan",
            "--delete",
            "-y",
            "-i",
            "--prune-empty-dirs",
            "--verify-bytes",
            "--include-hidden-files",
            "--include-empty",
            "--keep",
            "oldest",
            "--exclude-ext",
            ".mp4,iso,mov",
            "--exclude-dir",
            "node_modules,target",
            "--min-file-size",
            "1KB",
            "--max-file-size",
            "50MiB",
            "-j",
            "4",
            "--fail-fast",
        ])
        .unwrap();

        assert_eq!(options.root_dir, Some(PathBuf::from("/tmp/scan")));
        assert!(options.delete);
        assert!(options.yes);
        assert!(options.interactive);
        assert!(options.prune_empty_dirs);
        assert!(options.verify_bytes);
        assert!(options.include_hidden_files);
        assert!(options.include_empty);
        assert!(options.strict);
        assert!(matches!(options.keep, KeepPolicyArg::Oldest));
        assert_eq!(options.exclude_ext.unwrap(), vec![".mp4", "iso", "mov"]);
        assert_eq!(options.exclude_dir.unwrap(), vec!["node_modules", "target"]);
        assert_eq!(options.min_file_size.unwrap().bytes(), 1_000);
        assert_eq!(options.max_file_size.unwrap().bytes(), 50 * 1_048_576);
        assert_eq!(options.threads.unwrap().get(), 4);
    }

    #[test]
    fn rejects_missing_root_dir_and_invalid_flag_values() {
        assert!(Options::try_parse_from(["deduper"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--keep", "random"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--min-file-size", "500"]).is_err());
        assert!(Options::try_parse_from(["deduper", "/tmp", "--threads", "0"]).is_err());
    }
}
