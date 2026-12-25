mod cli;

use clap::Parser;
use deduper::{Action, Deduper, PlanManifest, ScanConfig, execute_plan};

use crate::cli::output::{render_execution, render_plan};
use crate::cli::progress::TerminalObserver;
use crate::cli::prompt::{confirm_action, select_plan_interactively};

fn main() -> anyhow::Result<()> {
    let options = cli::Options::parse();
    let skip_confirmation = options.yes;
    let interactive = options.interactive;
    let export_plan_path = options.export_plan.clone();
    let apply_plan_path = options.apply_plan.clone();
    let output_script_path = options.output_script.clone();
    let prune_empty_dirs = options.prune_empty_dirs;
    let requested_action = options.action();

    let observer = TerminalObserver::new();

    let (root_dir, plan, warning_count, effective_action) = if let Some(plan_path) = apply_plan_path
    {
        let manifest = PlanManifest::load_json(&plan_path)?;
        let action = if requested_action.is_mutating() || output_script_path.is_some() {
            requested_action
        } else {
            Action::Delete
        };
        (manifest.root_dir, manifest.plan, 0, action)
    } else {
        let config: ScanConfig = options.into();
        let root_dir = config.root_dir.clone();
        let deduper = Deduper::new(config).with_observer(&observer);

        let report = deduper.scan()?;
        let warning_count = report.warnings.len();
        let plan = if interactive {
            select_plan_interactively(report.groups)?
        } else {
            deduper.plan(report)
        };
        (root_dir, plan, warning_count, requested_action)
    };

    render_plan(&plan, &effective_action, warning_count);

    let mut wrote_artifact = false;
    if let Some(export_path) = export_plan_path {
        plan.export_json(&root_dir, &export_path)?;
        println!("\nExported plan to '{}'.", export_path.display());
        wrote_artifact = true;
    }

    if let Some(script_path) = output_script_path {
        plan.write_shell_script(&effective_action, &root_dir, &script_path)?;
        println!("\nWrote shell script to '{}'.", script_path.display());
        wrote_artifact = true;
    }

    if wrote_artifact {
        return Ok(());
    }

    if effective_action.is_mutating() && plan.total_deletable_files() > 0 {
        if !skip_confirmation && !confirm_action(&plan, &effective_action)? {
            println!("Aborted. No files were modified.");
            return Ok(());
        }

        let execution = execute_plan(
            &plan,
            &effective_action,
            &root_dir,
            prune_empty_dirs,
            &observer,
        )?;
        render_execution(&execution);
    }

    Ok(())
}
