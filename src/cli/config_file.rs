use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, bail};
use clap::ValueEnum;
use deduper::{FileSize, HashAlgorithm, TimeSpec};
use serde::Deserialize;

use crate::cli::{
    ColorChoiceArg, HashAlgorithmArg, KeepPolicyArg, Options, OutputFormatArg, SortByArg,
};

/// Schema for `~/.config/deduper/config.toml`, `.deduper.toml`, and `--config <FILE>`.
///
/// Destructive action flags (`delete`, `trash`, `yes`, etc.) are intentionally
/// excluded from config files so a forgotten config file can never silently
/// mutate or delete files.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    pub reference: Option<Vec<PathBuf>>,
    pub include_hidden_files: Option<bool>,
    pub include_empty: Option<bool>,
    pub respect_gitignore: Option<bool>,
    pub max_depth: Option<usize>,
    pub min_depth: Option<usize>,
    pub one_file_system: Option<bool>,
    pub follow_symlinks: Option<bool>,
    pub report_hardlinks: Option<bool>,
    pub modified_after: Option<String>,
    pub modified_before: Option<String>,
    pub same_name: Option<bool>,
    pub same_dir_only: Option<bool>,
    pub cross_dir_only: Option<bool>,
    pub keep: Option<Vec<String>>,
    pub prefer_keep_pattern: Option<Vec<String>>,
    pub prefer_delete_pattern: Option<Vec<String>>,
    pub include_ext: Option<Vec<String>>,
    pub exclude_ext: Option<Vec<String>>,
    pub exclude_dir: Option<Vec<String>>,
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub regex: Option<Vec<String>>,
    pub exclude_regex: Option<Vec<String>>,
    pub min_file_size: Option<String>,
    pub max_file_size: Option<String>,
    pub threads: Option<usize>,
    pub strict: Option<bool>,
    pub verify_bytes: Option<bool>,
    pub prune_empty_dirs: Option<bool>,
    pub hash: Option<String>,
    pub cache: Option<bool>,
    pub cache_path: Option<PathBuf>,
    pub format: Option<String>,
    pub sort: Option<String>,
    pub reverse: Option<bool>,
    pub top: Option<usize>,
    pub summary_only: Option<bool>,
    pub quiet: Option<bool>,
    pub verbose: Option<bool>,
    pub no_progress: Option<bool>,
    pub color: Option<String>,
    pub si: Option<bool>,
    pub bytes: Option<bool>,
    pub check: Option<bool>,
}

impl ConfigFile {
    /// Parses a TOML configuration file from disk.
    pub fn load_from(path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config file `{}`", path.display()))?;
        toml::from_str(&raw)
            .with_context(|| format!("failed to parse config file `{}`", path.display()))
    }

    /// Merges `overlay` on top of `self`; any `Some` field in `overlay` replaces
    /// the corresponding field in `self`.
    pub fn merge(self, overlay: Self) -> Self {
        Self {
            reference: overlay.reference.or(self.reference),
            include_hidden_files: overlay.include_hidden_files.or(self.include_hidden_files),
            include_empty: overlay.include_empty.or(self.include_empty),
            respect_gitignore: overlay.respect_gitignore.or(self.respect_gitignore),
            max_depth: overlay.max_depth.or(self.max_depth),
            min_depth: overlay.min_depth.or(self.min_depth),
            one_file_system: overlay.one_file_system.or(self.one_file_system),
            follow_symlinks: overlay.follow_symlinks.or(self.follow_symlinks),
            report_hardlinks: overlay.report_hardlinks.or(self.report_hardlinks),
            modified_after: overlay.modified_after.or(self.modified_after),
            modified_before: overlay.modified_before.or(self.modified_before),
            same_name: overlay.same_name.or(self.same_name),
            same_dir_only: overlay.same_dir_only.or(self.same_dir_only),
            cross_dir_only: overlay.cross_dir_only.or(self.cross_dir_only),
            keep: overlay.keep.or(self.keep),
            prefer_keep_pattern: overlay.prefer_keep_pattern.or(self.prefer_keep_pattern),
            prefer_delete_pattern: overlay.prefer_delete_pattern.or(self.prefer_delete_pattern),
            include_ext: overlay.include_ext.or(self.include_ext),
            exclude_ext: overlay.exclude_ext.or(self.exclude_ext),
            exclude_dir: overlay.exclude_dir.or(self.exclude_dir),
            include: overlay.include.or(self.include),
            exclude: overlay.exclude.or(self.exclude),
            regex: overlay.regex.or(self.regex),
            exclude_regex: overlay.exclude_regex.or(self.exclude_regex),
            min_file_size: overlay.min_file_size.or(self.min_file_size),
            max_file_size: overlay.max_file_size.or(self.max_file_size),
            threads: overlay.threads.or(self.threads),
            strict: overlay.strict.or(self.strict),
            verify_bytes: overlay.verify_bytes.or(self.verify_bytes),
            prune_empty_dirs: overlay.prune_empty_dirs.or(self.prune_empty_dirs),
            hash: overlay.hash.or(self.hash),
            cache: overlay.cache.or(self.cache),
            cache_path: overlay.cache_path.or(self.cache_path),
            format: overlay.format.or(self.format),
            sort: overlay.sort.or(self.sort),
            reverse: overlay.reverse.or(self.reverse),
            top: overlay.top.or(self.top),
            summary_only: overlay.summary_only.or(self.summary_only),
            quiet: overlay.quiet.or(self.quiet),
            verbose: overlay.verbose.or(self.verbose),
            no_progress: overlay.no_progress.or(self.no_progress),
            color: overlay.color.or(self.color),
            si: overlay.si.or(self.si),
            bytes: overlay.bytes.or(self.bytes),
            check: overlay.check.or(self.check),
        }
    }
}

