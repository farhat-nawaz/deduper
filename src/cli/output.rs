use deduper::{Action, DeletionPlan, ExecutionReport, HardlinkGroup, SkipReason};

fn plan_verb(action: &Action) -> &'static str {
    match action {
        Action::DryRun | Action::Delete => "DELETE",
        Action::Trash => "TRASH ",
        Action::MoveTo { .. } => "MOVE  ",
        Action::Hardlink => "HLINK ",
        Action::Symlink { .. } => "SLINK ",
        Action::Reflink => "RFLINK",
    }
}

fn execution_verb(action: &Action) -> &'static str {
    match action {
        Action::DryRun | Action::Delete => "Removed",
        Action::Trash => "Trashed",
        Action::MoveTo { .. } => "Moved",
        Action::Hardlink => "Hardlinked",
        Action::Symlink { .. } => "Symlinked",
        Action::Reflink => "Reflinked",
    }
}

pub fn render_plan(plan: &DeletionPlan, action: &Action, warning_count: usize) {
    let verb = plan_verb(action);

    println!();
    for group in &plan.groups {
        println!("Duplicate Group:");
        println!("  KEEP    {}", group.keeper.path.display());

        for file in &group.to_delete {
            println!("  {verb}  {}", file.path.display());
        }

        let group_reclaimable_bytes = group.reclaimable_size();
        println!();
        println!(
            "  {} file(s), {} reclaimable",
            group.to_delete.len(),
            format_size(group_reclaimable_bytes)
        );
        println!();
    }

    println!("SUMMARY:");
    println!("  Duplicate Groups:  {}", plan.groups.len());
    println!("  Files to delete:   {}", plan.total_deletable_files());
    println!(
        "  Reclaimable Space: {}",
        format_size(plan.total_reclaimable_bytes())
    );
    if warning_count > 0 {
        println!("  Skipped (errors):  {warning_count}");
    }
}

pub fn render_hardlinks(hardlinks: &[HardlinkGroup]) {
    if hardlinks.is_empty() {
        return;
    }

    println!("\nHardlink Groups (same inode, 0 B reclaimable):");
    for group in hardlinks {
        println!(
            "  Inode {}:{} ({}):",
            group.identity.dev,
            group.identity.ino,
            format_size(group.size)
        );
        for path in &group.paths {
            println!("    LINK    {}", path.display());
        }
    }
}

pub fn render_execution(report: &ExecutionReport) {
    let verb = execution_verb(&report.action);

    for group in &report.groups {
        println!("Group Keeper: '{}'", group.keeper.display());
        for path in &group.removed {
            println!("  {verb} '{}'", path.display());
        }
        for skipped in &group.skipped {
            let reason = match skipped.reason {
                SkipReason::IdentityChanged => "file changed since discovery",
                SkipReason::KeeperChanged => "keeper changed or missing since discovery",
            };
            println!("  Skipped '{}' ({reason})", skipped.path.display());
        }
    }

    if !report.pruned_dirs.is_empty() {
        println!("\nPruned {} empty director(ies):", report.pruned_dirs.len());
        for dir in &report.pruned_dirs {
            println!("  Removed dir '{}'", dir.display());
        }
    }

    if report.skipped_count > 0 {
        println!(
            "\nCompleted: {} processed ({} reclaimed), {} skipped.",
            report.deleted_count,
            format_size(report.reclaimed_bytes),
            report.skipped_count
        );
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];

    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut size = bytes as f64;
    let mut unit = 0;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    format!("{size:.2} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_across_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.00 KiB");
        assert_eq!(format_size(1536), "1.50 KiB");
        assert_eq!(format_size(1024 * 1024), "1.00 MiB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(format_size(1024_u64.pow(4)), "1.00 TiB");
    }

    #[test]
    fn caps_unit_scaling_at_tib() {
        assert_eq!(format_size(2 * 1024_u64.pow(5)), "2048.00 TiB");
    }
}
