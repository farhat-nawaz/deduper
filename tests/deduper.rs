use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use deduper::{
    Action, DedupError, Deduper, DeletionGroup, DeletionPlan, DirMatchScope, DuplicateGroup,
    FileFilter, FileIdentity, FileInfo, FileSize, HashAlgorithm, HashCache, KeepPolicy,
    KeepStrategy, NoopObserver, PathPattern, Phase, PlanManifest, ScanConfig, ScanEvent,
    SkipReason, SortBy, execute_deletion_plan, execute_plan, parse_time_spec, plan_deletion,
    plan_deletion_with_strategy,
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

fn fake_file(name: &str, size: u64, secs_since_epoch: u64, ino: u64) -> FileInfo {
    FileInfo {
        path: PathBuf::from(name),
        size,
        modified: SystemTime::UNIX_EPOCH + Duration::from_secs(secs_since_epoch),
        created: None,
        ctime: None,
        identity: FileIdentity { dev: 1, ino },
        root_index: 0,
        is_reference: false,
    }
}

// ====================================================================
// 1. FileSize parsing
// ====================================================================

#[test]
fn parses_supported_file_size_units() {
    assert_eq!("0B".parse::<FileSize>().unwrap().bytes(), 0);
    assert_eq!("512b".parse::<FileSize>().unwrap().bytes(), 512);
    // SI (decimal, base-1000)
    assert_eq!("1KB".parse::<FileSize>().unwrap().bytes(), 1_000);
    assert_eq!("1mb".parse::<FileSize>().unwrap().bytes(), 1_000_000);
    assert_eq!("2GB".parse::<FileSize>().unwrap().bytes(), 2_000_000_000);
    assert_eq!(
        "1TB".parse::<FileSize>().unwrap().bytes(),
        1_000_000_000_000
    );
    // IEC (binary, base-1024) & single-letter shorthands
    assert_eq!("1K".parse::<FileSize>().unwrap().bytes(), 1024);
    assert_eq!("2KiB".parse::<FileSize>().unwrap().bytes(), 2048);
    assert_eq!("1M".parse::<FileSize>().unwrap().bytes(), 1_048_576);
    assert_eq!("1MiB".parse::<FileSize>().unwrap().bytes(), 1_048_576);
    assert_eq!("1G".parse::<FileSize>().unwrap().bytes(), 1_073_741_824);
    assert_eq!("1gib".parse::<FileSize>().unwrap().bytes(), 1_073_741_824);
    assert_eq!("1TiB".parse::<FileSize>().unwrap().bytes(), 1024_u64.pow(4));
    assert_eq!("1T".parse::<FileSize>().unwrap().bytes(), 1024_u64.pow(4));
    // Decimals and optional whitespace
    assert_eq!("1.5MB".parse::<FileSize>().unwrap().bytes(), 1_500_000);
    assert_eq!("0.5 KiB".parse::<FileSize>().unwrap().bytes(), 512);
    assert_eq!(" 10 MB ".parse::<FileSize>().unwrap().bytes(), 10_000_000);
}

#[test]
fn rejects_invalid_file_sizes() {
    assert!("500".parse::<FileSize>().is_err());
    assert!("".parse::<FileSize>().is_err());
    assert!("MB".parse::<FileSize>().is_err());
    assert!("-10MB".parse::<FileSize>().is_err());
    assert!("10XB".parse::<FileSize>().is_err());
    assert!(".5MB".parse::<FileSize>().is_err());
    assert!("1.MB".parse::<FileSize>().is_err());
    assert!("1.2.3MB".parse::<FileSize>().is_err());
    assert!("99999999999999999999GB".parse::<FileSize>().is_err());
}

#[test]
fn min_greater_than_max_size_returns_invalid_argument() {
    let dir = tempdir().unwrap();
    let config = ScanConfig::new(dir.path()).with_filter(FileFilter {
        min_file_size: Some("10MB".parse().unwrap()),
        max_file_size: Some("1MB".parse().unwrap()),
        ..FileFilter::default()
    });

    let result = Deduper::new(config).scan();
    assert!(matches!(result, Err(DedupError::InvalidArgument { .. })));
}

// ====================================================================
// 2. Planning & execution
// ====================================================================

#[test]
fn plan_deletion_keeps_newest_or_oldest_according_to_policy() {
    let older = fake_file("/tmp/older.bin", 100, 1_000, 1);
    let newer = fake_file("/tmp/newer.bin", 100, 2_000, 2);

    let newest_plan = plan_deletion(
        vec![DuplicateGroup {
            files: vec![older.clone(), newer.clone()],
        }],
        KeepPolicy::Newest,
    );
    assert_eq!(newest_plan.groups[0].keeper.path, newer.path);
    assert_eq!(newest_plan.groups[0].to_delete.len(), 1);
    assert_eq!(newest_plan.groups[0].to_delete[0].path, older.path);
    assert_eq!(newest_plan.total_deletable_files(), 1);
    assert_eq!(newest_plan.total_reclaimable_bytes(), 100);

    let oldest_plan = plan_deletion(
        vec![DuplicateGroup {
            files: vec![older.clone(), newer.clone()],
        }],
        KeepPolicy::Oldest,
    );
    assert_eq!(oldest_plan.groups[0].keeper.path, older.path);
    assert_eq!(oldest_plan.groups[0].to_delete[0].path, newer.path);
}

#[test]
fn plan_deletion_tie_breaks_consistently_by_smallest_path() {
    let z = fake_file("/tmp/z_file.bin", 100, 5_000, 1);
    let a = fake_file("/tmp/a_file.bin", 100, 5_000, 2);

    let newest = plan_deletion(
        vec![DuplicateGroup {
            files: vec![z.clone(), a.clone()],
        }],
        KeepPolicy::Newest,
    );
    let oldest = plan_deletion(
        vec![DuplicateGroup {
            files: vec![z, a.clone()],
        }],
        KeepPolicy::Oldest,
    );

    assert_eq!(newest.groups[0].keeper.path, a.path);
    assert_eq!(oldest.groups[0].keeper.path, a.path);
}

#[test]
fn plan_deletion_orders_groups_deterministically_by_reclaimable_size_desc() {
    let small_a = fake_file("/tmp/a.bin", 50, 1_000, 1);
    let small_b = fake_file("/tmp/b.bin", 50, 1_000, 2);
    let big_a = fake_file("/tmp/c.bin", 500, 1_000, 3);
    let big_b = fake_file("/tmp/d.bin", 500, 1_000, 4);

    let plan = plan_deletion(
        vec![
            DuplicateGroup {
                files: vec![small_a, small_b],
            },
            DuplicateGroup {
                files: vec![big_a.clone(), big_b],
            },
        ],
        KeepPolicy::Oldest,
    );

    assert_eq!(plan.groups.len(), 2);
    assert_eq!(plan.groups[0].keeper.path, big_a.path);
    assert_eq!(plan.groups[0].reclaimable_size(), 500);
    assert_eq!(plan.groups[1].reclaimable_size(), 50);
}

#[test]
fn execute_deletion_plan_removes_duplicates_and_retains_keeper() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"identical bytes");
    let dup = write_file(dir.path(), "dup.bin", b"identical bytes");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    let report = execute_deletion_plan(&plan, &NoopObserver).unwrap();

    assert!(keeper.path.exists());
    assert!(!dup.path.exists());
    assert_eq!(report.deleted_count, 1);
    assert_eq!(report.reclaimed_bytes, dup.size);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].keeper, keeper.path);
    assert_eq!(report.groups[0].removed, vec![dup.path]);
}

