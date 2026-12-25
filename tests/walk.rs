use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deduper::PathPattern;
use deduper::config::FileFilter;
use deduper::error::DedupError;
use deduper::fs::FileInfo;
use deduper::fs::ops::{file_identity_is_preserved, remove_verified_file};
use deduper::fs::walk::find_files;
use tempfile::tempdir;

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

fn sorted_paths(files: Vec<FileInfo>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = files.into_iter().map(|f| f.path).collect();
    paths.sort();
    paths
}

// ====================================================================
// 1. find_files
// ====================================================================

#[test]
fn empty_directory_yields_no_files() {
    let dir = tempdir().unwrap();
    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert!(result.is_empty());
}

#[test]
fn flat_directory_finds_all_files() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"a");
    write_file(dir.path(), "b.txt", b"b");
    write_file(dir.path(), "c.txt", b"c");

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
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

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(result.len(), 3);
}

#[test]
fn hidden_files_excluded_by_default_included_with_flag() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "visible.txt", b"v");
    write_file(dir.path(), ".hidden.txt", b"h");

    let default = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(sorted_paths(default), vec![dir.path().join("visible.txt")]);

    let filter = FileFilter {
        include_hidden_files: true,
        ..FileFilter::default()
    };
    let with_hidden = find_files(dir.path(), &filter).unwrap();
    assert_eq!(with_hidden.len(), 2);
}

#[test]
fn hidden_directory_contents_are_entirely_invisible_by_default() {
    let dir = tempdir().unwrap();
    let hidden = make_dir(dir.path(), ".cache");
    write_file(&hidden, "not_itself_hidden.txt", b"x");
    write_file(dir.path(), "visible.txt", b"v");

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(sorted_paths(result), vec![dir.path().join("visible.txt")]);

    let filter = FileFilter {
        include_hidden_files: true,
        ..FileFilter::default()
    };
    let with_hidden = find_files(dir.path(), &filter).unwrap();
    assert_eq!(with_hidden.len(), 2);
}

#[test]
fn hidden_pruning_stops_recursion_at_the_first_hidden_ancestor() {
    let dir = tempdir().unwrap();
    let hidden = make_dir(dir.path(), ".hidden");
    let nested = make_dir(&hidden, "nested");
    write_file(&nested, "deep.txt", b"x");
    write_file(dir.path(), "visible.txt", b"v");

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(sorted_paths(result), vec![dir.path().join("visible.txt")]);
}

#[test]
fn excluded_directory_name_prunes_the_whole_subtree_at_any_depth() {
    let dir = tempdir().unwrap();
    let sub = make_dir(dir.path(), "sub");
    let node_modules = make_dir(&sub, "node_modules");
    write_file(&node_modules, "package.js", b"x");
    write_file(&sub, "keep_me.txt", b"k");

    let filter = FileFilter {
        exclude_dirs: vec!["node_modules".to_string()],
        ..FileFilter::default()
    };
    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![sub.join("keep_me.txt")]);
}

#[test]
fn size_filters_apply_across_the_whole_tree() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "tiny.bin", &[0u8; 10]);
    write_file(dir.path(), "medium.bin", &vec![0u8; 1000]);
    write_file(dir.path(), "huge.bin", &vec![0u8; 10_000]);

    let filter = FileFilter {
        min_file_size: Some("100b".parse().unwrap()),
        max_file_size: Some("5000b".parse().unwrap()),
        ..FileFilter::default()
    };
    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![dir.path().join("medium.bin")]);
}

#[test]
fn all_filters_combine_with_and_semantics() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "keep.txt", &vec![0u8; 500]);
    write_file(dir.path(), "skip.log", &vec![0u8; 500]);
    write_file(dir.path(), "toobig.txt", &vec![0u8; 5000]);
    write_file(dir.path(), "toosmall.txt", &[0u8; 5]);
    write_file(dir.path(), ".hidden.txt", &vec![0u8; 500]);
    let excluded_dir = make_dir(dir.path(), "vendor");
    write_file(&excluded_dir, "also_keep_shaped.txt", &vec![0u8; 500]);

    let filter = FileFilter {
        exclude_extensions: vec!["log".to_string()],
        exclude_dirs: vec!["vendor".to_string()],
        include_hidden_files: false,
        include_empty_files: false,
        min_file_size: Some("100b".parse().unwrap()),
        max_file_size: Some("1000b".parse().unwrap()),
        ..FileFilter::default()
    };

    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![dir.path().join("keep.txt")]);
}

