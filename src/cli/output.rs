use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use deduper::{Action, DeletionPlan, ExecutionReport, HardlinkGroup, ScanStats, SkipReason};
use serde::Serialize;

const ANSI_RESET: &str = "\x1b[0m";
const ANSI_BOLD: &str = "\x1b[1m";
const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_RED: &str = "\x1b[31m";
const ANSI_YELLOW: &str = "\x1b[33m";
const ANSI_CYAN: &str = "\x1b[36m";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputFormat {
    #[default]
    Human,
    Json,
    Jsonl,
    Csv,
    Paths,
    Null,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SizeUnitMode {
    #[default]
    Binary,
    Si,
    Bytes,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OutputOptions {
    pub format: OutputFormat,
    pub unit_mode: SizeUnitMode,
    pub summary_only: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub use_color: bool,
}

/// Resolves whether ANSI color codes should be emitted based on `--color`,
/// terminal status, and the `NO_COLOR` convention.
pub fn resolve_color(choice: ColorChoice, is_tty: bool, no_color_set: bool) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => is_tty && !no_color_set,
    }
}

pub fn resolve_stdout_color(choice: ColorChoice) -> bool {
    let no_color_set = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    resolve_color(choice, io::stdout().is_terminal(), no_color_set)
}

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

fn plan_verb_trimmed(action: &Action) -> &'static str {
    plan_verb(action).trim()
}

fn action_color(action: &Action) -> &'static str {
    match action {
        Action::DryRun | Action::Delete => ANSI_RED,
        Action::Trash | Action::MoveTo { .. } => ANSI_YELLOW,
        Action::Hardlink | Action::Symlink { .. } | Action::Reflink => ANSI_CYAN,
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

#[derive(Serialize)]
struct JsonSummary {
    duplicate_groups: usize,
    files_to_delete: usize,
    reclaimable_bytes: u64,
    warnings: usize,
    hardlink_groups: usize,
}

#[derive(Serialize)]
struct JsonGroup<'a> {
    keeper: &'a PathBuf,
    to_delete: Vec<&'a PathBuf>,
    file_size: u64,
    reclaimable_bytes: u64,
}

#[derive(Serialize)]
struct JsonHardlinkGroup<'a> {
    dev: u64,
    ino: u64,
    size: u64,
    paths: &'a [PathBuf],
}

#[derive(Serialize)]
struct JsonReport<'a> {
    summary: JsonSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    groups: Option<Vec<JsonGroup<'a>>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hardlinks: Vec<JsonHardlinkGroup<'a>>,
}

pub fn render_plan(
    plan: &DeletionPlan,
    hardlinks: &[HardlinkGroup],
    action: &Action,
    warning_count: usize,
    opts: OutputOptions,
) -> io::Result<()> {
    let stdout = io::stdout();
    let mut handle = stdout.lock();
    render_plan_to(&mut handle, plan, hardlinks, action, warning_count, opts)?;
    handle.flush()
}

