use std::path::Path;

use ignore::WalkBuilder;
use walkdir::{DirEntry, WalkDir};

use crate::config::FileFilter;
use crate::error::{DedupError, DedupResult, ScanWarning};
use crate::events::{NoopObserver, Observer, ScanEvent};
use crate::fs::FileInfo;

/// Recursively walks `root` and collects all regular files matching `criteria`.
/// Fails immediately on traversal or metadata errors.
pub fn find_files(root: &Path, criteria: &FileFilter) -> DedupResult<Vec<FileInfo>> {
    let mut warnings = Vec::new();
    find_files_with_warnings(root, criteria, true, &NoopObserver, &mut warnings)
}

/// Recursively walks `root`, either failing fast (`strict = true`) or recording
/// non-fatal I/O errors into `warnings` while continuing traversal.
/// Errors reading `root` itself (depth 0) are always fatal.
pub(crate) fn find_files_with_warnings(
    root: &Path,
    criteria: &FileFilter,
    strict: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<FileInfo>> {
    if criteria.respect_gitignore {
        walk_with_ignore(root, criteria, strict, observer, warnings)
    } else {
        walk_with_walkdir(root, criteria, strict, observer, warnings)
    }
}

fn walk_with_walkdir(
    root: &Path,
    criteria: &FileFilter,
    strict: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<FileInfo>> {
    let mut walker = WalkDir::new(root)
        .follow_links(criteria.follow_symlinks)
        .same_file_system(criteria.one_file_system);

    if let Some(min_depth) = criteria.min_depth {
        walker = walker.min_depth(min_depth);
    }
    if let Some(max_depth) = criteria.max_depth {
        walker = walker.max_depth(max_depth);
    }

    let mut files = Vec::new();

    for entry in walker
        .into_iter()
        .filter_entry(|entry| should_descend(entry, criteria))
    {
        match entry {
            Ok(entry) => match extract_kept_file_info(entry, criteria) {
                Ok(Some(file)) => {
                    observer.on_event(ScanEvent::ProcessingFile(&file.path));
                    files.push(file);
                }
                Ok(None) => {}
                Err(err) => {
                    if strict {
                        return Err(err);
                    }
                    let warning = ScanWarning::from_error(&err);
                    observer.on_event(ScanEvent::Warning(&warning));
                    warnings.push(warning);
                }
            },
            Err(source) => {
                let is_root_error = source.depth() == 0;
                let err = DedupError::WalkDir {
                    path: source
                        .path()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| root.to_path_buf()),
                    source,
                };
                if strict || is_root_error {
                    return Err(err);
                }
                let warning = ScanWarning::from_error(&err);
                observer.on_event(ScanEvent::Warning(&warning));
                warnings.push(warning);
            }
        }
    }

    Ok(files)
}

fn walk_with_ignore(
    root: &Path,
    criteria: &FileFilter,
    strict: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<FileInfo>> {
    // Ensure nonexistent/inaccessible root is always a fatal error.
    if let Err(source) = std::fs::metadata(root) {
        return Err(DedupError::Metadata {
            path: root.to_path_buf(),
            source,
        });
    }

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(!criteria.include_hidden_files)
        .git_ignore(true)
        .ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false)
        .follow_links(criteria.follow_symlinks)
        .same_file_system(criteria.one_file_system)
        .max_depth(criteria.max_depth);

    let exclude_dirs = criteria.exclude_dirs.clone();
    builder.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            let dir_name = entry.file_name().to_string_lossy();
            return !exclude_dirs.iter().any(|dir| dir == dir_name.as_ref());
        }
        true
    });

    let mut files = Vec::new();
    for entry in builder.build() {
        match entry {
            Ok(entry) => {
                if let Some(min_depth) = criteria.min_depth
                    && entry.depth() < min_depth
                {
                    continue;
                }
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let path = entry.path();
                if !passes_path_filters(path, criteria) {
                    continue;
                }
                let metadata = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(source) => {
                        let err = DedupError::Ignore {
                            path: path.to_path_buf(),
                            source,
                        };
                        if strict {
                            return Err(err);
                        }
                        let warning = ScanWarning::from_error(&err);
                        observer.on_event(ScanEvent::Warning(&warning));
                        warnings.push(warning);
                        continue;
                    }
                };
                if !passes_metadata_filters(&metadata, criteria) {
                    continue;
                }
                match FileInfo::from_metadata(entry.into_path(), &metadata) {
                    Ok(file) => {
                        observer.on_event(ScanEvent::ProcessingFile(&file.path));
                        files.push(file);
                    }
                    Err(err) => {
                        if strict {
                            return Err(err);
                        }
                        let warning = ScanWarning::from_error(&err);
                        observer.on_event(ScanEvent::Warning(&warning));
                        warnings.push(warning);
                    }
                }
            }
            Err(source) => {
                let err = DedupError::Ignore {
                    path: root.to_path_buf(),
                    source,
                };
                if strict {
                    return Err(err);
                }
                let warning = ScanWarning::from_error(&err);
                observer.on_event(ScanEvent::Warning(&warning));
                warnings.push(warning);
            }
        }
    }

    Ok(files)
}

