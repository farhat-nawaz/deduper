mod cli;

use clap::Parser;
use deduper::{Action, Deduper, ScanConfig};

use crate::cli::output::{render_execution, render_plan};
use crate::cli::progress::TerminalObserver;
use crate::cli::prompt::confirm_deletion;

fn main() -> anyhow::Result<()> {
    let options = cli::Options::parse();
    let skip_confirmation = options.yes;
    let config: ScanConfig = options.into();
    let action = config.action;

    let observer = TerminalObserver::new();
    let deduper = Deduper::new(config).with_observer(&observer);

    let report = deduper.scan()?;
    let warning_count = report.warnings.len();
    let plan = deduper.plan(report);
    render_plan(&plan, warning_count);

    if action == Action::Delete && plan.total_deletable_files() > 0 {
        if !skip_confirmation && !confirm_deletion(&plan)? {
            println!("Aborted. No files were deleted.");
            return Ok(());
        }

        let execution = deduper.execute(&plan)?;
        render_execution(&execution);
    }

    Ok(())
}