pub fn render_plan_to<W: Write>(
    writer: &mut W,
    plan: &DeletionPlan,
    hardlinks: &[HardlinkGroup],
    action: &Action,
    warning_count: usize,
    opts: OutputOptions,
) -> io::Result<()> {
    match opts.format {
        OutputFormat::Human => {
            if opts.quiet {
                return Ok(());
            }
            render_human_plan(writer, plan, hardlinks, action, warning_count, opts)
        }
        OutputFormat::Json => {
            let summary = JsonSummary {
                duplicate_groups: plan.groups.len(),
                files_to_delete: plan.total_deletable_files(),
                reclaimable_bytes: plan.total_reclaimable_bytes(),
                warnings: warning_count,
                hardlink_groups: hardlinks.len(),
            };
            let groups = if opts.summary_only {
                None
            } else {
                Some(
                    plan.groups
                        .iter()
                        .map(|g| JsonGroup {
                            keeper: &g.keeper.path,
                            to_delete: g.to_delete.iter().map(|f| &f.path).collect(),
                            file_size: g.keeper.size,
                            reclaimable_bytes: g.reclaimable_size(),
                        })
                        .collect(),
                )
            };
            let hardlink_entries = if opts.summary_only {
                Vec::new()
            } else {
                hardlinks
                    .iter()
                    .map(|h| JsonHardlinkGroup {
                        dev: h.identity.dev,
                        ino: h.identity.ino,
                        size: h.size,
                        paths: &h.paths,
                    })
                    .collect()
            };
            let payload = JsonReport {
                summary,
                groups,
                hardlinks: hardlink_entries,
            };
            serde_json::to_writer_pretty(&mut *writer, &payload).map_err(io::Error::other)?;
            writeln!(writer)
        }
        OutputFormat::Jsonl => {
            if opts.summary_only {
                let summary = JsonSummary {
                    duplicate_groups: plan.groups.len(),
                    files_to_delete: plan.total_deletable_files(),
                    reclaimable_bytes: plan.total_reclaimable_bytes(),
                    warnings: warning_count,
                    hardlink_groups: hardlinks.len(),
                };
                serde_json::to_writer(&mut *writer, &summary).map_err(io::Error::other)?;
                writeln!(writer)?;
                return Ok(());
            }
            for g in &plan.groups {
                let row = JsonGroup {
                    keeper: &g.keeper.path,
                    to_delete: g.to_delete.iter().map(|f| &f.path).collect(),
                    file_size: g.keeper.size,
                    reclaimable_bytes: g.reclaimable_size(),
                };
                serde_json::to_writer(&mut *writer, &row).map_err(io::Error::other)?;
                writeln!(writer)?;
            }
            Ok(())
        }
        OutputFormat::Csv => {
            if opts.summary_only {
                writeln!(
                    writer,
                    "duplicate_groups,files_to_delete,reclaimable_bytes,warnings"
                )?;
                writeln!(
                    writer,
                    "{},{},{},{}",
                    plan.groups.len(),
                    plan.total_deletable_files(),
                    plan.total_reclaimable_bytes(),
                    warning_count
                )?;
                return Ok(());
            }
            let verb = plan_verb_trimmed(action);
            writeln!(writer, "group,action,size_bytes,path")?;
            for (idx, group) in plan.groups.iter().enumerate() {
                let group_num = idx + 1;
                writeln!(
                    writer,
                    "{group_num},KEEP,{},{}",
                    group.keeper.size,
                    csv_escape(&group.keeper.path.to_string_lossy())
                )?;
                for file in &group.to_delete {
                    writeln!(
                        writer,
                        "{group_num},{verb},{},{}",
                        file.size,
                        csv_escape(&file.path.to_string_lossy())
                    )?;
                }
            }
            Ok(())
        }
        OutputFormat::Paths => {
            for group in &plan.groups {
                for file in &group.to_delete {
                    writeln!(writer, "{}", file.path.display())?;
                }
            }
            Ok(())
        }
        OutputFormat::Null => {
            for group in &plan.groups {
                for file in &group.to_delete {
                    writer.write_all(file.path.as_os_str().as_encoded_bytes())?;
                    writer.write_all(b"\0")?;
                }
            }
            Ok(())
        }
    }
}

