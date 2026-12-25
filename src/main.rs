mod cli;

use std::io;
use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use deduper::{Action, Deduper, PlanManifest, ScanConfig, execute_plan};

use crate::cli::config_file::{apply_config_to_options, load_effective_config};
use crate::cli::output::{OutputFormat, render_execution, render_plan, render_verbose_stats};
use crate::cli::progress::TerminalObserver;
use crate::cli::prompt::{confirm_action, select_plan_interactively};

/// Exit code returned when `--check` / `--exit-code` finds duplicates.
const EXIT_DUPLICATES_FOUND: u8 = 2;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let mut options = cli::Options::parse();

    if let Some(shell) = options.generate_completions {
        let mut cmd = cli::Options::command();
        let bin_name = cmd.get_name().to_string();
        clap_complete::generate(shell, &mut cmd, bin_name, &mut io::stdout());
        return Ok(ExitCode::SUCCESS);
    }

    if options.generate_man {
        let cmd = cli::Options::command();
        clap_mangen::Man::new(cmd).render(&mut io::stdout())?;
        return Ok(ExitCode::SUCCESS);
    }

    let cwd = std::env::current_dir()?;
    let cfg = load_effective_config(options.config.as_deref(), options.no_config, &cwd)?;
    apply_config_to_options(&mut options, &cfg)?;

    let skip_confirmation = options.yes;
    let interactive = options.interactive;
    let export_plan_path = options.export_plan.clone();
    let apply_plan_path = options.apply_plan.clone();
    let output_script_path = options.output_script.clone();
    let prune_empty_dirs = options.prune_empty_dirs;
    let sort_by = options.sort_by();
    let reverse = options.reverse;
    let top = options.top;
    let check_mode = options.check;
    let no_progress = options.no_progress;
    let requested_action = options.action();
    let output_opts = options.output_options();

    let observer = TerminalObserver::new(no_progress, output_opts.quiet);

    let (roots, mut plan, hardlinks, warning_count, scan_stats, effective_action) =
        if let Some(plan_path) = apply_plan_path {
            let manifest = PlanManifest::load_json(&plan_path)?;
            let action = if requested_action.is_mutating() || output_script_path.is_some() {
                requested_action
            } else {
                Action::Delete
            };
            (manifest.roots, manifest.plan, Vec::new(), 0, None, action)
        } else {
            let config: ScanConfig = options.try_into()?;
            let roots = config.roots.clone();
            let deduper = Deduper::new(config).with_observer(&observer);

            let report = deduper.scan()?;
            let warning_count = report.warnings.len();
            let hardlinks = report.hardlinks.clone();
            let stats = report.stats.clone();
            let plan = if interactive {
                select_plan_interactively(report.groups)?
            } else {
                deduper.plan(report)
            };
            (
                roots,
                plan,
                hardlinks,
                warning_count,
                Some(stats),
                requested_action,
            )
        };

    plan.sort(sort_by, reverse);
    if let Some(limit) = top {
        plan.truncate_top(limit);
    }

    render_plan(
        &plan,
        &hardlinks,
        &effective_action,
        warning_count,
        output_opts,
    )?;

    if output_opts.verbose
        && let Some(stats) = &scan_stats
    {
        render_verbose_stats(stats);
    }

    let mut wrote_artifact = false;
    if let Some(export_path) = export_plan_path {
        plan.export_json(&roots, &export_path)?;
        if !output_opts.quiet && output_opts.format == OutputFormat::Human {
            println!("\nExported plan to '{}'.", export_path.display());
        }
        wrote_artifact = true;
    }

    if let Some(script_path) = output_script_path {
        plan.write_shell_script(&effective_action, &roots, &script_path)?;
        if !output_opts.quiet && output_opts.format == OutputFormat::Human {
            println!("\nWrote shell script to '{}'.", script_path.display());
        }
        wrote_artifact = true;
    }

    if wrote_artifact {
        return Ok(exit_code_for_plan(&plan, check_mode));
    }

    if effective_action.is_mutating() && plan.total_deletable_files() > 0 {
        if !skip_confirmation && !confirm_action(&plan, &effective_action)? {
            if !output_opts.quiet && output_opts.format == OutputFormat::Human {
                println!("Aborted. No files were modified.");
            }
            return Ok(exit_code_for_plan(&plan, check_mode));
        }

        let execution = execute_plan(
            &plan,
            &effective_action,
            &roots,
            prune_empty_dirs,
            &observer,
        )?;
        render_execution(&execution, output_opts);
    }

    Ok(exit_code_for_plan(&plan, check_mode))
}

fn exit_code_for_plan(plan: &deduper::DeletionPlan, check_mode: bool) -> ExitCode {
    if check_mode && plan.total_deletable_files() > 0 {
        ExitCode::from(EXIT_DUPLICATES_FOUND)
    } else {
        ExitCode::SUCCESS
    }
}