fn should_descend(entry: &DirEntry, criteria: &FileFilter) -> bool {
    if !entry.file_type().is_dir() {
        return true;
    }

    // root should always be descended into, even if hidden
    if entry.depth() == 0 {
        return true;
    }

    if !criteria.include_hidden_files && is_hidden(entry.path()) {
        return false;
    }

    let dir_name = entry.file_name().to_string_lossy();
    !criteria
        .exclude_dirs
        .iter()
        .any(|dir| dir == dir_name.as_ref())
}

/// Filters `entry` and builds [`FileInfo`] from a single `entry.metadata()` call,
/// surfacing metadata errors rather than silently dropping them.
fn extract_kept_file_info(entry: DirEntry, criteria: &FileFilter) -> DedupResult<Option<FileInfo>> {
    match kept_metadata(&entry, criteria)? {
        Some(metadata) => FileInfo::from_metadata(entry.into_path(), &metadata).map(Some),
        None => Ok(None),
    }
}

#[cfg(test)]
fn should_keep(entry: &DirEntry, criteria: &FileFilter) -> bool {
    matches!(kept_metadata(entry, criteria), Ok(Some(_)))
}

fn kept_metadata(
    entry: &DirEntry,
    criteria: &FileFilter,
) -> DedupResult<Option<std::fs::Metadata>> {
    let path = entry.path();

    if !entry.file_type().is_file() {
        return Ok(None);
    }

    if !passes_path_filters(path, criteria) {
        return Ok(None);
    }

    let metadata = entry.metadata().map_err(|source| DedupError::WalkDir {
        path: path.to_path_buf(),
        source,
    })?;

    if !passes_metadata_filters(&metadata, criteria) {
        return Ok(None);
    }

    Ok(Some(metadata))
}

fn passes_path_filters(path: &Path, criteria: &FileFilter) -> bool {
    if !criteria.include_hidden_files && is_hidden(path) {
        return false;
    }

    if !criteria.include_extensions.is_empty() {
        let matches_included = path.extension().is_some_and(|ext| {
            let ext = ext.to_string_lossy();
            criteria
                .include_extensions
                .iter()
                .any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
        });
        if !matches_included {
            return false;
        }
    }

    if path.extension().is_some_and(|ext| {
        let ext = ext.to_string_lossy();
        criteria
            .exclude_extensions
            .iter()
            .any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
    }) {
        return false;
    }

    if !criteria.include_patterns.is_empty()
        && !criteria.include_patterns.iter().any(|p| p.matches(path))
    {
        return false;
    }

    if criteria.exclude_patterns.iter().any(|p| p.matches(path)) {
        return false;
    }

    true
}