#[test]
fn execute_deletion_plan_skips_modified_target_and_continues() {
    let dir = tempdir().unwrap();
    let keeper1 = write_file(dir.path(), "keeper1.bin", b"group one bytes");
    let modified_dup = write_file(dir.path(), "modified_dup.bin", b"group one bytes");
    let keeper2 = write_file(dir.path(), "keeper2.bin", b"group two bytes");
    let intact_dup = write_file(dir.path(), "intact_dup.bin", b"group two bytes");

    let plan = DeletionPlan {
        groups: vec![
            DeletionGroup {
                keeper: keeper1.clone(),
                to_delete: vec![modified_dup.clone()],
            },
            DeletionGroup {
                keeper: keeper2.clone(),
                to_delete: vec![intact_dup.clone()],
            },
        ],
    };

    std::fs::write(&modified_dup.path, b"modified before deletion").unwrap();

    let report = execute_deletion_plan(&plan, &NoopObserver).unwrap();

    assert_eq!(report.deleted_count, 1);
    assert_eq!(report.skipped_count, 1);
    assert_eq!(report.groups[0].skipped.len(), 1);
    assert_eq!(report.groups[0].skipped[0].path, modified_dup.path);
    assert_eq!(
        report.groups[0].skipped[0].reason,
        SkipReason::IdentityChanged
    );
    assert!(modified_dup.path.exists());
    assert!(!intact_dup.path.exists());
    assert!(keeper1.path.exists());
    assert!(keeper2.path.exists());
}

#[test]
fn execute_deletion_plan_spares_duplicates_when_keeper_vanishes() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"precious bytes");
    let dup1 = write_file(dir.path(), "dup1.bin", b"precious bytes");
    let dup2 = write_file(dir.path(), "dup2.bin", b"precious bytes");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup1.clone(), dup2.clone()],
        }],
    };

    // Keeper disappears mid-run before execution starts.
    std::fs::remove_file(&keeper.path).unwrap();

    let report = execute_deletion_plan(&plan, &NoopObserver).unwrap();

    assert_eq!(report.deleted_count, 0);
    assert_eq!(report.skipped_count, 2);
    assert!(report.groups[0].removed.is_empty());
    assert_eq!(report.groups[0].skipped.len(), 2);
    assert!(
        report.groups[0]
            .skipped
            .iter()
            .all(|s| s.reason == SkipReason::KeeperChanged)
    );
    assert!(dup1.path.exists());
    assert!(dup2.path.exists());
}

#[cfg(unix)]
#[test]
fn hard_links_are_not_reported_as_duplicates() {
    let dir = tempdir().unwrap();
    let original = write_file(dir.path(), "original.bin", b"shared inode content");
    let hardlink = dir.path().join("hardlink.bin");
    std::fs::hard_link(&original.path, &hardlink).unwrap();

    let report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();
    assert!(
        report.groups.is_empty(),
        "hard links to the same inode must not be reported as duplicates"
    );

    // Adding an independent copy with identical content should produce a group of 2, not 3.
    let _copy = write_file(dir.path(), "copy.bin", b"shared inode content");
    let report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
}

#[test]
fn empty_files_are_skipped_by_default_and_included_when_enabled() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "empty_a.txt", b"");
    write_file(dir.path(), "empty_b.txt", b"");

    let default_report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();
    assert!(default_report.groups.is_empty());

    let with_empty_config = ScanConfig::new(dir.path()).with_filter(FileFilter {
        include_empty_files: true,
        ..FileFilter::default()
    });
    let with_empty_report = Deduper::new(with_empty_config).scan().unwrap();
    assert_eq!(with_empty_report.groups.len(), 1);
    assert_eq!(with_empty_report.groups[0].files.len(), 2);
}

// ====================================================================
// 3. End-to-end Deduper facade
// ====================================================================

#[test]
fn dry_run_finds_duplicates_without_deleting_files() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.txt", b"duplicate payload");
    let b = write_file(dir.path(), "nested/b.txt", b"duplicate payload");
    let unique = write_file(dir.path(), "unique.txt", b"one of a kind");

    let config = ScanConfig::new(dir.path()).with_action(Action::DryRun);
    let (plan, execution) = Deduper::new(config).run().unwrap();

    assert!(execution.is_none());
    assert_eq!(plan.groups.len(), 1);
    assert_eq!(plan.total_deletable_files(), 1);
    assert!(a.path.exists());
    assert!(b.path.exists());
    assert!(unique.path.exists());
}

