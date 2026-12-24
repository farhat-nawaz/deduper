use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deduper::{
    Action, DedupError, Deduper, DeletionGroup, DeletionPlan, DuplicateGroup, FileIdentity,
    FileInfo, FileSize, KeepPolicy, NoopObserver, Phase, ScanConfig, ScanEvent,
    execute_deletion_plan, plan_deletion,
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
        identity: FileIdentity { dev: 1, ino },
    }
}

// ====================================================================
// 1. FileSize parsing
// ====================================================================

#[test]
fn parses_supported_file_size_units() {
    assert_eq!("0B".parse::<FileSize>().unwrap().bytes(), 0);
    assert_eq!("512b".parse::<FileSize>().unwrap().bytes(), 512);
    assert_eq!("1KB".parse::<FileSize>().unwrap().bytes(), 1024);
    assert_eq!("2KiB".parse::<FileSize>().unwrap().bytes(), 2048);
    assert_eq!("1mb".parse::<FileSize>().unwrap().bytes(), 1_048_576);
    assert_eq!("1MiB".parse::<FileSize>().unwrap().bytes(), 1_048_576);
    assert_eq!(
        "2GB".parse::<FileSize>().unwrap().bytes(),
        2 * 1_073_741_824
    );
    assert_eq!("1gib".parse::<FileSize>().unwrap().bytes(), 1_073_741_824);
}

#[test]
fn rejects_invalid_file_sizes() {
    assert!("500".parse::<FileSize>().is_err());
    assert!("".parse::<FileSize>().is_err());
    assert!("MB".parse::<FileSize>().is_err());
    assert!("-10MB".parse::<FileSize>().is_err());
    assert!("10XB".parse::<FileSize>().is_err());
    assert!("99999999999999999999GB".parse::<FileSize>().is_err());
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
fn execute_deletion_plan_aborts_if_target_changed_on_disk() {
    let dir = tempdir().unwrap();
    let keeper = write_file(dir.path(), "keeper.bin", b"identical bytes");
    let dup = write_file(dir.path(), "dup.bin", b"identical bytes");

    let plan = DeletionPlan {
        groups: vec![DeletionGroup {
            keeper: keeper.clone(),
            to_delete: vec![dup.clone()],
        }],
    };

    std::fs::write(&dup.path, b"modified before deletion").unwrap();

    let result = execute_deletion_plan(&plan, &NoopObserver);
    assert!(matches!(result, Err(DedupError::IdentityChanged { .. })));
    assert!(dup.path.exists());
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

    let started_phases = RefCell::new(Vec::new());
    let deleted_paths = RefCell::new(Vec::new());
    let observer = |event: ScanEvent<'_>| match event {
        ScanEvent::PhaseStarted(phase) => started_phases.borrow_mut().push(phase),
        ScanEvent::FileDeleted(path) => deleted_paths.borrow_mut().push(path.to_path_buf()),
        ScanEvent::ProcessingFile(_) | ScanEvent::PhaseFinished(_) => {}
    };

    let config = ScanConfig::new(dir.path()).with_action(Action::Delete);
    let (plan, execution) = Deduper::new(config).with_observer(&observer).run().unwrap();

    let report = execution.expect("delete action should return an ExecutionReport");
    assert_eq!(plan.groups.len(), 1);
    assert_eq!(report.deleted_count, 1);
    assert_eq!(deleted_paths.borrow().len(), 1);
    assert_eq!(
        *started_phases.borrow(),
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
