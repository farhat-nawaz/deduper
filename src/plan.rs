use std::path::PathBuf;

use crate::config::KeepPolicy;
use crate::error::DedupResult;
use crate::events::{Observer, Phase, ScanEvent};
use crate::fs::{FileInfo, ops::remove_verified_file};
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

/// Per-group outcome recorded during execution of a [`DeletionPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedGroupReport {
    pub keeper: PathBuf,
    pub removed: Vec<PathBuf>,
}

/// Summary report returned after executing a [`DeletionPlan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionReport {
    pub groups: Vec<DeletedGroupReport>,
    pub deleted_count: usize,
    pub reclaimed_bytes: u64,
}

/// Builds a [`DeletionPlan`] by selecting one keeper per duplicate group
/// according to `policy` and scheduling the remaining files for deletion.
pub fn plan_deletion(duplicates: Vec<DuplicateGroup>, policy: KeepPolicy) -> DeletionPlan {
    let mut groups = Vec::with_capacity(duplicates.len());

    for mut group in duplicates {
        let keeper_idx = choose_keeper_index(&group.files, policy);
        let keeper = group.files.remove(keeper_idx);
        group.files.retain(|file| file.path != keeper.path);

        groups.push(DeletionGroup {
            keeper,
            to_delete: group.files,
        });
    }

    DeletionPlan { groups }
}

fn choose_keeper_index(files: &[FileInfo], policy: KeepPolicy) -> usize {
    match policy {
        KeepPolicy::Newest => files
            .iter()
            .enumerate()
            .max_by_key(|(_, file)| (file.modified, &file.path))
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

/// Executes a [`DeletionPlan`], verifying each file's identity before removing it.
pub fn execute_deletion_plan(
    plan: &DeletionPlan,
    observer: &dyn Observer,
) -> DedupResult<ExecutionReport> {
    observer.on_event(ScanEvent::PhaseStarted(Phase::Execute));

    let mut report = ExecutionReport::default();

    for group in &plan.groups {
        let mut removed = Vec::with_capacity(group.to_delete.len());

        for file in &group.to_delete {
            remove_verified_file(file)?;
            observer.on_event(ScanEvent::FileDeleted(&file.path));
            removed.push(file.path.clone());
            report.deleted_count += 1;
            report.reclaimed_bytes += file.size;
        }

        report.groups.push(DeletedGroupReport {
            keeper: group.keeper.path.clone(),
            removed,
        });
    }

    observer.on_event(ScanEvent::PhaseFinished(Phase::Execute));
    Ok(report)
}
