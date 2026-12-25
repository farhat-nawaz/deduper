use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use deduper::fs::ops::{
    file_identity_is_preserved, move_verified_file, prune_empty_dirs, remove_verified_file,
    replace_with_hardlink, replace_with_reflink, replace_with_symlink,
};
use deduper::{
    Action, DedupError, DeletionGroup, DeletionPlan, FileIdentity, FileInfo, NoopObserver,
    PlanManifest, ScanEvent, SkipReason, execute_plan,
};
use tempfile::tempdir;

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> FileInfo {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    FileInfo::try_from(path).unwrap()
}

fn has_temp_artifacts(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().starts_with(".deduper-tmp-"))
}

// ====================================================================
// 1. file_identity_is_preserved (TOCTOU edge cases)
// ====================================================================

#[test]
fn missing_file_fails_identity_check() {
    let dir = tempdir().unwrap();
    let info = write_file(dir.path(), "gone.bin", b"bye");
    std::fs::remove_file(&info.path).unwrap();

    assert!(!file_identity_is_preserved(&info));
    assert!(matches!(
        remove_verified_file(&info),
        Err(DedupError::IdentityChanged { .. })
    ));
}

#[test]
fn file_replaced_with_same_content_new_inode_fails_identity_check() {
    let dir = tempdir().unwrap();
    let info = write_file(dir.path(), "recreated.bin", b"identical");

    // Create a brand new file with identical content and rename it over the original
    // so it gets a distinct inode while keeping the same path and size.
    let replacement = dir.path().join("replacement.bin");
    std::fs::write(&replacement, b"identical").unwrap();
    std::fs::rename(&replacement, &info.path).unwrap();

    let refreshed = FileInfo::try_from(info.path.clone()).unwrap();
    assert_ne!(info.identity, refreshed.identity);
    assert!(!file_identity_is_preserved(&info));
}

#[test]
fn file_with_same_size_and_inode_but_different_mtime_fails_identity_check() {
    let dir = tempdir().unwrap();
    let mut info = write_file(dir.path(), "touched.bin", b"abcdef");
    // Simulate a recorded mtime 10 seconds earlier than what is now on disk.
    info.modified = info
        .modified
        .checked_sub(Duration::from_secs(10))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    assert!(!file_identity_is_preserved(&info));
}

#[test]
fn file_replaced_by_directory_fails_identity_check() {
    let dir = tempdir().unwrap();
    let info = write_file(dir.path(), "was_file", b"content");
    std::fs::remove_file(&info.path).unwrap();
    std::fs::create_dir(&info.path).unwrap();

    assert!(!file_identity_is_preserved(&info));
    assert!(info.path.is_dir());
}

// ====================================================================
// 2. move_verified_file (quarantine collisions, multi-root, fallback)
// ====================================================================

#[test]
fn move_verified_file_avoids_clobbering_existing_files_with_and_without_ext() {
    let root = tempdir().unwrap();
    let dest = tempdir().unwrap();

    // Pre-populate collisions in destination.
    std::fs::write(dest.path().join("dup.txt"), b"existing").unwrap();
    std::fs::write(dest.path().join("dup (1).txt"), b"existing 1").unwrap();
    std::fs::write(dest.path().join("README"), b"existing readme").unwrap();

    let f_ext = write_file(root.path(), "dup.txt", b"moved ext");
    let f_noext = write_file(root.path(), "README", b"moved readme");
    let roots = vec![root.path().to_path_buf()];

    let moved_ext = move_verified_file(&f_ext, &roots, dest.path()).unwrap();
    let moved_noext = move_verified_file(&f_noext, &roots, dest.path()).unwrap();

    assert_eq!(moved_ext, dest.path().join("dup (2).txt"));
    assert_eq!(moved_noext, dest.path().join("README (1)"));
    assert_eq!(
        std::fs::read(dest.path().join("dup.txt")).unwrap(),
        b"existing"
    );
    assert_eq!(std::fs::read(&moved_ext).unwrap(), b"moved ext");
    assert_eq!(std::fs::read(&moved_noext).unwrap(), b"moved readme");
}

