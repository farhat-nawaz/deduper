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
    pub root_dir: PathBuf,

    /// Whether to actually delete duplicates, or just dry-run
    #[arg(long)]
    pub delete: bool,

    /// Skip confirmation prompt when deleting duplicates
    #[arg(short = 'y', long)]
    pub yes: bool,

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
        let filter = FileFilter {
            exclude_extensions: options.exclude_ext.unwrap_or_default(),
            exclude_dirs: options.exclude_dir.unwrap_or_default(),
            include_hidden_files: options.include_hidden_files,
            include_empty_files: options.include_empty,
            max_file_size: options.max_file_size,
            min_file_size: options.min_file_size,
        };

        let action = if options.delete {
            Action::Delete
        } else {
            Action::DryRun
        };

        let mut config = ScanConfig::new(options.root_dir)
            .with_filter(filter)
            .with_keep_policy(options.keep.into())
            .with_action(action)
            .with_strict(options.strict);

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
            root_dir: PathBuf::from("/wherever"),
            delete: true,
            yes: true,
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
        assert!(config.filter.include_hidden_files);
        assert!(config.filter.include_empty_files);
        assert_eq!(config.filter.exclude_extensions, vec!["log"]);
        assert_eq!(config.filter.exclude_dirs, vec!["target"]);
        assert_eq!(config.filter.max_file_size.unwrap().bytes(), 10 * 1_048_576);
        assert_eq!(config.filter.min_file_size.unwrap().bytes(), 1_000);
    }

    #[test]
    fn options_with_no_optional_filters_map_to_defaults() {
        let options = Options {
            root_dir: PathBuf::from("/wherever"),
            delete: false,
            yes: false,
            include_hidden_files: false,
            include_empty: false,
            keep: KeepPolicyArg::Newest,
            exclude_ext: None,
            exclude_dir: None,
            max_file_size: None,
            min_file_size: None,
            threads: None,
            strict: false,
        };

        let config: ScanConfig = options.into();

        assert_eq!(config.action, Action::DryRun);
        assert_eq!(config.keep, KeepPolicy::Newest);
        assert_eq!(config.threads, None);
        assert!(!config.strict);
        assert!(!config.filter.include_hidden_files);
        assert!(!config.filter.include_empty_files);
        assert!(config.filter.exclude_extensions.is_empty());
        assert!(config.filter.exclude_dirs.is_empty());
        assert!(config.filter.max_file_size.is_none());
        assert!(config.filter.min_file_size.is_none());
    }

    #[test]
    fn parses_minimal_required_cli_args() {
        let options = Options::try_parse_from(["deduper", "/tmp/scan"]).unwrap();
        assert_eq!(options.root_dir, PathBuf::from("/tmp/scan"));
        assert!(!options.delete);
        assert!(!options.yes);
        assert!(!options.include_hidden_files);
        assert!(!options.include_empty);
        assert!(!options.strict);
        assert!(matches!(options.keep, KeepPolicyArg::Newest));
        assert!(options.exclude_ext.is_none());
        assert!(options.exclude_dir.is_none());
        assert!(options.min_file_size.is_none());
        assert!(options.max_file_size.is_none());
        assert!(options.threads.is_none());
    }

    #[test]
    fn parses_all_cli_flags_and_comma_delimited_lists() {
        let options = Options::try_parse_from([
            "deduper",
            "/tmp/scan",
            "--delete",
            "-y",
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

        assert_eq!(options.root_dir, PathBuf::from("/tmp/scan"));
        assert!(options.delete);
        assert!(options.yes);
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
