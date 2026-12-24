use deduper::{DeletionPlan, ExecutionReport};

pub fn render_plan(plan: &DeletionPlan) {
    println!();
    for group in &plan.groups {
        println!("Duplicate Group:");
        println!("  KEEP    {}", group.keeper.path.display());

        for file in &group.to_delete {
            println!("  DELETE  {}", file.path.display());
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
}

pub fn render_execution(report: &ExecutionReport) {
    for group in &report.groups {
        println!("Group Keeper: '{}'", group.keeper.display());
        for path in &group.removed {
            println!("  Removed '{}'", path.display());
        }
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];

    let mut size = bytes as f64;
    let mut unit = 0;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    format!("{:.2} {}", size, UNITS[unit])
}