#[test]
fn move_verified_file_separates_identical_relative_paths_across_multiple_roots() {
    let parent = tempdir().unwrap();
    let root_a = parent.path().join("root_a");
    let root_b = parent.path().join("root_b");
    let dest = tempdir().unwrap();

    let f_a = write_file(&root_a, "sub/same.txt", b"from a");
    let f_b = write_file(&root_b, "sub/same.txt", b"from b");
    let roots = vec![root_a, root_b];

    let dst_a = move_verified_file(&f_a, &roots, dest.path()).unwrap();
    let dst_b = move_verified_file(&f_b, &roots, dest.path()).unwrap();

    assert_eq!(dst_a, dest.path().join("root_a/sub/same.txt"));
    assert_eq!(dst_b, dest.path().join("root_b/sub/same.txt"));
    assert_eq!(std::fs::read(&dst_a).unwrap(), b"from a");
    assert_eq!(std::fs::read(&dst_b).unwrap(), b"from b");
}

#[test]
fn move_verified_file_outside_roots_stays_inside_dest_dir() {
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let dest = tempdir().unwrap();

    let f = write_file(outside.path(), "stray.txt", b"stray");
    let moved = move_verified_file(&f, &[root.path().to_path_buf()], dest.path()).unwrap();

    assert!(moved.starts_with(dest.path()));
    assert!(moved.exists());
    assert!(!f.path.exists());
}

#[test]
fn move_verified_file_rejects_modified_source_without_touching_dest() {
    let root = tempdir().unwrap();
    let dest = tempdir().unwrap();

    let f = write_file(root.path(), "changed.txt", b"before");
    std::fs::write(&f.path, b"after_longer").unwrap();

    let res = move_verified_file(&f, &[root.path().to_path_buf()], dest.path());
    assert!(matches!(res, Err(DedupError::IdentityChanged { .. })));
    assert!(f.path.exists());
    assert!(!dest.path().join("changed.txt").exists());
}

// ====================================================================
// 3. Hardlink, Symlink, and Reflink edge cases & atomicity
// ====================================================================

#[cfg(unix)]
#[test]
fn hardlink_rejects_cross_device_and_modified_target_and_leaves_no_temp_files() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"data");
    let dup = write_file(dir.path(), "dup.bin", b"data");

    // Simulated cross-device mismatch (keeper.dev != dup.dev).
    let mut fake_other_dev_keeper = keeper.clone();
    fake_other_dev_keeper.identity.dev = dup.identity.dev.wrapping_add(1);
    let err = replace_with_hardlink(&fake_other_dev_keeper, &dup);
    assert!(matches!(
        err,
        Err(DedupError::Action {
            action: "hardlink",
            ..
        })
    ));
    assert!(!has_temp_artifacts(dir.path()));

    // Modified target must fail with IdentityChanged and leave distinct inode.
    std::fs::write(&dup.path, b"mutated content").unwrap();
    let err = replace_with_hardlink(&keeper, &dup);
    assert!(matches!(err, Err(DedupError::IdentityChanged { .. })));
    assert_ne!(
        FileInfo::try_from(dup.path.clone()).unwrap().identity,
        keeper.identity
    );
    assert!(!has_temp_artifacts(dir.path()));

    // Fresh target succeeds atomically with zero temp leftovers.
    let dup2 = write_file(dir.path(), "dup2.bin", b"data");
    replace_with_hardlink(&keeper, &dup2).unwrap();
    assert_eq!(
        FileInfo::try_from(dup2.path).unwrap().identity,
        keeper.identity
    );
    assert!(!has_temp_artifacts(dir.path()));
}

