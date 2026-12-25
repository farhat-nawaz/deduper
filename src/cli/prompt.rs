use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use deduper::{Action, DeletionGroup, DeletionPlan, DuplicateGroup};

use crate::cli::output::format_size;

pub fn confirm_action(plan: &DeletionPlan, action: &Action) -> io::Result<bool> {
    let stdin = io::stdin();
    let stderr = io::stderr();
    confirm_action_with(plan, action, stdin.lock(), stderr.lock())
}

pub fn confirm_action_with<R: BufRead, W: Write>(
    plan: &DeletionPlan,
    action: &Action,
    mut reader: R,
    mut writer: W,
) -> io::Result<bool> {
    let count = plan.total_deletable_files();
    let size = format_size(plan.total_reclaimable_bytes());

    let description = match action {
        Action::DryRun | Action::Delete => format!("{count} file(s) will be deleted ({size})"),
        Action::Trash => format!("{count} file(s) will be moved to Trash ({size})"),
        Action::MoveTo { dest_dir } => format!(
            "{count} file(s) will be moved to '{}' ({size})",
            dest_dir.display()
        ),
        Action::Hardlink => {
            format!("{count} file(s) will be replaced with hard links ({size} reclaimed)")
        }
        Action::Symlink { relative: true } => {
            format!("{count} file(s) will be replaced with relative symlinks ({size} reclaimed)")
        }
        Action::Symlink { relative: false } => {
            format!("{count} file(s) will be replaced with symlinks ({size} reclaimed)")
        }
        Action::Reflink => {
            format!("{count} file(s) will be deduplicated with reflinks ({size} reclaimable)")
        }
    };

    write!(writer, "\n{description}. Continue? [y/N] ")?;
    writer.flush()?;

    let mut response = String::new();
    let bytes_read = reader.read_line(&mut response)?;
    if bytes_read == 0 {
        return Ok(false);
    }

    Ok(matches!(
        response.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Prompts the user group-by-group to choose which copy (or copies) to keep.
pub fn select_plan_interactively(groups: Vec<DuplicateGroup>) -> io::Result<DeletionPlan> {
    let stdin = io::stdin();
    let stderr = io::stderr();
    select_plan_interactively_with(groups, stdin.lock(), stderr.lock())
}

pub fn select_plan_interactively_with<R: BufRead, W: Write>(
    groups: Vec<DuplicateGroup>,
    mut reader: R,
    mut writer: W,
) -> io::Result<DeletionPlan> {
    let total_groups = groups.len();
    let mut selected_groups = Vec::new();

    for (group_idx, group) in groups.into_iter().enumerate() {
        let file_count = group.files.len();
        if file_count <= 1 {
            continue;
        }

        if group.files.iter().all(|f| f.is_reference) {
            continue;
        }

        let each_size = format_size(group.files[0].size);
        writeln!(
            writer,
            "\nGroup {}/{} ({each_size} each):",
            group_idx + 1,
            total_groups
        )?;
        for (i, file) in group.files.iter().enumerate() {
            let tag = if file.is_reference { " [REF]" } else { "" };
            writeln!(writer, "  [{}] {}{tag}", i + 1, file.path.display())?;
        }

        loop {
            write!(
                writer,
                "Keep which file(s)? [1-{file_count}, comma-separated, 'a' = keep all, 'q' = quit]: "
            )?;
            writer.flush()?;

            let mut line = String::new();
            let bytes_read = reader.read_line(&mut line)?;
            if bytes_read == 0 {
                return Ok(DeletionPlan {
                    groups: selected_groups,
                });
            }

            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("a") {
                break;
            }
            if trimmed.eq_ignore_ascii_case("q") {
                return Ok(DeletionPlan {
                    groups: selected_groups,
                });
            }

            match parse_keep_indices(trimmed, file_count) {
                Some(keep_indices) => {
                    let mut files = group.files;
                    let primary_idx = *keep_indices.iter().min().expect("non-empty selection");
                    let mut keeper = None;
                    let mut to_delete = Vec::new();

                    for (idx, file) in files.drain(..).enumerate() {
                        if idx == primary_idx {
                            keeper = Some(file);
                        } else if !keep_indices.contains(&idx) && !file.is_reference {
                            to_delete.push(file);
                        }
                    }

                    if let Some(keeper) = keeper
                        && !to_delete.is_empty()
                    {
                        selected_groups.push(DeletionGroup { keeper, to_delete });
                    }
                    break;
                }
                None => {
                    writeln!(
                        writer,
                        "Invalid selection `{trimmed}`. Enter numbers 1-{file_count}, 'a', or 'q'."
                    )?;
                }
            }
        }
    }

    Ok(DeletionPlan {
        groups: selected_groups,
    })
}

fn parse_keep_indices(input: &str, max_len: usize) -> Option<HashSet<usize>> {
    let mut indices = HashSet::new();
    for part in input.split(',') {
        let num: usize = part.trim().parse().ok()?;
        if num == 0 || num > max_len {
            return None;
        }
        indices.insert(num - 1);
    }
    if indices.is_empty() {
        None
    } else {
        Some(indices)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::SystemTime;

    use deduper::{FileIdentity, FileInfo};

    use super::*;

    fn fake_file(path: &str, ino: u64) -> FileInfo {
        FileInfo {
            path: PathBuf::from(path),
            size: 100,
            modified: SystemTime::UNIX_EPOCH,
            created: None,
            ctime: None,
            identity: FileIdentity { dev: 1, ino },
            root_index: 0,
            is_reference: false,
        }
    }

    #[test]
    fn accepts_y_and_yes_case_insensitively() {
        let plan = DeletionPlan::default();
        for input in ["y\n", "Y\n", "yes\n", "  YES  \n"] {
            let mut out = Vec::new();
            let confirmed =
                confirm_action_with(&plan, &Action::Delete, Cursor::new(input), &mut out).unwrap();
            assert!(confirmed, "expected `{input:?}` to confirm");
        }
    }

    #[test]
    fn declines_empty_no_unknown_and_eof() {
        let plan = DeletionPlan::default();
        for input in ["", "\n", "n\n", "no\n", "maybe\n"] {
            let mut out = Vec::new();
            let confirmed =
                confirm_action_with(&plan, &Action::Trash, Cursor::new(input), &mut out).unwrap();
            assert!(!confirmed, "expected `{input:?}` to decline");
        }
    }

    #[test]
    fn interactive_selection_supports_single_multi_skip_and_quit() {
        let g1 = DuplicateGroup {
            files: vec![
                fake_file("/a/1.txt", 1),
                fake_file("/a/2.txt", 2),
                fake_file("/a/3.txt", 3),
            ],
        };
        let g2 = DuplicateGroup {
            files: vec![fake_file("/b/1.txt", 4), fake_file("/b/2.txt", 5)],
        };
        let g3 = DuplicateGroup {
            files: vec![fake_file("/c/1.txt", 6), fake_file("/c/2.txt", 7)],
        };

        // Group 1: invalid input then keep 1,3 (delete only 2)
        // Group 2: 'a' (keep all / skip)
        // Group 3: 'q' (quit / skip remaining)
        let input = "99\n1,3\na\nq\n";
        let mut out = Vec::new();
        let plan =
            select_plan_interactively_with(vec![g1, g2, g3], Cursor::new(input), &mut out).unwrap();

        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].keeper.path, PathBuf::from("/a/1.txt"));
        assert_eq!(plan.groups[0].to_delete.len(), 1);
        assert_eq!(plan.groups[0].to_delete[0].path, PathBuf::from("/a/2.txt"));
    }

    #[test]
    fn confirmation_prompt_renders_action_specific_messages() {
        let plan = DeletionPlan::default();
        let cases: Vec<(Action, &str)> = vec![
            (Action::Delete, "will be deleted"),
            (Action::Trash, "moved to Trash"),
            (
                Action::MoveTo {
                    dest_dir: PathBuf::from("/quarantine"),
                },
                "moved to '/quarantine'",
            ),
            (Action::Hardlink, "replaced with hard links"),
            (
                Action::Symlink { relative: false },
                "replaced with symlinks",
            ),
            (
                Action::Symlink { relative: true },
                "replaced with relative symlinks",
            ),
            (Action::Reflink, "deduplicated with reflinks"),
        ];

        for (action, expected_snippet) in cases {
            let mut out = Vec::new();
            let confirmed =
                confirm_action_with(&plan, &action, Cursor::new("n\n"), &mut out).unwrap();
            assert!(!confirmed);
            let rendered = String::from_utf8(out).unwrap();
            assert!(
                rendered.contains(expected_snippet),
                "expected `{rendered}` to contain `{expected_snippet}`"
            );
        }
    }

    #[test]
    fn interactive_selection_protects_reference_files_and_skips_all_ref_groups() {
        let mut ref_a = fake_file("/ref/a.txt", 1);
        ref_a.is_reference = true;
        let mut ref_b = fake_file("/ref/b.txt", 2);
        ref_b.is_reference = true;
        let non_ref = fake_file("/downloads/c.txt", 3);

        // Group 1: all reference -> skipped automatically without consuming input.
        let all_ref = DuplicateGroup {
            files: vec![ref_a.clone(), ref_b],
        };
        // Group 2: mixed -> even if user chooses [2] (non_ref), ref_a must NOT be deleted.
        let mixed = DuplicateGroup {
            files: vec![ref_a, non_ref.clone()],
        };

        let mut out = Vec::new();
        let plan =
            select_plan_interactively_with(vec![all_ref, mixed], Cursor::new("2\n"), &mut out)
                .unwrap();

        let rendered = String::from_utf8(out).unwrap();
        assert!(rendered.contains("[REF]"));
        assert!(
            plan.groups.is_empty(),
            "ref_a must never be scheduled for deletion"
        );
    }

    #[test]
    fn interactive_selection_handles_eof_whitespace_duplicates_and_keeping_all() {
        let g1 = DuplicateGroup {
            files: vec![fake_file("/a/1.txt", 1), fake_file("/a/2.txt", 2)],
        };
        let g2 = DuplicateGroup {
            files: vec![fake_file("/b/1.txt", 3), fake_file("/b/2.txt", 4)],
        };
        let g3 = DuplicateGroup {
            files: vec![fake_file("/c/1.txt", 5), fake_file("/c/2.txt", 6)],
        };

        // g1: "1, 2" keeps all -> omitted; g2: "0" rejected, "1, 1" keeps #1 -> deletes #2; g3: EOF -> stops cleanly.
        let mut out = Vec::new();
        let plan = select_plan_interactively_with(
            vec![g1, g2, g3],
            Cursor::new("1, 2\n0\n1, 1\n"),
            &mut out,
        )
        .unwrap();

        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].keeper.path, PathBuf::from("/b/1.txt"));
        assert_eq!(plan.groups[0].to_delete[0].path, PathBuf::from("/b/2.txt"));
    }
}