fn render_human_plan<W: Write>(
    writer: &mut W,
    plan: &DeletionPlan,
    hardlinks: &[HardlinkGroup],
    action: &Action,
    warning_count: usize,
    opts: OutputOptions,
) -> io::Result<()> {
    let verb = plan_verb(action);
    let act_color = action_color(action);

    if !opts.summary_only {
        writeln!(writer)?;
        for group in &plan.groups {
            if opts.use_color {
                writeln!(writer, "{ANSI_BOLD}Duplicate Group:{ANSI_RESET}")?;
                writeln!(
                    writer,
                    "  {ANSI_GREEN}KEEP  {ANSI_RESET}  {}",
                    group.keeper.path.display()
                )?;
            } else {
                writeln!(writer, "Duplicate Group:")?;
                writeln!(writer, "  KEEP    {}", group.keeper.path.display())?;
            }

            for file in &group.to_delete {
                if opts.use_color {
                    writeln!(
                        writer,
                        "  {act_color}{verb}{ANSI_RESET}  {}",
                        file.path.display()
                    )?;
                } else {
                    writeln!(writer, "  {verb}  {}", file.path.display())?;
                }
            }

            let group_reclaimable_bytes = group.reclaimable_size();
            writeln!(writer)?;
            writeln!(
                writer,
                "  {} file(s), {} reclaimable",
                group.to_delete.len(),
                format_size_with_mode(group_reclaimable_bytes, opts.unit_mode)
            )?;
            writeln!(writer)?;
        }
    }

    if opts.use_color {
        writeln!(writer, "{ANSI_BOLD}SUMMARY:{ANSI_RESET}")?;
    } else {
        writeln!(writer, "SUMMARY:")?;
    }
    writeln!(writer, "  Duplicate Groups:  {}", plan.groups.len())?;
    writeln!(
        writer,
        "  Files to delete:   {}",
        plan.total_deletable_files()
    )?;
    writeln!(
        writer,
        "  Reclaimable Space: {}",
        format_size_with_mode(plan.total_reclaimable_bytes(), opts.unit_mode)
    )?;
    if warning_count > 0 {
        writeln!(writer, "  Skipped (errors):  {warning_count}")?;
    }

    if !opts.summary_only && !hardlinks.is_empty() {
        writeln!(writer, "\nHardlink Groups (same inode, 0 B reclaimable):")?;
        for group in hardlinks {
            writeln!(
                writer,
                "  Inode {}:{} ({}):",
                group.identity.dev,
                group.identity.ino,
                format_size_with_mode(group.size, opts.unit_mode)
            )?;
            for path in &group.paths {
                writeln!(writer, "    LINK    {}", path.display())?;
            }
        }
    }

    Ok(())
}

pub fn render_execution(report: &ExecutionReport, opts: OutputOptions) {
    if opts.quiet || opts.format != OutputFormat::Human {
        return;
    }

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
            format_size_with_mode(report.reclaimed_bytes, opts.unit_mode),
            report.skipped_count
        );
    }
}

pub fn render_verbose_stats(stats: &ScanStats) {
    let stderr = io::stderr();
    let mut handle = stderr.lock();
    let _ = render_verbose_stats_to(&mut handle, stats);
}

pub fn render_verbose_stats_to<W: Write>(writer: &mut W, stats: &ScanStats) -> io::Result<()> {
    writeln!(writer, "\nScan Stats:")?;
    writeln!(
        writer,
        "  Discover:     {} file(s) in {:.2} ms",
        stats.discovered_files,
        stats.discover_duration.as_secs_f64() * 1000.0
    )?;
    writeln!(
        writer,
        "  Fingerprint:  {} size-candidate(s) -> {} fp-candidate(s) in {:.2} ms",
        stats.size_candidates,
        stats.fingerprint_candidates,
        stats.fingerprint_duration.as_secs_f64() * 1000.0
    )?;
    writeln!(
        writer,
        "  Full Hash:    {:.2} ms",
        stats.full_hash_duration.as_secs_f64() * 1000.0
    )?;
    if !stats.verify_bytes_duration.is_zero() {
        writeln!(
            writer,
            "  Verify Bytes: {:.2} ms",
            stats.verify_bytes_duration.as_secs_f64() * 1000.0
        )?;
    }
    if stats.cache_hits > 0 || stats.cache_misses > 0 {
        writeln!(
            writer,
            "  Hash Cache:   {} hit(s), {} miss(es)",
            stats.cache_hits, stats.cache_misses
        )?;
    }
    writeln!(
        writer,
        "  Total:        {:.2} ms",
        stats.total_duration.as_secs_f64() * 1000.0
    )
}

pub fn format_size(bytes: u64) -> String {
    format_size_with_mode(bytes, SizeUnitMode::Binary)
}