#[test]
fn delete_action_removes_only_duplicates_and_emits_phase_events() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.txt", b"duplicate payload");
    let b = write_file(dir.path(), "b.txt", b"duplicate payload");
    let unique = write_file(dir.path(), "unique.txt", b"unique payload");

    let started_phases = Mutex::new(Vec::new());
    let deleted_paths = Mutex::new(Vec::new());
    let observer = |event: ScanEvent<'_>| match event {
        ScanEvent::PhaseStarted(phase) => started_phases.lock().unwrap().push(phase),
        ScanEvent::FileDeleted(path) => deleted_paths.lock().unwrap().push(path.to_path_buf()),
        ScanEvent::ProcessingFile(_)
        | ScanEvent::FileTransformed(_)
        | ScanEvent::FileSkipped { .. }
        | ScanEvent::Warning(_)
        | ScanEvent::PhaseFinished(_) => {}
    };

    let config = ScanConfig::new(dir.path()).with_action(Action::Delete);
    let (plan, execution) = Deduper::new(config).with_observer(&observer).run().unwrap();

    let report = execution.expect("delete action should return an ExecutionReport");
    assert_eq!(plan.groups.len(), 1);
    assert_eq!(report.deleted_count, 1);
    assert_eq!(deleted_paths.lock().unwrap().len(), 1);
    assert_eq!(
        *started_phases.lock().unwrap(),
        vec![
            Phase::Discover,
            Phase::Fingerprint,
            Phase::FullHash,
            Phase::Execute,
        ]
    );

    assert!(unique.path.exists());
    assert_eq!(
        usize::from(a.path.exists()) + usize::from(b.path.exists()),
        1
    );
}

#[test]
fn single_and_multi_threaded_scans_find_identical_duplicate_groups() {
    let dir = tempdir().unwrap();

    let small_payload = vec![0xAB; 4 * 1024];
    let large_payload = vec![0xCD; 250 * 1024];

    for i in 0..4 {
        write_file(dir.path(), &format!("small_{i}.bin"), &small_payload);
        write_file(dir.path(), &format!("large_{i}.bin"), &large_payload);
        write_file(
            dir.path(),
            &format!("unique_{i}.bin"),
            &vec![i as u8; 100 + i * 37],
        );
    }

    let normalize = |mut groups: Vec<DuplicateGroup>| -> Vec<Vec<PathBuf>> {
        let mut out: Vec<Vec<PathBuf>> = groups
            .drain(..)
            .map(|g| {
                let mut paths: Vec<PathBuf> = g.files.into_iter().map(|f| f.path).collect();
                paths.sort();
                paths
            })
            .collect();
        out.sort();
        out
    };

    let single = Deduper::new(ScanConfig::new(dir.path()).with_threads(1))
        .scan()
        .unwrap();
    let multi = Deduper::new(ScanConfig::new(dir.path()).with_threads(4))
        .scan()
        .unwrap();

    let single_norm = normalize(single.groups);
    let multi_norm = normalize(multi.groups);

    assert_eq!(single_norm.len(), 2);
    assert_eq!(single_norm, multi_norm);
}

#[cfg(unix)]
#[test]
fn unreadable_subdirectory_warns_by_default_and_errors_in_strict_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    write_file(dir.path(), "good_a.txt", b"duplicate data");
    write_file(dir.path(), "good_b.txt", b"duplicate data");

    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    write_file(&locked, "secret.txt", b"hidden inside");

    let mut perms = std::fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&locked, perms).unwrap();

    // Default (warn-and-continue) finds readable duplicates and records a warning.
    let warned_report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();

    // Strict mode aborts with WalkDir error.
    let strict_result = Deduper::new(ScanConfig::new(dir.path()).with_strict(true)).scan();

    let mut perms = std::fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&locked, perms).unwrap();

    assert_eq!(warned_report.groups.len(), 1);
    assert_eq!(warned_report.warnings.len(), 1);
    assert!(matches!(strict_result, Err(DedupError::WalkDir { .. })));
}

#[test]
fn verify_bytes_emits_verify_phase_and_confirms_identical_files() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.bin", b"identical verified content");
    write_file(dir.path(), "b.bin", b"identical verified content");

    let phases = Mutex::new(Vec::new());
    let observer = |event: ScanEvent<'_>| {
        if let ScanEvent::PhaseStarted(p) = event {
            phases.lock().unwrap().push(p);
        }
    };

    let config = ScanConfig::new(dir.path()).with_verify_bytes(true);
    let report = Deduper::new(config)
        .with_observer(&observer)
        .scan()
        .unwrap();

    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(phases.lock().unwrap().contains(&Phase::VerifyBytes));
}

#[test]
fn move_to_quarantines_files_preserving_relative_paths_and_prunes_empty_dirs() {
    let dir = tempdir().unwrap();
    let quarantine = tempdir().unwrap();

    let keeper = write_file(dir.path(), "keep/a.txt", b"shared payload");
    let dup = write_file(dir.path(), "nested/deep/b.txt", b"shared payload");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    let action = Action::MoveTo {
        dest_dir: quarantine.path().to_path_buf(),
    };
    let roots = vec![dir.path().to_path_buf()];
    let report = execute_plan(&plan, &action, &roots, true, &NoopObserver).unwrap();

    assert_eq!(report.deleted_count, 1);
    assert!(keeper.path.exists());
    assert!(!dup.path.exists());
    assert!(quarantine.path().join("nested/deep/b.txt").exists());
    assert!(!dir.path().join("nested/deep").exists());
    assert!(!dir.path().join("nested").exists());
    assert!(dir.path().exists(), "root_dir must never be pruned");
    assert_eq!(report.pruned_dirs.len(), 2);
}

#[cfg(unix)]
#[test]
fn hardlink_action_replaces_duplicate_with_shared_inode() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"hardlink payload");
    let dup = write_file(dir.path(), "dup.bin", b"hardlink payload");
    assert_ne!(keeper.identity, dup.identity);

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    let roots = vec![dir.path().to_path_buf()];
    let report = execute_plan(&plan, &Action::Hardlink, &roots, false, &NoopObserver).unwrap();
    assert_eq!(report.deleted_count, 1);

    let refreshed_dup = FileInfo::try_from(dup.path.clone()).unwrap();
    assert_eq!(refreshed_dup.identity, keeper.identity);
    assert_eq!(std::fs::read(&dup.path).unwrap(), b"hardlink payload");
}