#[test]
fn root_that_is_a_single_file_is_handled() {
    let dir = tempdir().unwrap();
    let file = write_file(dir.path(), "lonely.txt", b"solo");
    let result = find_files(&file, &FileFilter::default()).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].path, file);
}

#[test]
fn nonexistent_root_is_a_walkdir_error() {
    let missing = PathBuf::from("/definitely/does/not/exist/xyz");
    let result = find_files(&missing, &FileFilter::default());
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

    let result = find_files(dir.path(), &FileFilter::default());

    let mut perms = std::fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&locked, perms).unwrap();

    assert!(matches!(result, Err(DedupError::WalkDir { .. })));
}

#[cfg(unix)]
#[test]
fn symlinked_files_are_invisible_to_the_scanner() {
    let dir = tempdir().unwrap();
    let target = write_file(dir.path(), "target.txt", b"content");
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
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

    let result = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(sorted_paths(result), vec![real_dir.join("inside.txt")]);
}

// ====================================================================
// 2. FileInfo & FileIdentity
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
    let dir = tempdir().unwrap();
    let a = FileInfo::try_from(write_file(dir.path(), "a.bin", b"same")).unwrap();
    let b = FileInfo::try_from(write_file(dir.path(), "b.bin", b"same")).unwrap();
    assert_ne!(a, b);
}

#[cfg(unix)]
#[test]
fn hard_linked_files_share_the_same_identity() {
    let dir = tempdir().unwrap();
    let original = write_file(dir.path(), "original.bin", b"shared content");
    let link = dir.path().join("hardlink.bin");
    std::fs::hard_link(&original, &link).unwrap();

    let info_a = FileInfo::try_from(original).unwrap();
    let info_b = FileInfo::try_from(link).unwrap();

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
    let dir = tempdir().unwrap();
    let z = FileInfo::try_from(write_file(dir.path(), "z.bin", b"1")).unwrap();
    let a = FileInfo::try_from(write_file(dir.path(), "a.bin", b"22")).unwrap();
    let m = FileInfo::try_from(write_file(dir.path(), "m.bin", b"333")).unwrap();

    let mut files = [z, a, m];
    files.sort();

    let names: Vec<_> = files.iter().map(|f| f.path.file_name().unwrap()).collect();
    assert_eq!(names, vec!["a.bin", "m.bin", "z.bin"]);
}

// ====================================================================
// 3. Verified filesystem ops
// ====================================================================

#[test]
fn unchanged_file_preserves_identity() {
    let dir = tempdir().unwrap();
    let path = write_file(dir.path(), "stable.bin", b"hello");
    let info = FileInfo::try_from(path).unwrap();

    assert!(file_identity_is_preserved(&info));
}

#[test]
fn modified_file_fails_identity_check() {
    let dir = tempdir().unwrap();
    let path = write_file(dir.path(), "mutated.bin", b"before");
    let info = FileInfo::try_from(path.clone()).unwrap();

    std::fs::write(&path, b"after_longer_content").unwrap();

    assert!(!file_identity_is_preserved(&info));
    assert!(matches!(
        remove_verified_file(&info),
        Err(DedupError::IdentityChanged { .. })
    ));
    assert!(path.exists(), "modified file must not be removed");
}

#[test]
fn remove_verified_file_deletes_unchanged_file() {
    let dir = tempdir().unwrap();
    let path = write_file(dir.path(), "deleteme.bin", b"bye");
    let info = FileInfo::try_from(path.clone()).unwrap();

    remove_verified_file(&info).unwrap();
    assert!(!path.exists());
}

#[test]
fn empty_files_are_skipped_by_default_and_included_with_flag() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "empty.txt", b"");
    let non_empty = write_file(dir.path(), "non_empty.txt", b"x");

    let default = find_files(dir.path(), &FileFilter::default()).unwrap();
    assert_eq!(sorted_paths(default), vec![non_empty]);

    let filter = FileFilter {
        include_empty_files: true,
        ..FileFilter::default()
    };
    let with_empty = find_files(dir.path(), &filter).unwrap();
    assert_eq!(with_empty.len(), 2);
}

#[cfg(unix)]
#[test]
fn file_replaced_by_symlink_fails_identity_check() {
    let dir = tempdir().unwrap();
    let target = write_file(dir.path(), "target.bin", b"same content");
    let dup = write_file(dir.path(), "dup.bin", b"same content");
    let info = FileInfo::try_from(dup.clone()).unwrap();

    // Replace the regular file with a symlink pointing to `target`.
    std::fs::remove_file(&dup).unwrap();
    std::os::unix::fs::symlink(&target, &dup).unwrap();

    assert!(!file_identity_is_preserved(&info));
    assert!(matches!(
        remove_verified_file(&info),
        Err(DedupError::IdentityChanged { .. })
    ));
    assert!(dup.symlink_metadata().unwrap().file_type().is_symlink());
}