/// Resolves the global user config path (`$XDG_CONFIG_HOME/deduper/config.toml`
/// or `$HOME/.config/deduper/config.toml`).
pub fn global_config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("deduper").join("config.toml"));
    }
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("deduper")
            .join("config.toml"),
    )
}

/// Loads the effective configuration according to precedence:
///
/// 1. If `no_config` is `true`, returns an empty [`ConfigFile`].
/// 2. If `explicit` is `Some(path)`, loads only that file (failing if missing).
/// 3. Otherwise loads `~/.config/deduper/config.toml` (if present) and overlays
///    `<cwd>/.deduper.toml` (if present).
pub fn load_effective_config(
    explicit: Option<&Path>,
    no_config: bool,
    cwd: &Path,
) -> anyhow::Result<ConfigFile> {
    if no_config {
        return Ok(ConfigFile::default());
    }
    if let Some(path) = explicit {
        return ConfigFile::load_from(path);
    }

    let mut effective = ConfigFile::default();
    if let Some(global_path) = global_config_path()
        && global_path.is_file()
    {
        effective = effective.merge(ConfigFile::load_from(&global_path)?);
    }

    let local_path = cwd.join(".deduper.toml");
    if local_path.is_file() {
        effective = effective.merge(ConfigFile::load_from(&local_path)?);
    }

    Ok(effective)
}