#[cfg(unix)]
#[test]
fn symlink_action_supports_absolute_and_relative_symlinks() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "orig/keeper.txt", b"symlink payload");
    let dup_abs = write_file(dir.path(), "sub/dup_abs.txt", b"symlink payload");
    let dup_rel = write_file(dir.path(), "sub/deep/dup_rel.txt", b"symlink payload");

    let plan_abs = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup_abs.clone()],
        }],
    };
    let roots = vec![dir.path().to_path_buf()];
    execute_plan(
        &plan_abs,
        &Action::Symlink { relative: false },
        &roots,
        false,
        &NoopObserver,
    )
    .unwrap();
    let abs_target = std::fs::read_link(&dup_abs.path).unwrap();
    assert!(abs_target.is_absolute());
    assert_eq!(std::fs::read(&dup_abs.path).unwrap(), b"symlink payload");

    let plan_rel = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup_rel.clone()],
        }],
    };
    execute_plan(
        &plan_rel,
        &Action::Symlink { relative: true },
        &roots,
        false,
        &NoopObserver,
    )
    .unwrap();
    let rel_target = std::fs::read_link(&dup_rel.path).unwrap();
    assert!(rel_target.is_relative());
    assert_eq!(rel_target, PathBuf::from("../../orig/keeper.txt"));
    assert_eq!(std::fs::read(&dup_rel.path).unwrap(), b"symlink payload");
}

#[cfg(unix)]
#[test]
fn reflink_action_clones_or_errors_cleanly_without_losing_data() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"reflink payload");
    let dup = write_file(dir.path(), "dup.bin", b"reflink payload");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    let roots = vec![dir.path().to_path_buf()];
    match execute_plan(&plan, &Action::Reflink, &roots, false, &NoopObserver) {
        Ok(report) => {
            assert_eq!(report.deleted_count, 1);
            assert_eq!(std::fs::read(&dup.path).unwrap(), b"reflink payload");
        }
        Err(DedupError::Action { action, .. }) => {
            assert_eq!(action, "reflink");
            assert_eq!(std::fs::read(&dup.path).unwrap(), b"reflink payload");
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[test]
fn plan_manifest_json_round_trips_and_script_quotes_special_filenames() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "orig file.txt", b"content");
    let dup = write_file(dir.path(), "bob's $(rm -rf);file.txt", b"content");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper,
            to_delete: vec![dup],
        }],
    };

    let roots = vec![dir.path().to_path_buf()];
    let manifest_path = dir.path().join("plan.json");
    plan.export_json(&roots, &manifest_path).unwrap();

    let loaded = PlanManifest::load_json(&manifest_path).unwrap();
    assert_eq!(loaded.roots, roots);
    assert_eq!(loaded.plan, plan);

    let script = plan.to_shell_script(&Action::Delete, &roots).unwrap();
    assert!(script.starts_with("#!/usr/bin/env sh\nset -eu\n"));
    assert!(script.contains("bob'\\''s $(rm -rf);file.txt"));
}

// ====================================================================
// 4. Multiple roots, reference directories & expanded keep policies
// ====================================================================

#[test]
fn scans_multiple_roots_and_respects_first_and_last_root_policies() {
    let root_a = tempdir().unwrap();
    let root_b = tempdir().unwrap();

    let a_file = write_file(root_a.path(), "photo.jpg", b"identical multi-root payload");
    let b_file = write_file(
        root_b.path(),
        "photo_copy.jpg",
        b"identical multi-root payload",
    );

    let first_cfg =
        ScanConfig::from_roots([root_a.path().to_path_buf(), root_b.path().to_path_buf()])
            .with_keep_policy(KeepPolicy::FirstRoot);
    let (first_plan, _) = Deduper::new(first_cfg).run().unwrap();
    assert_eq!(first_plan.groups.len(), 1);
    assert_eq!(first_plan.groups[0].keeper.path, a_file.path);
    assert_eq!(first_plan.groups[0].to_delete[0].path, b_file.path);

    let last_cfg =
        ScanConfig::from_roots([root_a.path().to_path_buf(), root_b.path().to_path_buf()])
            .with_keep_policy(KeepPolicy::LastRoot);
    let (last_plan, _) = Deduper::new(last_cfg).run().unwrap();
    assert_eq!(last_plan.groups.len(), 1);
    assert_eq!(last_plan.groups[0].keeper.path, b_file.path);
    assert_eq!(last_plan.groups[0].to_delete[0].path, a_file.path);
}

#[test]
fn reference_directories_are_always_kept_and_never_deduplicated_against_themselves() {
    let ref_dir = tempdir().unwrap();
    let scan_dir = tempdir().unwrap();

    // Two internal duplicates inside ref_dir -> must NOT produce any deletion.
    write_file(ref_dir.path(), "internal_1.txt", b"ref only dup");
    write_file(ref_dir.path(), "internal_2.txt", b"ref only dup");

    // One file in ref_dir matching a file in scan_dir -> only scan_dir copy deleted.
    let protected = write_file(ref_dir.path(), "master.txt", b"shared with downloads");
    let disposable = write_file(scan_dir.path(), "downloaded.txt", b"shared with downloads");

    let config = ScanConfig::new(scan_dir.path())
        .with_reference_dirs(vec![ref_dir.path().to_path_buf()])
        .with_keep_policy(KeepPolicy::ReverseAlphabetical)
        .with_action(Action::Delete);

    let (plan, execution) = Deduper::new(config).run().unwrap();
    let exec = execution.unwrap();

    assert_eq!(plan.groups.len(), 1);
    assert_eq!(plan.groups[0].keeper.path, protected.path);
    assert_eq!(plan.groups[0].to_delete.len(), 1);
    assert_eq!(plan.groups[0].to_delete[0].path, disposable.path);
    assert_eq!(exec.deleted_count, 1);

    assert!(protected.path.exists());
    assert!(ref_dir.path().join("internal_1.txt").exists());
    assert!(ref_dir.path().join("internal_2.txt").exists());
    assert!(!disposable.path.exists());
}