#[cfg(unix)]
#[test]
fn symlink_relative_paths_handle_same_dir_sibling_dir_and_nested_cases() {
    let dir = tempdir().unwrap();
    let keeper_same = write_file(dir.path(), "keeper.txt", b"payload");
    let dup_same = write_file(dir.path(), "dup.txt", b"payload");
    replace_with_symlink(&keeper_same, &dup_same, true).unwrap();
    assert_eq!(
        std::fs::read_link(&dup_same.path).unwrap(),
        PathBuf::from("keeper.txt")
    );
    assert_eq!(std::fs::read(&dup_same.path).unwrap(), b"payload");

    let keeper_sib = write_file(dir.path(), "dir_a/orig.txt", b"sib");
    let dup_sib = write_file(dir.path(), "dir_b/copy.txt", b"sib");
    replace_with_symlink(&keeper_sib, &dup_sib, true).unwrap();
    assert_eq!(
        std::fs::read_link(&dup_sib.path).unwrap(),
        PathBuf::from("../dir_a/orig.txt")
    );
    assert_eq!(std::fs::read(&dup_sib.path).unwrap(), b"sib");

    // Modified target fails safely without turning into a symlink.
    let dup_mod = write_file(dir.path(), "mod.txt", b"payload");
    std::fs::write(&dup_mod.path, b"changed payload").unwrap();
    assert!(matches!(
        replace_with_symlink(&keeper_same, &dup_mod, true),
        Err(DedupError::IdentityChanged { .. })
    ));
    assert!(
        dup_mod
            .path
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_file()
    );
    assert!(!has_temp_artifacts(dir.path()));
}

