use std::cmp::Reverse;
use std::path::PathBuf;

use crate::config::KeepPolicy;
use crate::error::{DedupError, DedupResult};
use crate::events::{Observer, Phase, ScanEvent};
use crate::fs::FileInfo;
use crate::fs::ops::{file_identity_is_preserved, remove_verified_file};
use crate::pipeline::DuplicateGroup;

/// A planned action for a single duplicate group: one keeper and the files to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletionGroup {
    pub keeper: FileInfo,
    pub to_delete: Vec<FileInfo>,
}

impl DeletionGroup {
    pub fn reclaimable_size(&self) -> u64 {
        self.to_delete.iter().map(|file| file.size).sum()
    }
}

/// Complete removal plan generated from confirmed duplicate groups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeletionPlan {
    pub groups: Vec<DeletionGroup>,
}

impl DeletionPlan {
    pub fn total_deletable_files(&self) -> usize {
        self.groups.iter().map(|group| group.to_delete.len()).sum()
    }

    pub fn total_reclaimable_bytes(&self) -> u64 {
        self.groups
            .iter()
            .map(DeletionGroup::reclaimable_size)
            .sum()
    }
}

/// Reason a scheduled deletion was skipped during execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The target file changed, vanished, or was replaced since discovery.
    IdentityChanged,
    /// The group's keeper changed or vanished, so its duplicates were spared to prevent data loss.
    KeeperChanged,
}

/// Record of a file that was skipped instead of deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedFile {
    pub path: PathBuf,
    pub reason: SkipReason,
}

/// Per-group outcome recorded during execution of a [`DeletionPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedGroupReport {
    pub keeper: PathBuf,
    pub removed: Vec<PathBuf>,
    pub skipped: Vec<SkippedFile>,
}

/// Summary report returned after executing a [`DeletionPlan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionReport {
    pub groups: Vec<DeletedGroupReport>,
    pub deleted_count: usize,
    pub skipped_count: usize,
    pub reclaimed_bytes: u64,
}

/// Builds a deterministic [`DeletionPlan`] by selecting one keeper per
/// duplicate group according to `policy` and scheduling the remaining files
/// for deletion. Groups are ordered by reclaimable space descending, then by
/// keeper path ascending.
pub fn plan_deletion(duplicates: Vec<DuplicateGroup>, policy: KeepPolicy) -> DeletionPlan {
    let mut groups = Vec::with_capacity(duplicates.len());

    for mut group in duplicates {
        let keeper_idx = choose_keeper_index(&group.files, policy);
        let keeper = group.files.remove(keeper_idx);
        group.files.retain(|file| file.path != keeper.path);
        group.files.sort_by(|a, b| a.path.cmp(&b.path));

        groups.push(DeletionGroup {
            keeper,
            to_delete: group.files,
        });
    }

    groups.sort_by(|a, b| {
        Reverse(a.reclaimable_size())
            .cmp(&Reverse(b.reclaimable_size()))
            .then_with(|| a.keeper.path.cmp(&b.keeper.path))
    });

    DeletionPlan { groups }
}

fn choose_keeper_index(files: &[FileInfo], policy: KeepPolicy) -> usize {
    match policy {
        KeepPolicy::Newest => files
            .iter()
            .enumerate()
            .max_by_key(|(_, file)| (file.modified, Reverse(&file.path)))
            .map(|(idx, _)| idx)
            .expect("duplicate group must contain at least one file"),
        KeepPolicy::Oldest => files
            .iter()
            .enumerate()
            .min_by_key(|(_, file)| (file.modified, &file.path))
            .map(|(idx, _)| idx)
            .expect("duplicate group must contain at least one file"),
    }
}

/// Executes a [`DeletionPlan`], re-verifying both the keeper and each target
/// file before removal. Files whose identity changed (or whose keeper changed)
/// are skipped and recorded in the returned [`ExecutionReport`].
pub fn execute_deletion_plan(
    plan: &DeletionPlan,
    observer: &dyn Observer,
) -> DedupResult<ExecutionReport> {
    observer.on_event(ScanEvent::PhaseStarted(Phase::Execute));

    let mut report = ExecutionReport::default();

    for group in &plan.groups {
        let mut removed = Vec::with_capacity(group.to_delete.len());
        let mut skipped = Vec::new();

        for (idx, file) in group.to_delete.iter().enumerate() {
            if !file_identity_is_preserved(&group.keeper) {
                for remaining in &group.to_delete[idx..] {
                    observer.on_event(ScanEvent::FileSkipped {
                        path: &remaining.path,
                        reason: SkipReason::KeeperChanged,
                    });
                    skipped.push(SkippedFile {
                        path: remaining.path.clone(),
                        reason: SkipReason::KeeperChanged,
                    });
                    report.skipped_count += 1;
                }
                break;
            }

            observer.on_event(ScanEvent::ProcessingFile(&file.path));
            match remove_verified_file(file) {
                Ok(()) => {
                    observer.on_event(ScanEvent::FileDeleted(&file.path));
                    removed.push(file.path.clone());
                    report.deleted_count += 1;
                    report.reclaimed_bytes += file.size;
                }
                Err(DedupError::IdentityChanged { path }) => {
                    observer.on_event(ScanEvent::FileSkipped {
                        path: &path,
                        reason: SkipReason::IdentityChanged,
                    });
                    skipped.push(SkippedFile {
                        path,
                        reason: SkipReason::IdentityChanged,
                    });
                    report.skipped_count += 1;
                }
                Err(err) => return Err(err),
            }
        }

        report.groups.push(DeletedGroupReport {
            keeper: group.keeper.path.clone(),
            removed,
            skipped,
        });
    }

    observer.on_event(ScanEvent::PhaseFinished(Phase::Execute));
    Ok(report)
}