#[test]
fn overlapping_reference_subdirectory_is_protected_inside_scan_root() {
    let root = tempdir().unwrap();
    let keep_subdir = root.path().join("originals");

    let protected = write_file(root.path(), "originals/keep.txt", b"overlap payload");
    let duplicate = write_file(root.path(), "incoming/dup.txt", b"overlap payload");

    let config = ScanConfig::new(root.path())
        .with_reference_dirs(vec![keep_subdir])
        .with_action(Action::Delete);

    let (plan, _) = Deduper::new(config).run().unwrap();
    assert_eq!(plan.groups.len(), 1);
    assert_eq!(plan.groups[0].keeper.path, protected.path);
    assert!(protected.path.exists());
    assert!(!duplicate.path.exists());
}

#[test]
fn expanded_keep_policies_select_expected_keepers() {
    let mut deep_short_name = fake_file("/a/b/c/d/x.txt", 100, 1_000, 1);
    deep_short_name.created = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(500));
    deep_short_name.root_index = 1;

    let mut shallow_long_name = fake_file("/very_long_filename_here.txt", 100, 1_000, 2);
    shallow_long_name.created = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(900));
    shallow_long_name.root_index = 0;

    let pick = |policy: KeepPolicy| -> PathBuf {
        let plan = plan_deletion(
            vec![DuplicateGroup {
                files: vec![deep_short_name.clone(), shallow_long_name.clone()],
            }],
            policy,
        );
        plan.groups[0].keeper.path.clone()
    };

    assert_eq!(pick(KeepPolicy::NewestCreated), shallow_long_name.path);
    assert_eq!(pick(KeepPolicy::OldestCreated), deep_short_name.path);
    assert_eq!(pick(KeepPolicy::ShortestPath), deep_short_name.path);
    assert_eq!(pick(KeepPolicy::LongestPath), shallow_long_name.path);
    assert_eq!(pick(KeepPolicy::Shallowest), shallow_long_name.path);
    assert_eq!(pick(KeepPolicy::Deepest), deep_short_name.path);
    assert_eq!(pick(KeepPolicy::ShortestName), deep_short_name.path);
    assert_eq!(pick(KeepPolicy::LongestName), shallow_long_name.path);
    assert_eq!(pick(KeepPolicy::Alphabetical), deep_short_name.path);
    assert_eq!(
        pick(KeepPolicy::ReverseAlphabetical),
        shallow_long_name.path
    );
    assert_eq!(pick(KeepPolicy::FirstRoot), shallow_long_name.path);
    assert_eq!(pick(KeepPolicy::LastRoot), deep_short_name.path);
}

#[test]
fn composable_tie_breakers_and_pattern_preferences_work_together() {
    // Both have the same mtime; policy chain is Oldest -> ShortestName.
    let copy_file = fake_file("/dir/a_copy.txt", 100, 2_000, 1);
    let clean_file = fake_file("/dir/report_final.txt", 100, 2_000, 2);
    let orig_dir_file = fake_file("/originals/report_final_v2.txt", 100, 2_000, 3);

    // Without patterns, ShortestName keeps `a_copy.txt`.
    let by_chain = KeepStrategy::from_policies(vec![KeepPolicy::Oldest, KeepPolicy::ShortestName]);
    let plan = plan_deletion_with_strategy(
        vec![DuplicateGroup {
            files: vec![copy_file.clone(), clean_file.clone()],
        }],
        &by_chain,
    );
    assert_eq!(plan.groups[0].keeper.path, copy_file.path);

    // With `--prefer-delete-pattern *copy*`, `clean_file` wins over `a_copy.txt`.
    let avoid_copy = by_chain
        .clone()
        .with_prefer_delete_patterns(vec![PathPattern::parse("*copy*").unwrap()]);
    let plan = plan_deletion_with_strategy(
        vec![DuplicateGroup {
            files: vec![copy_file.clone(), clean_file.clone()],
        }],
        &avoid_copy,
    );
    assert_eq!(plan.groups[0].keeper.path, clean_file.path);

    // With `--prefer-keep-pattern **/originals/**`, `orig_dir_file` wins over all others.
    let prefer_originals =
        avoid_copy.with_prefer_keep_patterns(vec![PathPattern::parse("**/originals/**").unwrap()]);
    let plan = plan_deletion_with_strategy(
        vec![DuplicateGroup {
            files: vec![copy_file, clean_file, orig_dir_file.clone()],
        }],
        &prefer_originals,
    );
    assert_eq!(plan.groups[0].keeper.path, orig_dir_file.path);
}

// ====================================================================
// 5. Traversal & matching constraints
// ====================================================================

#[test]
fn parse_time_spec_supports_iso_dates_and_relative_ages() {
    let epoch_2025 = parse_time_spec("2025-01-01").unwrap();
    assert_eq!(
        epoch_2025.duration_since(SystemTime::UNIX_EPOCH).unwrap(),
        Duration::from_secs(1_735_689_600)
    );

    let with_hms = parse_time_spec("2025-01-01T01:02:03Z").unwrap();
    assert_eq!(
        with_hms.duration_since(epoch_2025).unwrap(),
        Duration::from_secs(3600 + 120 + 3)
    );

    let thirty_days_ago = parse_time_spec("30d").unwrap();
    assert!(thirty_days_ago < SystemTime::now());

    assert!(parse_time_spec("2025-02-30").is_err());
    assert!(parse_time_spec("not_a_time").is_err());
}

#[test]
fn same_name_restricts_duplicates_to_matching_filenames() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a/report.txt", b"same content");
    write_file(dir.path(), "b/report.txt", b"same content");
    write_file(dir.path(), "c/renamed.txt", b"same content");

    let cfg = ScanConfig::new(dir.path()).with_same_name(true);
    let report = Deduper::new(cfg).scan().unwrap();

    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(
        report.groups[0]
            .files
            .iter()
            .all(|f| f.path.file_name().unwrap() == "report.txt")
    );
}