#[cfg(unix)]
#[test]
fn reflink_rejects_modified_target_and_preserves_cow_isolation_when_supported() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"cow payload");
    let dup_mod = write_file(dir.path(), "mod.bin", b"cow payload");

    std::fs::write(&dup_mod.path, b"modified before reflink").unwrap();
    assert!(matches!(
        replace_with_reflink(&keeper, &dup_mod),
        Err(DedupError::IdentityChanged { .. })
    ));

    let dup = write_file(dir.path(), "dup.bin", b"cow payload");
    match replace_with_reflink(&keeper, &dup) {
        Ok(()) => {
            assert!(!has_temp_artifacts(dir.path()));
            let refreshed = FileInfo::try_from(dup.path.clone()).unwrap();
            // Reflink is a separate CoW inode (unlike a hardlink).
            assert_ne!(refreshed.identity, keeper.identity);
            assert_eq!(std::fs::read(&dup.path).unwrap(), b"cow payload");
            // Mutating the reflinked copy must NOT affect the keeper!
            std::fs::write(&dup.path, b"diverged copy").unwrap();
            assert_eq!(std::fs::read(&keeper.path).unwrap(), b"cow payload");
        }
        Err(DedupError::Action {
            action: "reflink", ..
        }) => {
            assert!(!has_temp_artifacts(dir.path()));
            assert_eq!(std::fs::read(&dup.path).unwrap(), b"cow payload");
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

// ====================================================================
// 4. prune_empty_dirs edge cases
// ====================================================================

#[test]
fn prune_empty_dirs_stops_at_non_empty_ancestor_and_respects_all_roots() {
    let root_a = tempdir().unwrap();
    let root_b = tempdir().unwrap();

    // root_a/keep_dir has a sibling file; root_a/keep_dir/empty1/empty2 should prune.
    let sibling = write_file(root_a.path(), "keep_dir/sibling.txt", b"stay");
    let removed_a = root_a.path().join("keep_dir/empty1/empty2/gone.txt");
    std::fs::create_dir_all(removed_a.parent().unwrap()).unwrap();

    // root_b/all_empty/deep should prune completely up to (but NOT including) root_b.
    let removed_b = root_b.path().join("all_empty/deep/gone.txt");
    std::fs::create_dir_all(removed_b.parent().unwrap()).unwrap();

    let stop_roots = vec![root_a.path().to_path_buf(), root_b.path().to_path_buf()];
    let pruned = prune_empty_dirs(&[removed_a, removed_b], &stop_roots);

    assert_eq!(pruned.len(), 4);
    assert!(sibling.path.exists());
    assert!(root_a.path().join("keep_dir").exists());
    assert!(!root_a.path().join("keep_dir/empty1").exists());
    assert!(!root_b.path().join("all_empty").exists());
    assert!(root_a.path().exists());
    assert!(root_b.path().exists());

    // Empty stop_roots prunes nothing.
    assert!(prune_empty_dirs(&[root_a.path().join("keep_dir/x")], &[]).is_empty());
}

// ====================================================================
// 5. PlanManifest errors, shell script generation & execute_plan safety
// ====================================================================

#[test]
fn plan_manifest_rejects_bad_version_corrupt_json_and_missing_file() {
    let dir = tempdir().unwrap();

    let missing = dir.path().join("missing.json");
    assert!(matches!(
        PlanManifest::load_json(&missing),
        Err(DedupError::PlanIo { .. })
    ));

    let corrupt = dir.path().join("corrupt.json");
    std::fs::write(&corrupt, "{ not valid json").unwrap();
    assert!(matches!(
        PlanManifest::load_json(&corrupt),
        Err(DedupError::PlanIo { .. })
    ));

    let wrong_ver = dir.path().join("v99.json");
    std::fs::write(
        &wrong_ver,
        r#"{"version": 99, "roots": [], "plan": {"groups": []}}"#,
    )
    .unwrap();
    assert!(matches!(
        PlanManifest::load_json(&wrong_ver),
        Err(DedupError::PlanIo { .. })
    ));
}

#[test]
fn shell_script_generates_expected_commands_for_every_action_mode() {
    let dir = tempdir().unwrap();
    let quarantine = tempdir().unwrap();
    let keeper = write_file(dir.path(), "orig/keep.txt", b"same");
    let dup = write_file(dir.path(), "sub/dup 'quoted' $x.txt", b"same");
    let roots = vec![dir.path().to_path_buf()];

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper,
            to_delete: vec![dup],
        }],
    };

    let del = plan.to_shell_script(&Action::Delete, &roots).unwrap();
    assert!(del.contains("rm -- '"));
    assert!(del.contains("dup '\\''quoted'\\'' $x.txt"));

    let trash = plan.to_shell_script(&Action::Trash, &roots).unwrap();
    assert!(trash.contains("# rm -- '"));

    let mv = plan
        .to_shell_script(
            &Action::MoveTo {
                dest_dir: quarantine.path().to_path_buf(),
            },
            &roots,
        )
        .unwrap();
    assert!(mv.contains("mkdir -p -- "));
    assert!(mv.contains("mv -n -- "));

    let hlink = plan.to_shell_script(&Action::Hardlink, &roots).unwrap();
    assert!(hlink.contains("ln -f -- "));

    let slink_rel = plan
        .to_shell_script(&Action::Symlink { relative: true }, &roots)
        .unwrap();
    assert!(slink_rel.contains("ln -sf -- '../orig/keep.txt' "));

    let slink_abs = plan
        .to_shell_script(&Action::Symlink { relative: false }, &roots)
        .unwrap();
    assert!(slink_abs.contains("ln -sf -- '/"));

    let reflink = plan.to_shell_script(&Action::Reflink, &roots).unwrap();
    assert!(reflink.contains("cp "));

    // write_shell_script fails cleanly on a directory path.
    assert!(matches!(
        plan.write_shell_script(&Action::Delete, &roots, dir.path()),
        Err(DedupError::PlanIo { .. })
    ));
}