fn passes_metadata_filters(metadata: &std::fs::Metadata, criteria: &FileFilter) -> bool {
    let len = metadata.len();

    if !criteria.include_empty_files && len == 0 {
        return false;
    }

    if criteria.max_file_size.is_some_and(|max| len > max.bytes()) {
        return false;
    }

    if criteria.min_file_size.is_some_and(|min| len < min.bytes()) {
        return false;
    }

    if criteria.modified_after.is_some() || criteria.modified_before.is_some() {
        let Ok(modified) = metadata.modified() else {
            return false;
        };
        if criteria
            .modified_after
            .is_some_and(|after| modified < after)
        {
            return false;
        }
        if criteria
            .modified_before
            .is_some_and(|before| modified > before)
        {
            return false;
        }
    }

    true
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use tempfile::tempdir;

    // ---- helpers -------------------------------------------------------

    fn no_filters() -> FileFilter {
        FileFilter::default()
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write test file");
        path
    }

    fn make_dir(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::create_dir(&path).expect("create test dir");
        path
    }

    fn direntry_for(path: &Path) -> DirEntry {
        let parent = path
            .parent()
            .expect("direntry_for needs a path with a parent");
        WalkDir::new(parent)
            .max_depth(1)
            .into_iter()
            .filter_map(Result::ok)
            .find(|entry| entry.path() == path)
            .expect("path should appear as a child of its own parent")
    }

    fn root_entry_for(path: &Path) -> DirEntry {
        WalkDir::new(path)
            .max_depth(0)
            .into_iter()
            .next()
            .expect("path should yield an entry")
            .expect("entry should be readable")
    }

    // ====================================================================
    // 1. is_hidden
    // ====================================================================

    #[test]
    fn dotfile_is_hidden() {
        assert!(is_hidden(Path::new(".bashrc")));
    }

    #[test]
    fn normal_file_is_not_hidden() {
        assert!(!is_hidden(Path::new("bashrc")));
    }

    #[test]
    fn only_the_final_component_is_checked() {
        assert!(!is_hidden(Path::new("/some/.hidden/visible.txt")));
        assert!(is_hidden(Path::new("/some/visible/.hidden_leaf")));
    }

    #[test]
    fn root_path_has_no_file_name_and_is_not_hidden() {
        assert!(!is_hidden(Path::new("/")));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_dotfile_is_still_detected_as_hidden() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let hidden = Path::new(OsStr::from_bytes(b".secret_\xff_file"));
        let visible = Path::new(OsStr::from_bytes(b"visible_\xff_file"));
        assert!(is_hidden(hidden));
        assert!(!is_hidden(visible));
    }

    // ====================================================================
    // 2. should_descend
    // ====================================================================

    #[test]
    fn non_directory_entries_always_descend() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), ".hidden_file", b"x");
        let entry = direntry_for(&file);
        assert!(should_descend(&entry, &no_filters()));
    }

    #[test]
    fn hidden_directory_is_skipped_by_default() {
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".git");
        let entry = direntry_for(&hidden);
        assert!(!should_descend(&entry, &no_filters()));
    }

    #[test]
    fn hidden_directory_is_kept_with_include_hidden_files() {
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".git");
        let entry = direntry_for(&hidden);
        let filter = FileFilter {
            include_hidden_files: true,
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn excluded_directory_name_is_skipped() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "node_modules");
        let entry = direntry_for(&target);
        let filter = FileFilter {
            exclude_dirs: vec!["node_modules".to_string()],
            ..no_filters()
        };
        assert!(!should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_matches_whole_name_only() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "mytargetdir");
        let entry = direntry_for(&target);
        let filter = FileFilter {
            exclude_dirs: vec!["target".to_string()],
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_matching_is_case_sensitive() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "node_modules");
        let entry = direntry_for(&target);
        let filter = FileFilter {
            exclude_dirs: vec!["Node_Modules".to_string()],
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_applies_even_when_hidden_files_are_included() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), ".target");
        let entry = direntry_for(&target);
        let filter = FileFilter {
            include_hidden_files: true,
            exclude_dirs: vec![".target".to_string()],
            ..no_filters()
        };
        assert!(!should_descend(&entry, &filter));
    }

    #[test]
    fn non_excluded_non_hidden_directory_descends() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "src");
        let entry = direntry_for(&target);
        assert!(should_descend(&entry, &no_filters()));
    }

    #[test]
    fn empty_exclude_dirs_list_excludes_nothing() {
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "anything");
        let entry = direntry_for(&target);
        let filter = FileFilter {
            exclude_dirs: vec![],
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn hidden_directory_is_always_descended_into_when_it_is_the_scan_root() {
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".git");
        let entry = root_entry_for(&hidden);
        assert!(should_descend(&entry, &no_filters()));
    }

    // ====================================================================
    // 3. should_keep
    // ====================================================================

    #[test]
    fn plain_file_is_kept() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "readme.txt", b"hello");
        let entry = direntry_for(&file);
        assert!(should_keep(&entry, &no_filters()));
    }

    #[test]
    fn directories_are_never_kept() {
        let dir = tempdir().unwrap();
        let sub = make_dir(dir.path(), "sub");
        let entry = direntry_for(&sub);
        assert!(!should_keep(&entry, &no_filters()));
    }

    #[test]
    fn hidden_file_is_dropped_by_default() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), ".env", b"secret=1");
        let entry = direntry_for(&file);
        assert!(!should_keep(&entry, &no_filters()));
    }

    #[test]
    fn hidden_file_is_kept_with_include_hidden_files() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), ".env", b"secret=1");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            include_hidden_files: true,
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn dotfile_with_a_second_dot_still_has_an_extension() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), ".config.bak", b"x");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            include_hidden_files: true,
            exclude_extensions: vec!["bak".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn file_with_excluded_extension_is_dropped() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "video.mp4", b"binary");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["mp4".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn excluded_extension_with_leading_dot_is_dropped() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "video.mp4", b"binary");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec![" .MP4 ".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn file_with_non_excluded_extension_is_kept() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "notes.txt", b"binary");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["mp4".to_string()],
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn exclude_list_membership_checks_the_whole_list_not_just_the_first_item() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "video.mov", b"x");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["mp4".to_string(), "iso".to_string(), "mov".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn empty_exclude_extensions_list_excludes_nothing() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "anything.xyz", b"x");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec![],
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn extensionless_file_is_kept_with_no_exclusions() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "Makefile", b"all:\n\techo hi");
        let entry = direntry_for(&file);
        assert!(should_keep(&entry, &no_filters()));
    }

    #[test]
    fn extensionless_file_is_kept_even_with_exclusions_configured() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "LICENSE", b"MIT");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["log".to_string(), "tmp".to_string()],
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn extension_exclusion_is_case_insensitive_for_the_files_extension() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "IMAGE.JPG", b"binary");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["jpg".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn extension_exclusion_is_case_insensitive_for_the_configured_list() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "image.jpg", b"binary");
        let entry = direntry_for(&file);
        let filter = FileFilter {
            exclude_extensions: vec!["JPG".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn only_the_final_extension_component_is_matched() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "archive.tar.gz", b"binary");
        let entry = direntry_for(&file);

        let filter_gz = FileFilter {
            exclude_extensions: vec!["gz".to_string()],
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter_gz));

        let filter_tar = FileFilter {
            exclude_extensions: vec!["tar".to_string()],
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter_tar));
    }

    #[test]
    fn file_exactly_at_max_size_is_kept() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "exact.bin", &vec![0u8; 1024]);
        let entry = direntry_for(&file);
        let filter = FileFilter {
            max_file_size: Some("1024b".parse().unwrap()),
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn file_one_byte_over_max_size_is_dropped() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "over.bin", &vec![0u8; 1025]);
        let entry = direntry_for(&file);
        let filter = FileFilter {
            max_file_size: Some("1024b".parse().unwrap()),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn file_exactly_at_min_size_is_kept() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "exact.bin", &vec![0u8; 1024]);
        let entry = direntry_for(&file);
        let filter = FileFilter {
            min_file_size: Some("1024b".parse().unwrap()),
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn file_one_byte_under_min_size_is_dropped() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "under.bin", &vec![0u8; 1023]);
        let entry = direntry_for(&file);
        let filter = FileFilter {
            min_file_size: Some("1024b".parse().unwrap()),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn unreadable_metadata_is_treated_as_excluded() {
        // Removing the file after acquiring its DirEntry forces entry.metadata()
        // to fail with NotFound on Unix (unlike chmod 000 on a file, which still
        // permits stat()).
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "vanished.bin", b"secret");
        let entry = direntry_for(&file);
        std::fs::remove_file(&file).unwrap();

        assert!(!should_keep(&entry, &no_filters()));
    }

    #[cfg(unix)]
    #[test]
    fn named_pipes_are_excluded_before_they_would_ever_be_opened() {
        use std::ffi::CString;
        use std::os::raw::{c_char, c_int};

        unsafe extern "C" {
            fn mkfifo(path: *const c_char, mode: u32) -> c_int;
        }

        let dir = tempdir().unwrap();
        let fifo_path = dir.path().join("a_pipe");
        let c_path = CString::new(fifo_path.to_str().unwrap()).unwrap();
        let result = unsafe { mkfifo(c_path.as_ptr(), 0o644) };
        assert_eq!(result, 0, "mkfifo(2) failed unexpectedly");

        let entry = direntry_for(&fifo_path);
        assert!(!should_keep(&entry, &no_filters()));
    }
}