// ====================================================================
// 4. Advanced traversal & filtering
// ====================================================================

#[test]
fn include_ext_restricts_results_to_allowlisted_extensions() {
    let dir = tempdir().unwrap();
    let jpg = write_file(dir.path(), "photo.JPG", b"img");
    let png = write_file(dir.path(), "icon.png", b"img");
    write_file(dir.path(), "notes.txt", b"txt");
    write_file(dir.path(), "Makefile", b"make");

    let filter = FileFilter {
        include_extensions: vec![".jpg".into(), "png".into()],
        ..FileFilter::default()
    };
    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![png, jpg]);
}

#[test]
fn include_and_exclude_glob_and_regex_patterns_filter_paths() {
    let dir = tempdir().unwrap();
    let keep = write_file(dir.path(), "IMG_001.jpg", b"a");
    write_file(dir.path(), "IMG_002_thumb.jpg", b"b");
    write_file(dir.path(), "notes.txt", b"c");

    let filter = FileFilter {
        include_patterns: vec![PathPattern::parse_regex(r"IMG_\d+").unwrap()],
        exclude_patterns: vec![PathPattern::parse_glob("*_thumb.*").unwrap()],
        ..FileFilter::default()
    };
    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![keep]);
}

#[test]
fn min_depth_and_max_depth_bound_traversal() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "d1.txt", b"1");
    let sub = make_dir(dir.path(), "sub");
    let d2 = write_file(&sub, "d2.txt", b"2");
    let deep = make_dir(&sub, "deep");
    write_file(&deep, "d3.txt", b"3");

    let filter = FileFilter {
        min_depth: Some(2),
        max_depth: Some(2),
        ..FileFilter::default()
    };
    let result = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(result), vec![d2]);
}

#[cfg(unix)]
#[test]
fn follow_symlinks_traverses_linked_files_and_dirs() {
    let outside = tempdir().unwrap();
    let external_file = write_file(outside.path(), "external.txt", b"outside");
    let external_dir = make_dir(outside.path(), "ext_dir");
    write_file(&external_dir, "nested.txt", b"nested");

    let scan = tempdir().unwrap();
    let link_file = scan.path().join("linked.txt");
    let link_dir = scan.path().join("linked_dir");
    std::os::unix::fs::symlink(&external_file, &link_file).unwrap();
    std::os::unix::fs::symlink(&external_dir, &link_dir).unwrap();

    // Default skips symlinks.
    assert!(
        find_files(scan.path(), &FileFilter::default())
            .unwrap()
            .is_empty()
    );

    // With follow_symlinks, both linked file and linked directory contents are found.
    let filter = FileFilter {
        follow_symlinks: true,
        ..FileFilter::default()
    };
    let found = find_files(scan.path(), &filter).unwrap();
    assert_eq!(
        sorted_paths(found),
        vec![link_file, link_dir.join("nested.txt")]
    );
}

#[test]
fn respect_gitignore_honors_gitignore_rules() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), ".gitignore", b"*.ignored\nbuild/\n");
    let kept = write_file(dir.path(), "keep.txt", b"keep");
    write_file(dir.path(), "skip.ignored", b"skip");
    let build = make_dir(dir.path(), "build");
    write_file(&build, "artifact.txt", b"art");

    // Default does not apply .gitignore.
    assert_eq!(
        find_files(dir.path(), &FileFilter::default())
            .unwrap()
            .len(),
        3
    );

    // With respect_gitignore, ignored files and dirs are skipped.
    let filter = FileFilter {
        respect_gitignore: true,
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![kept]);
}

#[test]
fn modified_after_and_modified_before_filter_by_mtime() {
    let dir = tempdir().unwrap();
    let file = write_file(dir.path(), "now.txt", b"content");
    let now = SystemTime::now();

    let too_new = FileFilter {
        modified_after: Some(now + Duration::from_secs(3600)),
        ..FileFilter::default()
    };
    assert!(find_files(dir.path(), &too_new).unwrap().is_empty());

    let too_old = FileFilter {
        modified_before: Some(now - Duration::from_secs(3600)),
        ..FileFilter::default()
    };
    assert!(find_files(dir.path(), &too_old).unwrap().is_empty());

    let matching = FileFilter {
        modified_after: Some(now - Duration::from_secs(60)),
        modified_before: Some(now + Duration::from_secs(60)),
        ..FileFilter::default()
    };
    assert_eq!(
        sorted_paths(find_files(dir.path(), &matching).unwrap()),
        vec![file]
    );
}