#[test]
fn execute_plan_dry_run_is_noop_and_emits_no_mutation_events() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "k.txt", b"abc");
    let dup = write_file(dir.path(), "d.txt", b"abc");
    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    let events = Mutex::new(0usize);
    let obs = |_: ScanEvent<'_>| *events.lock().unwrap() += 1;

    let report = execute_plan(
        &plan,
        &Action::DryRun,
        &[dir.path().to_path_buf()],
        true,
        &obs,
    )
    .unwrap();
    assert_eq!(report.deleted_count, 0);
    assert_eq!(*events.lock().unwrap(), 0);
    assert!(keeper.path.exists());
    assert!(dup.path.exists());
}

#[test]
fn execute_plan_spares_remaining_duplicates_if_keeper_vanishes_mid_group() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"valuable");
    let dup1 = write_file(dir.path(), "dup1.bin", b"valuable");
    let dup2 = write_file(dir.path(), "dup2.bin", b"valuable");
    let dup3 = write_file(dir.path(), "dup3.bin", b"valuable");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup1.clone(), dup2.clone(), dup3.clone()],
        }],
    };

    // Delete the keeper right after dup1 is deleted — dup2 and dup3 MUST be spared!
    let keeper_path = keeper.path.clone();
    let skipped_events = Mutex::new(Vec::new());
    let observer = |event: ScanEvent<'_>| match event {
        ScanEvent::FileDeleted(_) => {
            let _ = std::fs::remove_file(&keeper_path);
        }
        ScanEvent::FileSkipped { path, reason } => {
            skipped_events
                .lock()
                .unwrap()
                .push((path.to_path_buf(), reason));
        }
        _ => {}
    };

    let report = execute_plan(
        &plan,
        &Action::Delete,
        &[dir.path().to_path_buf()],
        false,
        &observer,
    )
    .unwrap();

    assert_eq!(report.deleted_count, 1);
    assert_eq!(report.skipped_count, 2);
    assert!(!dup1.path.exists());
    assert!(dup2.path.exists());
    assert!(dup3.path.exists());
    assert_eq!(
        *skipped_events.lock().unwrap(),
        vec![
            (dup2.path, SkipReason::KeeperChanged),
            (dup3.path, SkipReason::KeeperChanged),
        ]
    );
}

#[test]
fn execute_plan_spares_duplicates_when_keeper_is_modified_in_place() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"original");
    let dup = write_file(dir.path(), "dup.bin", b"original");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    std::fs::write(&keeper.path, b"corrupted keeper").unwrap();

    let report = execute_plan(
        &plan,
        &Action::Delete,
        &[dir.path().to_path_buf()],
        false,
        &NoopObserver,
    )
    .unwrap();

    assert_eq!(report.deleted_count, 0);
    assert_eq!(report.skipped_count, 1);
    assert_eq!(
        report.groups[0].skipped[0].reason,
        SkipReason::KeeperChanged
    );
    assert!(dup.path.exists());
}

#[test]
fn execute_plan_emits_file_transformed_for_non_delete_actions() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "k.bin", b"transform");
    let dup = write_file(dir.path(), "d.bin", b"transform");
    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper,
            to_delete: vec![dup.clone()],
        }],
    };

    let transformed = Mutex::new(Vec::new());
    let obs = |event: ScanEvent<'_>| {
        if let ScanEvent::FileTransformed(p) = event {
            transformed.lock().unwrap().push(p.to_path_buf());
        }
    };

    execute_plan(
        &plan,
        &Action::Hardlink,
        &[dir.path().to_path_buf()],
        false,
        &obs,
    )
    .unwrap();
    assert_eq!(*transformed.lock().unwrap(), vec![dup.path]);
}

#[test]
fn file_identity_struct_debug_and_eq_work_as_expected() {
    let a = FileIdentity { dev: 1, ino: 42 };
    let b = FileIdentity { dev: 1, ino: 42 };
    let c = FileIdentity { dev: 2, ino: 42 };
    assert_eq!(a, b);
    assert_ne!(a, c);
}