#[test]
fn same_dir_only_and_cross_dir_only_restrict_duplicate_groups() {
    let dir = tempdir().unwrap();
    // Group 1: strictly within dir `same/`
    write_file(dir.path(), "same/x1.txt", b"same dir payload");
    write_file(dir.path(), "same/x2.txt", b"same dir payload");
    // Group 2: strictly across `dir1/` and `dir2/`
    write_file(dir.path(), "dir1/y.txt", b"cross dir payload");
    write_file(dir.path(), "dir2/y.txt", b"cross dir payload");

    let same_only =
        Deduper::new(ScanConfig::new(dir.path()).with_dir_scope(DirMatchScope::SameDirOnly))
            .scan()
            .unwrap();
    assert_eq!(same_only.groups.len(), 1);
    assert_eq!(
        same_only.groups[0].files[0].size,
        b"same dir payload".len() as u64
    );

    let cross_only =
        Deduper::new(ScanConfig::new(dir.path()).with_dir_scope(DirMatchScope::CrossDirOnly))
            .scan()
            .unwrap();
    assert_eq!(cross_only.groups.len(), 1);
    assert_eq!(
        cross_only.groups[0].files[0].size,
        b"cross dir payload".len() as u64
    );
}

#[cfg(unix)]
#[test]
fn report_hardlinks_lists_shared_inodes_without_counting_them_as_duplicates() {
    let dir = tempdir().unwrap();
    let orig = write_file(dir.path(), "orig.bin", b"hardlinked data");
    let link = dir.path().join("link.bin");
    std::fs::hard_link(&orig.path, &link).unwrap();

    let cfg = ScanConfig::new(dir.path()).with_report_hardlinks(true);
    let report = Deduper::new(cfg).scan().unwrap();

    assert!(report.groups.is_empty());
    assert_eq!(report.hardlinks.len(), 1);
    assert_eq!(report.hardlinks[0].identity, orig.identity);
    assert_eq!(report.hardlinks[0].paths.len(), 2);
}

#[test]
fn invalid_depth_and_time_ranges_fail_validation() {
    let dir = tempdir().unwrap();
    let bad_depth = ScanConfig::new(dir.path()).with_filter(FileFilter {
        min_depth: Some(5),
        max_depth: Some(2),
        ..FileFilter::default()
    });
    assert!(matches!(
        Deduper::new(bad_depth).scan(),
        Err(DedupError::InvalidArgument { .. })
    ));

    let now = SystemTime::now();
    let bad_time = ScanConfig::new(dir.path()).with_filter(FileFilter {
        modified_after: Some(now + Duration::from_secs(60)),
        modified_before: Some(now - Duration::from_secs(60)),
        ..FileFilter::default()
    });
    assert!(matches!(
        Deduper::new(bad_time).scan(),
        Err(DedupError::InvalidArgument { .. })
    ));
}

#[cfg(unix)]
#[test]
fn follow_symlinks_handles_loop_with_warning_and_deduplicates_self_target_symlink() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.txt", b"real duplicate");
    let b = write_file(dir.path(), "b.txt", b"real duplicate");
    // Symlink pointing to `a.txt` inside the same tree shares `a`'s inode and must NOT
    // create a 3rd duplicate entry.
    std::os::unix::fs::symlink(&a.path, dir.path().join("link_to_a.txt")).unwrap();
    // Directory symlink loop must warn and continue (not hang or crash).
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::os::unix::fs::symlink(dir.path(), sub.join("cycle")).unwrap();

    let cfg = ScanConfig::new(dir.path()).with_filter(FileFilter {
        follow_symlinks: true,
        ..FileFilter::default()
    });
    let report = Deduper::new(cfg).scan().unwrap();

    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(!report.warnings.is_empty());
    let paths: Vec<PathBuf> = report.groups[0]
        .files
        .iter()
        .map(|f| f.path.clone())
        .collect();
    assert!(paths.contains(&a.path) || paths.contains(&dir.path().join("link_to_a.txt")));
    assert!(paths.contains(&b.path));
}

#[test]
fn same_name_works_for_large_files_above_sampling_threshold() {
    let dir = tempdir().unwrap();
    let big = vec![0x7E; 250 * 1024];
    write_file(dir.path(), "d1/movie.bin", &big);
    write_file(dir.path(), "d2/movie.bin", &big);
    write_file(dir.path(), "d3/other_movie.bin", &big);

    let cfg = ScanConfig::new(dir.path()).with_same_name(true);
    let report = Deduper::new(cfg).scan().unwrap();

    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(
        report.groups[0]
            .files
            .iter()
            .all(|f| f.path.file_name().unwrap() == "movie.bin")
    );
}

#[cfg(unix)]
#[test]
fn report_hardlinks_and_independent_copy_reports_both_accurately() {
    let dir = tempdir().unwrap();
    let orig = write_file(dir.path(), "orig.bin", b"shared payload");
    let link = dir.path().join("link.bin");
    std::fs::hard_link(&orig.path, &link).unwrap();
    let copy = write_file(dir.path(), "copy.bin", b"shared payload");

    let cfg = ScanConfig::new(dir.path()).with_report_hardlinks(true);
    let report = Deduper::new(cfg).scan().unwrap();

    assert_eq!(report.hardlinks.len(), 1);
    assert_eq!(report.hardlinks[0].paths.len(), 2);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(report.groups[0].files.iter().any(|f| f.path == copy.path));
}

