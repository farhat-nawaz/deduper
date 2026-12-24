use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use walkdir::{DirEntry, WalkDir};

use crate::{
    cli::{FileSize, Options},
    error::{DedupError, DedupResult},
};

pub fn find_files(root: &Path, criteria: FileFilter) -> DedupResult<Vec<FileInfo>> {
    WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| should_descend(entry, &criteria))
        .filter(|entry| match entry {
            Ok(entry) => should_keep(entry, &criteria),
            Err(_) => true,
        })
        .map(|entry| {
            entry.map_err(|source| DedupError::WalkDir {
                path: source
                    .path()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| root.to_path_buf()),
                source,
            })
        })
        .map(|entry| FileInfo::try_from(entry?.into_path()))
        .collect::<Result<Vec<_>, _>>()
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

    dbg!(&entry);

    !criteria
        .exclude_dirs
        .is_some_and(|dirs| dirs.contains(&entry.file_name().to_string_lossy().to_string()))
}

fn should_keep(entry: &DirEntry, criteria: &FileFilter) -> bool {
    let path = entry.path();

    if !entry.file_type().is_file() {
        return false;
    }

    if !criteria.include_hidden_files && is_hidden(path) {
        return false;
    }

    // TODO: handle error case properly to maybe terminate scanning
    let Ok(metadata) = entry.metadata() else {
        return false;
    };

    if criteria
        .max_file_size
        .is_some_and(|max| metadata.len() > max.bytes())
    {
        return false;
    }

    if criteria
        .min_file_size
        .is_some_and(|min| metadata.len() < min.bytes())
    {
        return false;
    }

    !path.extension().is_some_and(|ext| {
        criteria.exclude_extensions.is_some_and(|extensions| {
            extensions
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&ext.to_string_lossy()))
        })
    })
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

pub(crate) struct FileFilter<'a> {
    exclude_extensions: Option<&'a [String]>,
    exclude_dirs: Option<&'a [String]>,
    include_hidden_files: bool,
    max_file_size: Option<FileSize>,
    min_file_size: Option<FileSize>,
}

impl<'a> From<&'a Options> for FileFilter<'a> {
    fn from(value: &'a Options) -> Self {
        Self {
            exclude_extensions: value.exclude_ext.as_deref(),
            exclude_dirs: value.exclude_dir.as_deref(),
            include_hidden_files: value.include_hidden_files,
            max_file_size: value.max_file_size,
            min_file_size: value.min_file_size,
        }
    }
}

#[derive(Debug, Ord, PartialEq, PartialOrd, Eq)]
pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub identity: FileIdentity,
}

impl TryFrom<PathBuf> for FileInfo {
    type Error = DedupError;
    fn try_from(value: PathBuf) -> Result<Self, Self::Error> {
        let error = |source| DedupError::Metadata {
            path: value.clone(),
            source,
        };
        let metadata = std::fs::metadata(&value).map_err(error)?;
        let modified = metadata.modified().map_err(error)?;

        Ok(FileInfo {
            path: value,
            size: metadata.len(),
            modified,
            identity: FileIdentity {
                dev: metadata.dev(),
                ino: metadata.ino(),
            },
        })
    }
}

#[derive(Debug, Ord, Eq, PartialEq, PartialOrd)]
pub(crate) struct FileIdentity {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::KeepPolicy;
    use tempfile::tempdir;

    // ---- helpers -------------------------------------------------------