#[test]
fn include_ext_and_exclude_ext_combine_with_exclude_taking_precedence() {
    let dir = tempdir().unwrap();
    let jpg = write_file(dir.path(), "a.jpg", b"1");
    write_file(dir.path(), "b.png", b"2");
    write_file(dir.path(), "c.txt", b"3");
    write_file(dir.path(), "noext", b"4");

    let filter = FileFilter {
        include_extensions: vec!["jpg".into(), "png".into()],
        exclude_extensions: vec!["PNG".into()],
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![jpg]);
}

#[test]
fn multiple_include_patterns_use_or_semantics_and_exclude_overrides() {
    let dir = tempdir().unwrap();
    let keep_a = write_file(dir.path(), "photo_1.jpg", b"1");
    let keep_b = write_file(dir.path(), "doc_1.pdf", b"2");
    write_file(dir.path(), "photo_tmp.jpg", b"3");
    write_file(dir.path(), "other.bin", b"4");

    let filter = FileFilter {
        include_patterns: vec![
            PathPattern::parse_glob("*.jpg").unwrap(),
            PathPattern::parse_glob("*.pdf").unwrap(),
        ],
        exclude_patterns: vec![PathPattern::parse_glob("*_tmp.*").unwrap()],
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![keep_b, keep_a]);
}

#[test]
fn respect_gitignore_supports_nested_gitignore_negation_and_dot_ignore_and_filters() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), ".gitignore", b"*.log\n!important.log\n");
    write_file(dir.path(), ".ignore", b"*.tmp\n");

    let important = write_file(dir.path(), "important.log", b"keep");
    write_file(dir.path(), "debug.log", b"skip");
    write_file(dir.path(), "scratch.tmp", b"skip");

    let sub = make_dir(dir.path(), "sub");
    write_file(&sub, ".gitignore", b"local_skip.txt\n");
    let sub_keep = write_file(&sub, "local_keep.txt", b"keep");
    write_file(&sub, "local_skip.txt", b"skip");

    let excluded = make_dir(dir.path(), "vendor");
    write_file(&excluded, "lib.txt", b"skip via exclude_dirs");

    let filter = FileFilter {
        respect_gitignore: true,
        exclude_dirs: vec!["vendor".into()],
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![important, sub_keep]);
}

#[test]
fn respect_gitignore_honors_min_depth_max_depth_and_nonexistent_root() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "d1.txt", b"1");
    let sub = make_dir(dir.path(), "sub");
    let d2 = write_file(&sub, "d2.txt", b"2");
    let deep = make_dir(&sub, "deep");
    write_file(&deep, "d3.txt", b"3");

    let filter = FileFilter {
        respect_gitignore: true,
        min_depth: Some(2),
        max_depth: Some(2),
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![d2]);

    let missing = PathBuf::from("/definitely/does/not/exist/gitignore_root");
    assert!(matches!(
        find_files(&missing, &filter),
        Err(DedupError::Metadata { .. })
    ));
}

#[test]
fn one_file_system_flag_scans_normal_local_files() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.txt", b"a");
    let sub = make_dir(dir.path(), "sub");
    let b = write_file(&sub, "b.txt", b"b");

    let filter = FileFilter {
        one_file_system: true,
        ..FileFilter::default()
    };
    let found = find_files(dir.path(), &filter).unwrap();
    assert_eq!(sorted_paths(found), vec![a, b]);
}

#[test]
fn max_depth_zero_yields_only_root_when_root_is_a_file_and_nothing_for_dir() {
    let dir = tempdir().unwrap();
    let file = write_file(dir.path(), "top.txt", b"top");

    let filter = FileFilter {
        max_depth: Some(0),
        ..FileFilter::default()
    };
    assert!(find_files(dir.path(), &filter).unwrap().is_empty());
    assert_eq!(
        sorted_paths(find_files(&file, &filter).unwrap()),
        vec![file]
    );
}

#[cfg(unix)]
#[test]
fn follow_symlinks_errors_on_symlink_loop_in_strict_find_files() {
    let dir = tempdir().unwrap();
    let sub = make_dir(dir.path(), "sub");
    write_file(&sub, "a.txt", b"hello");
    std::os::unix::fs::symlink(dir.path(), sub.join("loop_back")).unwrap();

    let filter = FileFilter {
        follow_symlinks: true,
        ..FileFilter::default()
    };
    assert!(matches!(
        find_files(dir.path(), &filter),
        Err(DedupError::WalkDir { .. })
    ));
}