#[cfg(unix)]
#[test]
fn unreadable_file_warns_by_default_and_errors_in_strict_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    write_file(dir.path(), "ok_1.bin", b"readable");
    write_file(dir.path(), "ok_2.bin", b"readable");
    let locked = write_file(dir.path(), "locked.bin", b"readable");

    let mut perms = std::fs::metadata(&locked.path).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&locked.path, perms).unwrap();

    let default_report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();
    let strict_res = Deduper::new(ScanConfig::new(dir.path()).with_strict(true)).scan();

    let mut perms = std::fs::metadata(&locked.path).unwrap().permissions();
    perms.set_mode(0o644);
    std::fs::set_permissions(&locked.path, perms).unwrap();

    assert_eq!(default_report.groups.len(), 1);
    assert_eq!(default_report.groups[0].files.len(), 2);
    assert_eq!(default_report.warnings.len(), 1);
    assert!(matches!(strict_res, Err(DedupError::Open { .. })));
}

#[test]
fn plan_deletion_with_multiple_reference_files_never_deletes_any_reference_file() {
    let mut ref_old = fake_file("/ref/old.bin", 100, 1_000, 1);
    ref_old.is_reference = true;
    let mut ref_new = fake_file("/ref/new.bin", 100, 2_000, 2);
    ref_new.is_reference = true;
    let disp_a = fake_file("/downloads/a.bin", 100, 3_000, 3);
    let disp_b = fake_file("/downloads/b.bin", 100, 4_000, 4);

    // Even with KeepPolicy::Newest (where downloads/b.bin is newest),
    // the keeper MUST be picked from reference files (ref_new), and ref_old MUST NOT be deleted.
    let plan = plan_deletion(
        vec![DuplicateGroup {
            files: vec![
                ref_old.clone(),
                ref_new.clone(),
                disp_a.clone(),
                disp_b.clone(),
            ],
        }],
        KeepPolicy::Newest,
    );

    assert_eq!(plan.groups.len(), 1);
    assert_eq!(plan.groups[0].keeper.path, ref_new.path);
    let deleted: Vec<PathBuf> = plan.groups[0]
        .to_delete
        .iter()
        .map(|f| f.path.clone())
        .collect();
    assert_eq!(deleted, vec![disp_a.path, disp_b.path]);
    assert!(!deleted.contains(&ref_old.path));
}

#[test]
fn plan_deletion_handles_empty_input_and_single_file_groups() {
    assert!(plan_deletion(vec![], KeepPolicy::Newest).groups.is_empty());

    let solo = fake_file("/tmp/only.bin", 100, 1_000, 1);
    let plan = plan_deletion(
        vec![DuplicateGroup { files: vec![solo] }],
        KeepPolicy::Oldest,
    );
    assert!(plan.groups.is_empty());
}

#[test]
fn created_keep_policy_falls_back_to_modified_when_created_is_none() {
    let a = fake_file("/tmp/a.bin", 100, 1_000, 1);
    let b = fake_file("/tmp/b.bin", 100, 2_000, 2);
    assert!(a.created.is_none() && b.created.is_none());

    let newest = plan_deletion(
        vec![DuplicateGroup {
            files: vec![a.clone(), b.clone()],
        }],
        KeepPolicy::NewestCreated,
    );
    let oldest = plan_deletion(
        vec![DuplicateGroup {
            files: vec![a.clone(), b.clone()],
        }],
        KeepPolicy::OldestCreated,
    );

    assert_eq!(newest.groups[0].keeper.path, b.path);
    assert_eq!(oldest.groups[0].keeper.path, a.path);
}

#[test]
fn prefer_keep_pattern_takes_precedence_over_prefer_delete_pattern() {
    // Matches BOTH prefer_keep and prefer_delete: prefer_keep wins.
    let both = fake_file("/originals/photo_copy.jpg", 100, 1_000, 1);
    let plain = fake_file("/incoming/photo.jpg", 100, 2_000, 2);

    let strategy = KeepStrategy::from(KeepPolicy::Newest)
        .with_prefer_keep_patterns(vec![PathPattern::parse("**/originals/**").unwrap()])
        .with_prefer_delete_patterns(vec![PathPattern::parse("*copy*").unwrap()]);

    let plan = plan_deletion_with_strategy(
        vec![DuplicateGroup {
            files: vec![both.clone(), plain],
        }],
        &strategy,
    );

    assert_eq!(plan.groups[0].keeper.path, both.path);
}

// ====================================================================
// 6. Plan sorting, top-N truncation, and ScanStats
// ====================================================================

#[test]
fn deletion_plan_sort_supports_all_sort_criteria_reverse_and_truncate_top() {
    // Group A: size 100, 3 duplicates (reclaimable = 300), mtime = 1000, path = "/m/a.bin"
    let ga = DeletionGroup {
        keeper: fake_file("/m/a.bin", 100, 1_000, 1),
        to_delete: vec![
            fake_file("/m/a1.bin", 100, 1_000, 2),
            fake_file("/m/a2.bin", 100, 1_000, 3),
            fake_file("/m/a3.bin", 100, 1_000, 4),
        ],
    };
    // Group B: size 500, 1 duplicate (reclaimable = 500), mtime = 3000, path = "/z/b.bin"
    let gb = DeletionGroup {
        keeper: fake_file("/z/b.bin", 500, 3_000, 5),
        to_delete: vec![fake_file("/z/b1.bin", 500, 3_000, 6)],
    };
    // Group C: size 200, 2 duplicates (reclaimable = 400), mtime = 2000, path = "/a/c.bin"
    let gc = DeletionGroup {
        keeper: fake_file("/a/c.bin", 200, 2_000, 7),
        to_delete: vec![
            fake_file("/a/c1.bin", 200, 2_000, 8),
            fake_file("/a/c2.bin", 200, 2_000, 9),
        ],
    };

    let mut plan = DeletionPlan {
        groups: vec![ga, gb, gc],
    };
    fn keepers(p: &DeletionPlan) -> Vec<&str> {
        p.groups
            .iter()
            .map(|g| g.keeper.path.to_str().unwrap())
            .collect()
    }

    plan.sort(SortBy::Reclaimable, false);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/a/c.bin", "/m/a.bin"]);
    plan.sort(SortBy::Reclaimable, true);
    assert_eq!(keepers(&plan), vec!["/m/a.bin", "/a/c.bin", "/z/b.bin"]);

    plan.sort(SortBy::Size, false);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/a/c.bin", "/m/a.bin"]);
    plan.sort(SortBy::Size, true);
    assert_eq!(keepers(&plan), vec!["/m/a.bin", "/a/c.bin", "/z/b.bin"]);

    plan.sort(SortBy::Count, false);
    assert_eq!(keepers(&plan), vec!["/m/a.bin", "/a/c.bin", "/z/b.bin"]);
    plan.sort(SortBy::Count, true);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/a/c.bin", "/m/a.bin"]);

    plan.sort(SortBy::Path, false);
    assert_eq!(keepers(&plan), vec!["/a/c.bin", "/m/a.bin", "/z/b.bin"]);
    plan.sort(SortBy::Path, true);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/m/a.bin", "/a/c.bin"]);

    plan.sort(SortBy::Mtime, false);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/a/c.bin", "/m/a.bin"]);
    plan.sort(SortBy::Mtime, true);
    assert_eq!(keepers(&plan), vec!["/m/a.bin", "/a/c.bin", "/z/b.bin"]);

    plan.sort(SortBy::Reclaimable, false);
    plan.truncate_top(2);
    assert_eq!(keepers(&plan), vec!["/z/b.bin", "/a/c.bin"]);
    plan.truncate_top(0);
    assert!(plan.groups.is_empty());
}

