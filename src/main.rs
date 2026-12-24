mod cli;

use clap::Parser;
use deduper::{Action, Deduper, ScanConfig};

use crate::cli::output::{render_execution, render_plan};
use crate::cli::progress::TerminalObserver;

fn main() -> anyhow::Result<()> {
    let options = cli::Options::parse();
    let config: ScanConfig = options.into();
    let action = config.action;

    let observer = TerminalObserver::new();
    let deduper = Deduper::new(config).with_observer(&observer);

    let report = deduper.scan()?;
    let plan = deduper.plan(report);
    render_plan(&plan);

    if action == Action::Delete {
        let execution = deduper.execute(&plan)?;
        render_execution(&execution);
    }

    Ok(())
}