/// Applies config file defaults onto parsed CLI [`Options`] without overriding
/// any flag explicitly supplied on the command line.
pub fn apply_config_to_options(options: &mut Options, cfg: &ConfigFile) -> anyhow::Result<()> {
    if cfg.same_dir_only == Some(true) && cfg.cross_dir_only == Some(true) {
        bail!("config error: `same_dir_only` and `cross_dir_only` cannot both be true");
    }
    if cfg.si == Some(true) && cfg.bytes == Some(true) {
        bail!("config error: `si` and `bytes` cannot both be true");
    }
    if cfg.quiet == Some(true) && cfg.verbose == Some(true) {
        bail!("config error: `quiet` and `verbose` cannot both be true");
    }

    if options.reference_dirs.is_empty()
        && let Some(refs) = &cfg.reference
    {
        options.reference_dirs = refs.clone();
    }

    if !options.include_hidden_files && cfg.include_hidden_files == Some(true) {
        options.include_hidden_files = true;
    }
    if !options.include_empty && cfg.include_empty == Some(true) {
        options.include_empty = true;
    }
    if !options.respect_gitignore && !options.no_ignore && cfg.respect_gitignore == Some(true) {
        options.respect_gitignore = true;
    }
    if options.max_depth.is_none() {
        options.max_depth = cfg.max_depth;
    }
    if options.min_depth.is_none() {
        options.min_depth = cfg.min_depth;
    }
    if !options.one_file_system && cfg.one_file_system == Some(true) {
        options.one_file_system = true;
    }
    if !options.follow_symlinks && cfg.follow_symlinks == Some(true) {
        options.follow_symlinks = true;
    }
    if !options.report_hardlinks && cfg.report_hardlinks == Some(true) {
        options.report_hardlinks = true;
    }
    if options.modified_after.is_none()
        && let Some(raw) = &cfg.modified_after
    {
        options.modified_after = Some(
            TimeSpec::from_str(raw)
                .with_context(|| format!("invalid config `modified_after`: `{raw}`"))?,
        );
    }
    if options.modified_before.is_none()
        && let Some(raw) = &cfg.modified_before
    {
        options.modified_before = Some(
            TimeSpec::from_str(raw)
                .with_context(|| format!("invalid config `modified_before`: `{raw}`"))?,
        );
    }
    if !options.same_name && cfg.same_name == Some(true) {
        options.same_name = true;
    }
    if !options.same_dir_only && !options.cross_dir_only {
        if cfg.same_dir_only == Some(true) {
            options.same_dir_only = true;
        } else if cfg.cross_dir_only == Some(true) {
            options.cross_dir_only = true;
        }
    }

    if options.keep.is_none()
        && let Some(keep_list) = &cfg.keep
    {
        let mut parsed = Vec::with_capacity(keep_list.len());
        for entry in keep_list {
            let policy = KeepPolicyArg::from_str(entry, true)
                .map_err(|msg| anyhow::anyhow!("invalid config `keep` policy `{entry}`: {msg}"))?;
            parsed.push(policy);
        }
        if !parsed.is_empty() {
            options.keep = Some(parsed);
        }
    }

    if options.prefer_keep_patterns.is_empty()
        && let Some(patterns) = &cfg.prefer_keep_pattern
    {
        options.prefer_keep_patterns = patterns.clone();
    }
    if options.prefer_delete_patterns.is_empty()
        && let Some(patterns) = &cfg.prefer_delete_pattern
    {
        options.prefer_delete_patterns = patterns.clone();
    }
    if options.include_ext.is_none()
        && let Some(exts) = &cfg.include_ext
    {
        options.include_ext = Some(exts.clone());
    }
    if options.exclude_ext.is_none()
        && let Some(exts) = &cfg.exclude_ext
    {
        options.exclude_ext = Some(exts.clone());
    }
    if options.exclude_dir.is_none()
        && let Some(dirs) = &cfg.exclude_dir
    {
        options.exclude_dir = Some(dirs.clone());
    }
    if options.include_globs.is_empty()
        && let Some(globs) = &cfg.include
    {
        options.include_globs = globs.clone();
    }
    if options.exclude_globs.is_empty()
        && let Some(globs) = &cfg.exclude
    {
        options.exclude_globs = globs.clone();
    }
    if options.include_regexes.is_empty()
        && let Some(regexes) = &cfg.regex
    {
        options.include_regexes = regexes.clone();
    }
    if options.exclude_regexes.is_empty()
        && let Some(regexes) = &cfg.exclude_regex
    {
        options.exclude_regexes = regexes.clone();
    }

    if options.min_file_size.is_none()
        && let Some(raw) = &cfg.min_file_size
    {
        options.min_file_size = Some(
            FileSize::from_str(raw)
                .with_context(|| format!("invalid config `min_file_size`: `{raw}`"))?,
        );
    }
    if options.max_file_size.is_none()
        && let Some(raw) = &cfg.max_file_size
    {
        options.max_file_size = Some(
            FileSize::from_str(raw)
                .with_context(|| format!("invalid config `max_file_size`: `{raw}`"))?,
        );
    }
    if options.threads.is_none()
        && let Some(t) = cfg.threads
    {
        let nz = NonZeroUsize::new(t)
            .ok_or_else(|| anyhow::anyhow!("invalid config `threads`: must be at least 1"))?;
        options.threads = Some(nz);
    }
    if !options.strict && cfg.strict == Some(true) {
        options.strict = true;
    }
    if !options.verify_bytes && cfg.verify_bytes == Some(true) {
        options.verify_bytes = true;
    }
    if !options.prune_empty_dirs && cfg.prune_empty_dirs == Some(true) {
        options.prune_empty_dirs = true;
    }

    if options.hash.is_none()
        && let Some(raw) = &cfg.hash
    {
        let algo = HashAlgorithm::from_str(raw)
            .with_context(|| format!("invalid config `hash`: `{raw}`"))?;
        options.hash = Some(HashAlgorithmArg::from(algo));
    }

    if options.cache.is_none() && !options.no_cache && cfg.cache != Some(false) {
        if let Some(path) = &cfg.cache_path {
            options.cache = Some(Some(path.clone()));
        } else if cfg.cache == Some(true) {
            options.cache = Some(None);
        }
    }

    if options.format.is_none()
        && !options.null_output
        && let Some(raw) = &cfg.format
    {
        let fmt = OutputFormatArg::from_str(raw, true)
            .map_err(|msg| anyhow::anyhow!("invalid config `format` `{raw}`: {msg}"))?;
        options.format = Some(fmt);
    }
    if options.sort.is_none()
        && let Some(raw) = &cfg.sort
    {
        let sort = SortByArg::from_str(raw, true)
            .map_err(|msg| anyhow::anyhow!("invalid config `sort` `{raw}`: {msg}"))?;
        options.sort = Some(sort);
    }
    if !options.reverse && cfg.reverse == Some(true) {
        options.reverse = true;
    }
    if options.top.is_none() {
        options.top = cfg.top;
    }
    if !options.summary_only && cfg.summary_only == Some(true) {
        options.summary_only = true;
    }
    if !options.quiet && !options.verbose {
        if cfg.quiet == Some(true) {
            options.quiet = true;
        } else if cfg.verbose == Some(true) {
            options.verbose = true;
        }
    }
    if !options.no_progress && cfg.no_progress == Some(true) {
        options.no_progress = true;
    }
    if options.color.is_none()
        && let Some(raw) = &cfg.color
    {
        let color = ColorChoiceArg::from_str(raw, true)
            .map_err(|msg| anyhow::anyhow!("invalid config `color` `{raw}`: {msg}"))?;
        options.color = Some(color);
    }
    if !options.si && !options.bytes {
        if cfg.si == Some(true) {
            options.si = true;
        } else if cfg.bytes == Some(true) {
            options.bytes = true;
        }
    }
    if !options.check && cfg.check == Some(true) {
        options.check = true;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn parses_valid_toml_config_and_rejects_unknown_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            r#"
hash = "sha256"
threads = 4
cache = true
min_file_size = "1KB"
exclude_dir = [".git", "target"]
keep = ["oldest", "shortest-path"]
format = "json"
sort = "size"
color = "never"
check = true
"#,
        )
        .unwrap();

        let cfg = ConfigFile::load_from(&path).unwrap();
        assert_eq!(cfg.hash.as_deref(), Some("sha256"));
        assert_eq!(cfg.threads, Some(4));
        assert_eq!(cfg.cache, Some(true));
        assert_eq!(
            cfg.exclude_dir.as_deref(),
            Some(&[".git".to_string(), "target".to_string()][..])
        );

        let bad_path = dir.path().join("bad.toml");
        fs::write(&bad_path, "delete = true\n").unwrap();
        assert!(ConfigFile::load_from(&bad_path).is_err());
    }

    #[test]
    fn merge_overlays_local_over_global_and_cli_overrides_both() {
        let global = ConfigFile {
            hash: Some("sha256".to_string()),
            threads: Some(2),
            exclude_dir: Some(vec![".git".to_string()]),
            cache: Some(true),
            respect_gitignore: Some(true),
            ..ConfigFile::default()
        };
        let local = ConfigFile {
            threads: Some(8),
            sort: Some("count".to_string()),
            ..ConfigFile::default()
        };
        let merged = global.merge(local);
        assert_eq!(merged.hash.as_deref(), Some("sha256"));
        assert_eq!(merged.threads, Some(8));
        assert_eq!(merged.sort.as_deref(), Some("count"));
        assert_eq!(merged.exclude_dir, Some(vec![".git".to_string()]));

        // CLI flags override config values (`--hash xxh3`, `--no-cache`, `--no-ignore`).
        let mut opts = Options::try_parse_from([
            "deduper",
            "/tmp",
            "--hash",
            "xxh3",
            "--no-cache",
            "--no-ignore",
        ])
        .unwrap();
        apply_config_to_options(&mut opts, &merged).unwrap();

        assert_eq!(opts.hash, Some(HashAlgorithmArg::Xxh3));
        assert!(opts.cache.is_none());
        assert!(!opts.respect_gitignore);
        assert_eq!(opts.threads.map(NonZeroUsize::get), Some(8));
        assert_eq!(opts.sort, Some(SortByArg::Count));
        assert_eq!(opts.exclude_dir, Some(vec![".git".to_string()]));
    }

    #[test]
    fn rejects_conflicting_or_invalid_config_values() {
        let mut opts = Options::try_parse_from(["deduper", "/tmp"]).unwrap();

        let bad_threads = ConfigFile {
            threads: Some(0),
            ..ConfigFile::default()
        };
        assert!(apply_config_to_options(&mut opts, &bad_threads).is_err());

        let bad_hash = ConfigFile {
            hash: Some("md5".to_string()),
            ..ConfigFile::default()
        };
        assert!(apply_config_to_options(&mut opts, &bad_hash).is_err());

        let bad_units = ConfigFile {
            si: Some(true),
            bytes: Some(true),
            ..ConfigFile::default()
        };
        assert!(apply_config_to_options(&mut opts, &bad_units).is_err());

        let bad_verbosity = ConfigFile {
            quiet: Some(true),
            verbose: Some(true),
            ..ConfigFile::default()
        };
        assert!(apply_config_to_options(&mut opts, &bad_verbosity).is_err());
    }
}