#[test]
fn scan_report_populates_stage_candidate_counts_in_stats() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "unique_1.bin", b"u");
    write_file(dir.path(), "unique_2.bin", b"uniq");
    write_file(dir.path(), "dup_a.bin", b"same_content");
    write_file(dir.path(), "dup_b.bin", b"same_content");

    let report = Deduper::new(ScanConfig::new(dir.path())).scan().unwrap();
    assert_eq!(report.stats.discovered_files, 4);
    assert_eq!(report.stats.size_candidates, 2);
    assert_eq!(report.stats.fingerprint_candidates, 2);
}

#[test]
fn scan_supports_blake3_sha256_and_xxh3_across_small_and_large_files() {
    let dir = tempdir().unwrap();
    // Small duplicates (< 192 KiB)
    write_file(dir.path(), "small_1.bin", b"small dup content");
    write_file(dir.path(), "small_2.bin", b"small dup content");
    // Large duplicates (> 192 KiB) plus a same-size file differing only in the unsampled gap
    let base = vec![0x33u8; 300 * 1024];
    let mut gap_diff = base.clone();
    gap_diff[70 * 1024] = 0x99;
    write_file(dir.path(), "large_1.bin", &base);
    write_file(dir.path(), "large_2.bin", &base);
    write_file(dir.path(), "large_diff.bin", &gap_diff);

    for algo in [
        HashAlgorithm::Blake3,
        HashAlgorithm::Sha256,
        HashAlgorithm::Xxh3,
    ] {
        let report = Deduper::new(ScanConfig::new(dir.path()).with_hash_algorithm(algo))
            .scan()
            .unwrap();
        assert_eq!(report.groups.len(), 2, "algo {algo} should find 2 groups");
        assert_eq!(report.groups[0].files.len(), 2);
        assert_eq!(report.groups[1].files.len(), 2);
    }
}

#[test]
fn persistent_hash_cache_accelerates_warm_scans_invalidates_on_change_and_handles_corruption() {
    let dir = tempdir().unwrap();
    let cache_dir = tempdir().unwrap();
    let cache_path = cache_dir.path().join("deduper.cache");

    // Mix of small (< 192 KiB) and large (> 192 KiB) duplicates to exercise both
    // fingerprint and full-hash cache slots.
    let large = vec![0x5Au8; 250 * 1024];
    write_file(dir.path(), "small_a.bin", b"hello cache");
    write_file(dir.path(), "small_b.bin", b"hello cache");
    write_file(dir.path(), "large_a.bin", &large);
    write_file(dir.path(), "large_b.bin", &large);

    // Cold scan: all lookups miss and populate the cache file on disk.
    let cfg = ScanConfig::new(dir.path()).with_cache_path(&cache_path);
    let cold = Deduper::new(cfg.clone()).scan().unwrap();
    assert_eq!(cold.groups.len(), 2);
    assert_eq!(cold.stats.cache_hits, 0);
    assert_eq!(cold.stats.cache_misses, 6); // 2 small (fp/full) + 2 large fp + 2 large full
    assert!(cache_path.exists());
    assert_eq!(HashCache::load(&cache_path).unwrap().len(), 6);

    // Warm scan: every lookup hits with zero misses.
    let warm = Deduper::new(cfg.clone()).scan().unwrap();
    assert_eq!(warm.groups.len(), 2);
    assert_eq!(warm.stats.cache_hits, 6);
    assert_eq!(warm.stats.cache_misses, 0);

    // Switching algorithm misses (never reuses BLAKE3 digests for SHA-256).
    let sha_report = Deduper::new(cfg.clone().with_hash_algorithm(HashAlgorithm::Sha256))
        .scan()
        .unwrap();
    assert_eq!(sha_report.groups.len(), 2);
    assert_eq!(sha_report.stats.cache_hits, 0);
    assert_eq!(sha_report.stats.cache_misses, 6);

    // Modifying one small duplicate invalidates its cache entry and removes the duplicate match.
    std::fs::write(dir.path().join("small_b.bin"), b"HELLO CACHE").unwrap();
    let after_edit = Deduper::new(cfg.clone()).scan().unwrap();
    assert_eq!(after_edit.groups.len(), 1);
    assert!(after_edit.stats.cache_misses >= 1);

    // Corrupt cache file: non-strict warns and recovers; strict fails.
    std::fs::write(&cache_path, b"corrupt cache bytes").unwrap();
    let recovered = Deduper::new(cfg.clone()).scan().unwrap();
    assert_eq!(recovered.groups.len(), 1);
    assert_eq!(recovered.warnings.len(), 1);

    std::fs::write(&cache_path, b"corrupt cache bytes").unwrap();
    let strict_err = Deduper::new(cfg.with_strict(true)).scan().unwrap_err();
    assert!(matches!(strict_err, DedupError::CacheIo { .. }));
}