    fn no_filters<'a>() -> FileFilter<'a> {
        FileFilter {
            exclude_extensions: None,
            exclude_dirs: None,
            include_hidden_files: false,
            max_file_size: None,
            min_file_size: None,
        }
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

    /// Gets the `DirEntry` for `path` as it would actually appear during a
    /// real recursive walk -- i.e., at a depth greater than zero, found by
    /// walking from its parent. Use this for should_descend/should_keep
    /// tests exercising ordinary (non-root) filtering logic.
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

    /// Gets the `DirEntry` for `path` as the ROOT of its own walk (depth 0).
    /// Only use this to test should_descend's root-is-always-scanned
    /// exemption specifically -- everything else should use direntry_for.
    fn root_entry_for(path: &Path) -> DirEntry {
        WalkDir::new(path)
            .max_depth(0)
            .into_iter()
            .next()
            .expect("path should yield an entry")
            .expect("entry should be readable")
    }

    fn sorted_paths(files: Vec<FileInfo>) -> Vec<PathBuf> {
        let mut paths: Vec<_> = files.into_iter().map(|f| f.path).collect();
        paths.sort();
        paths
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
        // A hidden ancestor doesn't make the leaf itself "hidden" -- that's
        // should_descend's job during the walk, not is_hidden's.
        assert!(!is_hidden(Path::new("/some/.hidden/visible.txt")));
        assert!(is_hidden(Path::new("/some/visible/.hidden_leaf")));
    }

    #[test]
    fn root_path_has_no_file_name_and_is_not_hidden() {
        assert!(!is_hidden(Path::new("/")));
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
        let entry = direntry_for(&dir.path());
        dbg!(&entry);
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
        let excluded = vec!["node_modules".to_string()];
        let filter = FileFilter {
            exclude_dirs: Some(&excluded),
            ..no_filters()
        };
        dbg!(&entry);
        assert!(!should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_matches_whole_name_only() {
        // "mytargetdir" must NOT match an exclude list of "target" -- this
        // is exact component equality, not a substring/prefix match.
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "mytargetdir");
        let entry = direntry_for(&target);
        let excluded = vec!["target".to_string()];
        let filter = FileFilter {
            exclude_dirs: Some(&excluded),
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_matching_is_case_sensitive() {
        // Unlike extension matching (which at least tries to case-fold
        // one side), directory-name exclusion is a raw string compare
        // with no normalization at all: "Node_Modules" in the exclude
        // list will NOT match an actual "node_modules" directory.
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), "node_modules");
        let entry = direntry_for(&target);
        let excluded = vec!["Node_Modules".to_string()];
        let filter = FileFilter {
            exclude_dirs: Some(&excluded),
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
    }

    #[test]
    fn exclude_dirs_applies_even_when_hidden_files_are_included() {
        // include_hidden_files lifts the hidden check specifically -- it
        // isn't a blanket override that also disables exclude_dirs.
        let dir = tempdir().unwrap();
        let target = make_dir(dir.path(), ".target");
        let entry = direntry_for(&target);
        let excluded = vec![".target".to_string()];
        let filter = FileFilter {
            include_hidden_files: true,
            exclude_dirs: Some(&excluded),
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
        let empty: Vec<String> = vec![];
        let filter = FileFilter {
            exclude_dirs: Some(&empty),
            ..no_filters()
        };
        assert!(should_descend(&entry, &filter));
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
        // Path::extension()'s special-casing of leading dots only kicks
        // in when there's no OTHER dot in the name. ".gitignore" has no
        // extension, but ".config.bak" does ("bak") -- worth knowing
        // since it interacts with the exclusion check below.
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), ".config.bak", b"x");
        let entry = direntry_for(&file);
        let excluded = vec!["bak".to_string()];
        let filter = FileFilter {
            include_hidden_files: true, // otherwise the hidden check wins first
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn file_with_excluded_extension_is_dropped() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "video.mp4", b"binary");
        let entry = direntry_for(&file);
        let excluded = vec!["mp4".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn file_with_non_excluded_extension_is_kept() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "notes.txt", b"binary");
        let entry = direntry_for(&file);
        let excluded = vec!["mp4".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn exclude_list_membership_checks_the_whole_list_not_just_the_first_item() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "video.mov", b"x");
        let entry = direntry_for(&file);
        let excluded = vec!["mp4".to_string(), "iso".to_string(), "mov".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn empty_exclude_extensions_list_excludes_nothing() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "anything.xyz", b"x");
        let entry = direntry_for(&file);
        let empty: Vec<String> = vec![];
        let filter = FileFilter {
            exclude_extensions: Some(&empty),
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn extensionless_file_is_kept_with_no_exclusions() {
        // ⚠️ CURRENTLY FAILS. `Makefile` has no extension, and with zero
        // --exclude-ext flags there's nothing it could possibly match, so
        // it must be kept. `.is_none_or(...)` treats "no extension" as if
        // the exclusion predicate were satisfied, so every extensionless
        // file is silently dropped, even with no --exclude-ext at all.
        // Fix: `.is_some_and(...)` instead of `.is_none_or(...)`.
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "Makefile", b"all:\n\techo hi");
        let entry = direntry_for(&file);
        assert!(should_keep(&entry, &no_filters()));
    }

    #[test]
    fn extensionless_file_is_kept_even_with_exclusions_configured() {
        // ⚠️ CURRENTLY FAILS. Same bug: a file with no extension can't
        // match any extension in the exclude list, no matter what's in it.
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "LICENSE", b"MIT");
        let entry = direntry_for(&file);
        let excluded = vec!["log".to_string(), "tmp".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(should_keep(&entry, &filter));
    }

    #[test]
    fn extension_exclusion_is_case_insensitive_for_the_files_extension() {
        // "IMAGE.JPG" against an exclude list of "jpg" -- this direction
        // already works, since the file's own extension is lowercased
        // before comparing.
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "IMAGE.JPG", b"binary");
        let entry = direntry_for(&file);
        let excluded = vec!["jpg".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn extension_exclusion_is_case_insensitive_for_the_configured_list() {
        // ⚠️ CURRENTLY FAILS. Mirror image: "image.jpg" against "JPG" in
        // the exclude list. Only the file's own extension gets
        // `.to_lowercase()`'d -- the user-supplied list is compared
        // as-is, so "jpg" != "JPG" and the file slips through. Fix:
        // `extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext.to_string_lossy()))`.
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "image.jpg", b"binary");
        let entry = direntry_for(&file);
        let excluded = vec!["JPG".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&excluded),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter));
    }

    #[test]
    fn only_the_final_extension_component_is_matched() {
        // Path::extension() only returns the last dot-delimited segment,
        // so "archive.tar.gz" is excluded by "gz", NOT by "tar".
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "archive.tar.gz", b"binary");
        let entry = direntry_for(&file);

        let excludes_gz = vec!["gz".to_string()];
        let filter_gz = FileFilter {
            exclude_extensions: Some(&excludes_gz),
            ..no_filters()
        };
        assert!(!should_keep(&entry, &filter_gz));

        let excludes_tar = vec!["tar".to_string()];
        let filter_tar = FileFilter {
            exclude_extensions: Some(&excludes_tar),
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

    #[cfg(unix)]
    #[test]
    fn unreadable_metadata_is_treated_as_excluded() {
        // Documents current behavior against the TODO already in the
        // source ("handle error case properly to maybe terminate
        // scanning"): a file whose metadata can't be read is silently
        // dropped rather than surfaced as an error.
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "locked.bin", b"secret");
        let entry = direntry_for(&file);

        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&file, perms).unwrap();

        let result = should_keep(&entry, &no_filters());

        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&file, perms).unwrap();