pub fn format_size_with_mode(bytes: u64, mode: SizeUnitMode) -> String {
    match mode {
        SizeUnitMode::Bytes => format!("{bytes} B"),
        SizeUnitMode::Binary => {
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
        SizeUnitMode::Si => {
            const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
            if bytes < 1000 {
                return format!("{bytes} B");
            }
            let mut size = bytes as f64;
            let mut unit = 0;
            while size >= 1000.0 && unit < UNITS.len() - 1 {
                size /= 1000.0;
                unit += 1;
            }
            format!("{size:.2} {}", UNITS[unit])
        }
    }
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use deduper::{DeletionGroup, FileIdentity, FileInfo};

    use super::*;

    fn sample_plan() -> DeletionPlan {
        let mk = |path: &str, size: u64, ino: u64| FileInfo {
            path: PathBuf::from(path),
            size,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(100),
            created: None,
            ctime: None,
            identity: FileIdentity { dev: 1, ino },
            root_index: 0,
            is_reference: false,
        };
        DeletionPlan {
            groups: vec![DeletionGroup {
                keeper: mk("/dir/orig.txt", 1500, 1),
                to_delete: vec![mk("/dir/dup, \"quoted\".txt", 1500, 2)],
            }],
        }
    }

    #[test]
    fn formats_sizes_across_binary_si_and_raw_bytes_modes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.00 KiB");
        assert_eq!(format_size(1536), "1.50 KiB");
        assert_eq!(format_size(1024 * 1024), "1.00 MiB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(format_size(1024_u64.pow(4)), "1.00 TiB");
        assert_eq!(format_size(2 * 1024_u64.pow(5)), "2048.00 TiB");

        assert_eq!(format_size_with_mode(999, SizeUnitMode::Si), "999 B");
        assert_eq!(format_size_with_mode(1_000, SizeUnitMode::Si), "1.00 KB");
        assert_eq!(
            format_size_with_mode(1_500_000, SizeUnitMode::Si),
            "1.50 MB"
        );
        assert_eq!(
            format_size_with_mode(1_000_000_000, SizeUnitMode::Si),
            "1.00 GB"
        );
        assert_eq!(
            format_size_with_mode(1_000_000_000_000, SizeUnitMode::Si),
            "1.00 TB"
        );

        assert_eq!(format_size_with_mode(0, SizeUnitMode::Bytes), "0 B");
        assert_eq!(
            format_size_with_mode(1_048_576, SizeUnitMode::Bytes),
            "1048576 B"
        );
    }

    #[test]
    fn resolve_color_respects_choice_tty_and_no_color_env() {
        assert!(resolve_color(ColorChoice::Always, false, true));
        assert!(!resolve_color(ColorChoice::Never, true, false));
        assert!(resolve_color(ColorChoice::Auto, true, false));
        assert!(!resolve_color(ColorChoice::Auto, false, false));
        assert!(!resolve_color(ColorChoice::Auto, true, true));
    }

    #[test]
    fn renders_json_jsonl_csv_paths_and_null_formats_accurately() {
        let plan = sample_plan();

        // JSON
        let mut buf = Vec::new();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::DryRun,
            1,
            OutputOptions {
                format: OutputFormat::Json,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let val: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(val["summary"]["duplicate_groups"], 1);
        assert_eq!(val["summary"]["files_to_delete"], 1);
        assert_eq!(val["summary"]["reclaimable_bytes"], 1500);
        assert_eq!(val["summary"]["warnings"], 1);
        assert_eq!(val["groups"].as_array().unwrap().len(), 1);

        // JSON with --summary-only omits groups
        buf.clear();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Json,
                summary_only: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let val: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert!(val.get("groups").is_none());

        // JSONL
        buf.clear();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Jsonl,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let lines: Vec<&str> = std::str::from_utf8(&buf).unwrap().lines().collect();
        assert_eq!(lines.len(), 1);
        let row: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(row["keeper"], "/dir/orig.txt");

        // CSV with RFC 4180 escaping
        buf.clear();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::Delete,
            0,
            OutputOptions {
                format: OutputFormat::Csv,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let csv_str = String::from_utf8(buf.clone()).unwrap();
        assert!(csv_str.starts_with("group,action,size_bytes,path\n"));
        assert!(csv_str.contains("1,KEEP,1500,/dir/orig.txt\n"));
        assert!(csv_str.contains("1,DELETE,1500,\"/dir/dup, \"\"quoted\"\".txt\"\n"));

        // Paths
        buf.clear();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Paths,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(buf.clone()).unwrap(),
            "/dir/dup, \"quoted\".txt\n"
        );

        // Null-delimited
        buf.clear();
        render_plan_to(
            &mut buf,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Null,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        assert_eq!(buf, b"/dir/dup, \"quoted\".txt\0");
    }

    #[test]
    fn human_output_supports_color_summary_only_si_and_quiet() {
        let plan = sample_plan();

        let mut colored = Vec::new();
        render_plan_to(
            &mut colored,
            &plan,
            &[],
            &Action::Delete,
            0,
            OutputOptions {
                format: OutputFormat::Human,
                unit_mode: SizeUnitMode::Si,
                use_color: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let text = String::from_utf8(colored).unwrap();
        assert!(text.contains(ANSI_GREEN));
        assert!(text.contains(ANSI_RED));
        assert!(text.contains("1.50 KB"));

        let mut summary = Vec::new();
        render_plan_to(
            &mut summary,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Human,
                summary_only: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let summary_text = String::from_utf8(summary).unwrap();
        assert!(summary_text.contains("SUMMARY:"));
        assert!(!summary_text.contains("Duplicate Group:"));

        let mut quiet = Vec::new();
        render_plan_to(
            &mut quiet,
            &plan,
            &[],
            &Action::DryRun,
            0,
            OutputOptions {
                format: OutputFormat::Human,
                quiet: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        assert!(quiet.is_empty());
    }

    #[test]
    fn verbose_stats_renders_all_stages() {
        let stats = ScanStats {
            discovered_files: 100,
            size_candidates: 20,
            fingerprint_candidates: 4,
            cache_hits: 12,
            cache_misses: 8,
            discover_duration: Duration::from_millis(5),
            fingerprint_duration: Duration::from_millis(2),
            full_hash_duration: Duration::from_millis(10),
            verify_bytes_duration: Duration::from_millis(3),
            total_duration: Duration::from_millis(20),
        };
        let mut out = Vec::new();
        render_verbose_stats_to(&mut out, &stats).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("100 file(s)"));
        assert!(text.contains("20 size-candidate(s) -> 4 fp-candidate(s)"));
        assert!(text.contains("Verify Bytes:"));
        assert!(text.contains("Hash Cache:   12 hit(s), 8 miss(es)"));
        assert!(text.contains("Total:"));

        // Zero verify_bytes_duration omits the Verify Bytes line.
        let stats_no_verify = ScanStats {
            verify_bytes_duration: Duration::ZERO,
            ..stats
        };
        let mut out_no_verify = Vec::new();
        render_verbose_stats_to(&mut out_no_verify, &stats_no_verify).unwrap();
        let text_no_verify = String::from_utf8(out_no_verify).unwrap();
        assert!(!text_no_verify.contains("Verify Bytes:"));
    }

    #[test]
    fn renders_summary_only_for_csv_and_jsonl_and_handles_empty_plans() {
        let plan = sample_plan();

        let mut csv_summary = Vec::new();
        render_plan_to(
            &mut csv_summary,
            &plan,
            &[],
            &Action::DryRun,
            2,
            OutputOptions {
                format: OutputFormat::Csv,
                summary_only: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(csv_summary).unwrap(),
            "duplicate_groups,files_to_delete,reclaimable_bytes,warnings\n1,1,1500,2\n"
        );

        let mut jsonl_summary = Vec::new();
        render_plan_to(
            &mut jsonl_summary,
            &plan,
            &[],
            &Action::DryRun,
            2,
            OutputOptions {
                format: OutputFormat::Jsonl,
                summary_only: true,
                ..OutputOptions::default()
            },
        )
        .unwrap();
        let val: serde_json::Value =
            serde_json::from_str(std::str::from_utf8(&jsonl_summary).unwrap().trim()).unwrap();
        assert_eq!(val["duplicate_groups"], 1);
        assert_eq!(val["files_to_delete"], 1);
        assert_eq!(val["reclaimable_bytes"], 1500);
        assert_eq!(val["warnings"], 2);

        // Empty plan produces empty output for paths/null/jsonl and header-only for csv.
        let empty = DeletionPlan { groups: Vec::new() };
        for fmt in [OutputFormat::Paths, OutputFormat::Null, OutputFormat::Jsonl] {
            let mut buf = Vec::new();
            render_plan_to(
                &mut buf,
                &empty,
                &[],
                &Action::DryRun,
                0,
                OutputOptions {
                    format: fmt,
                    ..OutputOptions::default()
                },
            )
            .unwrap();
            assert!(buf.is_empty());
        }
    }
}