        // Skip/ignore this assertion if your CI runs tests as root.
        assert!(!result);
    }

    #[cfg(unix)]
    #[test]
    fn named_pipes_are_excluded_before_they_would_ever_be_opened() {
        // Answers the concern raised in fingerprint.rs's own comments:
        // opening a FIFO with File::open blocks until a writer connects,
        // so anything that reaches fingerprint_file with one would hang.
        // should_keep's `entry.file_type().is_file()` check filters a
        // FIFO out right here -- before find_files could ever return it
        // -- so that hang can't happen via the normal scanning path.
        //
        // Uses a raw FFI declaration instead of pulling in `libc`/`nix`
        // as a dependency just for this one test; swap it for `libc`
        // freely if that's already a dependency elsewhere for you.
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

    // ====================================================================
    // 4. find_files (integration)
    // ====================================================================

    #[test]
    fn empty_directory_yields_no_files() {
        let dir = tempdir().unwrap();
        let result = find_files(dir.path(), no_filters()).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn flat_directory_finds_all_files() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "a.txt", b"a");
        write_file(dir.path(), "b.txt", b"b");
        write_file(dir.path(), "c.txt", b"c");

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn nested_directories_are_recursed_into() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "root.txt", b"r");
        let sub = make_dir(dir.path(), "sub");
        write_file(&sub, "nested.txt", b"n");
        let subsub = make_dir(&sub, "deeper");
        write_file(&subsub, "deepest.txt", b"d");

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn hidden_files_excluded_by_default_included_with_flag() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "visible.txt", b"v");
        write_file(dir.path(), ".hidden.txt", b"h");

        let default = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(sorted_paths(default), vec![dir.path().join("visible.txt")]);

        let filter = FileFilter {
            include_hidden_files: true,
            ..no_filters()
        };
        let with_hidden = find_files(dir.path(), filter).unwrap();
        assert_eq!(with_hidden.len(), 2);
    }

    #[test]
    fn hidden_directory_contents_are_entirely_invisible_by_default() {
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".cache");
        write_file(&hidden, "not_itself_hidden.txt", b"x");
        write_file(dir.path(), "visible.txt", b"v");

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(sorted_paths(result), vec![dir.path().join("visible.txt")]);

        let filter = FileFilter {
            include_hidden_files: true,
            ..no_filters()
        };
        let with_hidden = find_files(dir.path(), filter).unwrap();
        assert_eq!(with_hidden.len(), 2);
    }

    #[test]
    fn hidden_pruning_stops_recursion_at_the_first_hidden_ancestor() {
        // Two levels deep -- confirms WalkDir never even enumerates
        // ".hidden/nested", not just that the results get filtered out
        // after the fact.
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".hidden");
        let nested = make_dir(&hidden, "nested");
        write_file(&nested, "deep.txt", b"x");
        write_file(dir.path(), "visible.txt", b"v");

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(sorted_paths(result), vec![dir.path().join("visible.txt")]);
    }

    #[test]
    fn excluded_directory_name_prunes_the_whole_subtree_at_any_depth() {
        let dir = tempdir().unwrap();
        let sub = make_dir(dir.path(), "sub");
        let node_modules = make_dir(&sub, "node_modules");
        write_file(&node_modules, "package.js", b"x");
        write_file(&sub, "keep_me.txt", b"k");

        let excluded = vec!["node_modules".to_string()];
        let filter = FileFilter {
            exclude_dirs: Some(&excluded),
            ..no_filters()
        };
        let result = find_files(dir.path(), filter).unwrap();
        assert_eq!(sorted_paths(result), vec![sub.join("keep_me.txt")]);
    }

    #[test]
    fn size_filters_apply_across_the_whole_tree() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "tiny.bin", &vec![0u8; 10]);
        write_file(dir.path(), "medium.bin", &vec![0u8; 1000]);
        write_file(dir.path(), "huge.bin", &vec![0u8; 10_000]);

        let filter = FileFilter {
            min_file_size: Some("100b".parse().unwrap()),
            max_file_size: Some("5000b".parse().unwrap()),
            ..no_filters()
        };
        let result = find_files(dir.path(), filter).unwrap();
        assert_eq!(sorted_paths(result), vec![dir.path().join("medium.bin")]);
    }

    #[test]
    fn all_filters_combine_with_and_semantics() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "keep.txt", &vec![0u8; 500]); // survives everything
        write_file(dir.path(), "skip.log", &vec![0u8; 500]); // wrong extension
        write_file(dir.path(), "toobig.txt", &vec![0u8; 5000]); // too big
        write_file(dir.path(), "toosmall.txt", &vec![0u8; 5]); // too small
        write_file(dir.path(), ".hidden.txt", &vec![0u8; 500]); // hidden
        let excluded_dir = make_dir(dir.path(), "vendor");
        write_file(&excluded_dir, "also_keep_shaped.txt", &vec![0u8; 500]); // excluded dir

        let exts = vec!["log".to_string()];
        let dirs = vec!["vendor".to_string()];
        let filter = FileFilter {
            exclude_extensions: Some(&exts),
            exclude_dirs: Some(&dirs),
            include_hidden_files: false,
            min_file_size: Some("100b".parse().unwrap()),
            max_file_size: Some("1000b".parse().unwrap()),
        };

        let result = find_files(dir.path(), filter).unwrap();
        dbg!(&result);
        assert_eq!(sorted_paths(result), vec![dir.path().join("keep.txt")]);
    }

    #[test]
    fn root_that_is_a_single_file_is_handled() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "lonely.txt", b"solo");
        let result = find_files(&file, no_filters()).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, file);
    }

    #[test]
    fn nonexistent_root_is_a_walkdir_error() {
        let missing = PathBuf::from("/definitely/does/not/exist/xyz");
        let result = find_files(&missing, no_filters());
        assert!(matches!(result, Err(DedupError::WalkDir { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subdirectory_surfaces_as_a_walkdir_error() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let locked = make_dir(dir.path(), "locked");
        write_file(&locked, "inside.txt", b"x");

        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&locked, perms).unwrap();

        let result = find_files(dir.path(), no_filters());

        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&locked, perms).unwrap();

        // Skip/ignore this assertion if your CI runs tests as root.
        assert!(matches!(result, Err(DedupError::WalkDir { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_files_are_invisible_to_the_scanner() {
        // Matches `// TODO: Symlinks -- --follow-symlinks` in main.rs.
        let dir = tempdir().unwrap();
        let target = write_file(dir.path(), "target.txt", b"content");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(sorted_paths(result), vec![target]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_not_descended_into() {
        let dir = tempdir().unwrap();
        let real_dir = make_dir(dir.path(), "real");
        write_file(&real_dir, "inside.txt", b"x");
        let link = dir.path().join("link_to_real");
        std::os::unix::fs::symlink(&real_dir, &link).unwrap();

        let result = find_files(dir.path(), no_filters()).unwrap();
        assert_eq!(sorted_paths(result), vec![real_dir.join("inside.txt")]);
    }

    // ====================================================================
    // 5. FileFilter::from(&Options)
    // ====================================================================

    #[test]
    fn file_filter_from_options_maps_every_field() {
        let exclude_ext = vec!["log".to_string()];
        let exclude_dir = vec!["target".to_string()];
        let options = Options {
            root_dir: PathBuf::from("/wherever"),
            delete: false,
            include_hidden_files: true,
            keep: KeepPolicy::Newest,
            exclude_ext: Some(exclude_ext.clone()),
            exclude_dir: Some(exclude_dir.clone()),
            max_file_size: Some("10mb".parse().unwrap()),
            min_file_size: Some("1kb".parse().unwrap()),
        };

        let filter: FileFilter = (&options).into();

        assert!(filter.include_hidden_files);
        assert_eq!(filter.exclude_extensions, Some(exclude_ext.as_slice()));
        assert_eq!(filter.exclude_dirs, Some(exclude_dir.as_slice()));
        assert_eq!(filter.max_file_size.unwrap().bytes(), 10 * 1_048_576);
        assert_eq!(filter.min_file_size.unwrap().bytes(), 1024);
    }

    #[test]
    fn file_filter_from_options_with_no_optional_filters() {
        let options = Options {
            root_dir: PathBuf::from("/wherever"),
            delete: false,
            include_hidden_files: false,
            keep: KeepPolicy::Newest,
            exclude_ext: None,
            exclude_dir: None,
            max_file_size: None,
            min_file_size: None,
        };

        let filter: FileFilter = (&options).into();

        assert!(!filter.include_hidden_files);
        assert!(filter.exclude_extensions.is_none());
        assert!(filter.exclude_dirs.is_none());
        assert!(filter.max_file_size.is_none());
        assert!(filter.min_file_size.is_none());
    }

    // ====================================================================
    // 6. FileInfo::try_from
    // ====================================================================

    #[test]
    fn try_from_populates_expected_fields() {
        let dir = tempdir().unwrap();
        let path = write_file(dir.path(), "info.bin", b"hello world");
        let info = FileInfo::try_from(path.clone()).unwrap();
        assert_eq!(info.path, path);
        assert_eq!(info.size, 11);
    }

    #[test]
    fn try_from_nonexistent_path_is_a_metadata_error() {
        let missing = PathBuf::from("/definitely/does/not/exist/abc.bin");
        let result = FileInfo::try_from(missing);
        assert!(matches!(result, Err(DedupError::Metadata { .. })));
    }

    #[test]
    fn try_from_succeeds_for_directories_too() {
        let dir = tempdir().unwrap();
        let sub = make_dir(dir.path(), "a_directory");
        assert!(FileInfo::try_from(sub).is_ok());
    }

    // ====================================================================
    // 7. FileInfo equality, identity, and ordering
    // ====================================================================

    #[test]
    fn two_lookups_of_the_same_path_are_equal() {
        let dir = tempdir().unwrap();
        let path = write_file(dir.path(), "stable.bin", b"content");
        let a = FileInfo::try_from(path.clone()).unwrap();
        let b = FileInfo::try_from(path).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn identical_content_in_different_files_is_not_equal() {
        // FileInfo equality is structural (path/size/mtime/identity), not
        // content-based -- that distinction belongs to Fingerprint/hash
        // comparisons elsewhere, not to FileInfo.
        let dir = tempdir().unwrap();
        let a = FileInfo::try_from(write_file(dir.path(), "a.bin", b"same")).unwrap();
        let b = FileInfo::try_from(write_file(dir.path(), "b.bin", b"same")).unwrap();
        assert_ne!(a, b);
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_files_share_the_same_identity() {
        // Two paths, one inode: hard links are exactly the case
        // FileIdentity (dev+ino) exists to catch, distinct from full
        // FileInfo equality (which also compares `path`, so it still
        // reports these as "different").
        let dir = tempdir().unwrap();
        let original = write_file(dir.path(), "original.bin", b"shared content");
        let link = dir.path().join("hardlink.bin");
        std::fs::hard_link(&original, &link).unwrap();

        let info_a = FileInfo::try_from(original.clone()).unwrap();
        let info_b = FileInfo::try_from(link.clone()).unwrap();

        assert_ne!(info_a.path, info_b.path);
        assert_eq!(
            info_a.identity, info_b.identity,
            "hard links share the same inode, so identity must match"
        );
        assert_ne!(
            info_a, info_b,
            "full FileInfo equality still differs because `path` differs"
        );
    }

    #[test]
    fn file_info_ord_sorts_primarily_by_path() {
        // FileInfo's derived Ord compares fields in declaration order:
        // path first, so sorting a Vec<FileInfo> sorts by path as long as
        // paths are distinct (always true in practice).
        let dir = tempdir().unwrap();
        let z = FileInfo::try_from(write_file(dir.path(), "z.bin", b"1")).unwrap();
        let a = FileInfo::try_from(write_file(dir.path(), "a.bin", b"22")).unwrap();
        let m = FileInfo::try_from(write_file(dir.path(), "m.bin", b"333")).unwrap();

        let mut files = vec![z, a, m];
        files.sort();

        let names: Vec<_> = files.iter().map(|f| f.path.file_name().unwrap()).collect();
        assert_eq!(names, vec!["a.bin", "m.bin", "z.bin"]);
    }

    #[test]
    fn hidden_directory_is_always_descended_into_when_it_is_the_scan_root() {
        // The exemption is specifically for depth 0 -- the literal root the
        // caller pointed at -- not "any hidden directory encountered
        // anywhere." This is also why every find_files(dir.path(), ...) test
        // in this suite works at all: tempfile gives tempdirs a dot-prefixed
        // name by default, so the scan root is "hidden" in every one of them.
        let dir = tempdir().unwrap();
        let hidden = make_dir(dir.path(), ".git");
        let entry = root_entry_for(&hidden);
        assert!(should_descend(&entry, &no_filters()));
    }
}
