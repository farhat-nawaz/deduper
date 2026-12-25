#![cfg(feature = "cli")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::tempdir;

fn deduper_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_deduper"))
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn cli_dry_run_reports_duplicates_without_deleting_files() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"duplicate content");
    write_file(dir.path(), "sub/b.txt", b"duplicate content");
    write_file(dir.path(), "unique.txt", b"something else");

    let output = deduper_bin().arg(dir.path()).output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Group:"));
    assert!(stdout.contains("KEEP"));
    assert!(stdout.contains("DELETE"));
    assert!(stdout.contains("Duplicate Groups:  1"));
    assert!(stdout.contains("Files to delete:   1"));

    assert!(dir.path().join("a.txt").exists());
    assert!(dir.path().join("sub/b.txt").exists());
    assert!(dir.path().join("unique.txt").exists());
}

#[test]
fn cli_delete_with_yes_removes_duplicate_and_keeps_one_copy() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "copy_1.txt", b"same data here");
    write_file(dir.path(), "copy_2.txt", b"same data here");
    write_file(dir.path(), "unique.txt", b"different data");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--delete", "--yes"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let remaining_dups = usize::from(dir.path().join("copy_1.txt").exists())
        + usize::from(dir.path().join("copy_2.txt").exists());
    assert_eq!(remaining_dups, 1);
    assert!(dir.path().join("unique.txt").exists());
}

#[test]
fn cli_delete_without_yes_aborts_when_declined_or_eof() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "copy_1.txt", b"same data here");
    write_file(dir.path(), "copy_2.txt", b"same data here");

    // Explicit "n"
    let mut child = deduper_bin()
        .arg(dir.path())
        .arg("--delete")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Aborted"));
    assert!(dir.path().join("copy_1.txt").exists());
    assert!(dir.path().join("copy_2.txt").exists());

    // Closed stdin (EOF)
    let output = deduper_bin()
        .arg(dir.path())
        .arg("--delete")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(dir.path().join("copy_1.txt").exists());
    assert!(dir.path().join("copy_2.txt").exists());
}

#[test]
fn cli_delete_without_yes_proceeds_when_confirmed() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "copy_1.txt", b"same data here");
    write_file(dir.path(), "copy_2.txt", b"same data here");

    let mut child = deduper_bin()
        .arg(dir.path())
        .arg("--delete")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());

    let remaining_dups = usize::from(dir.path().join("copy_1.txt").exists())
        + usize::from(dir.path().join("copy_2.txt").exists());
    assert_eq!(remaining_dups, 1);
}

#[test]
fn cli_skips_empty_files_by_default_and_includes_with_flag() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "empty_1.txt", b"");
    write_file(dir.path(), "empty_2.txt", b"");

    let default_out = deduper_bin().arg(dir.path()).output().unwrap();
    assert!(default_out.status.success());
    assert!(String::from_utf8_lossy(&default_out.stdout).contains("Duplicate Groups:  0"));

    let include_out = deduper_bin()
        .arg(dir.path())
        .arg("--include-empty")
        .output()
        .unwrap();
    assert!(include_out.status.success());
    assert!(String::from_utf8_lossy(&include_out.stdout).contains("Duplicate Groups:  1"));
}

#[test]
fn cli_respects_filter_flags() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.log", b"ignored ext dup");
    write_file(dir.path(), "b.log", b"ignored ext dup");
    write_file(dir.path(), "node_modules/x.txt", b"ignored dir dup");
    write_file(dir.path(), "node_modules/y.txt", b"ignored dir dup");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--exclude-ext", "log", "--exclude-dir", "node_modules"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Groups:  0"));
    assert!(stdout.contains("Files to delete:   0"));
}

#[test]
fn cli_exits_nonzero_on_nonexistent_root() {
    let output = deduper_bin()
        .arg("/definitely/does/not/exist/deduper_test_root")
        .output()
        .unwrap();

    assert!(!output.status.success());
}

#[test]
fn cli_version_flag_outputs_package_version() {
    let output = deduper_bin().arg("--version").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("deduper"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn cli_rejects_min_size_greater_than_max_size() {
    let dir = tempdir().unwrap();
    let output = deduper_bin()
        .arg(dir.path())
        .args(["--min-file-size", "10MB", "--max-file-size", "1MB"])
        .output()
        .unwrap();

    assert!(!output.status.success());
}

#[test]
fn cli_exclude_ext_accepts_leading_dot() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.log", b"dup log");
    write_file(dir.path(), "b.log", b"dup log");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--exclude-ext", ".log"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Groups:  0"));
}

#[test]
fn cli_move_to_and_prune_empty_dirs() {
    let dir = tempdir().unwrap();
    let quarantine = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"quarantine me");
    write_file(dir.path(), "sub/nested/b.txt", b"quarantine me");

    let output = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "oldest",
            "--move-to",
            quarantine.path().to_str().unwrap(),
            "--prune-empty-dirs",
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(dir.path().join("a.txt").exists());
    assert!(!dir.path().join("sub/nested/b.txt").exists());
    assert!(!dir.path().join("sub").exists());
    assert!(quarantine.path().join("sub/nested/b.txt").exists());
}

#[test]
fn cli_export_and_apply_plan_end_to_end() {
    let dir = tempdir().unwrap();
    let plan_dir = tempdir().unwrap();
    let plan_file = plan_dir.path().join("plan.json");

    write_file(dir.path(), "first.txt", b"plan payload");
    write_file(dir.path(), "second.txt", b"plan payload");

    let export_out = deduper_bin()
        .arg(dir.path())
        .args(["--export-plan", plan_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(export_out.status.success());
    assert!(plan_file.exists());
    // Exporting must not modify duplicates.
    assert!(dir.path().join("first.txt").exists());
    assert!(dir.path().join("second.txt").exists());

    let apply_out = deduper_bin()
        .args(["--apply-plan", plan_file.to_str().unwrap(), "--yes"])
        .output()
        .unwrap();
    assert!(
        apply_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply_out.stderr)
    );

    let remaining = usize::from(dir.path().join("first.txt").exists())
        + usize::from(dir.path().join("second.txt").exists());
    assert_eq!(remaining, 1);
}

#[test]
fn cli_output_script_writes_reviewable_script_without_deleting_files() {
    let dir = tempdir().unwrap();
    let script_dir = tempdir().unwrap();
    let script_file = script_dir.path().join("dedup.sh");

    write_file(dir.path(), "a.txt", b"script payload");
    write_file(dir.path(), "b.txt", b"script payload");

    let output = deduper_bin()
        .arg(dir.path())
        .args([
            "--hardlink",
            "--output-script",
            script_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());

    let script = std::fs::read_to_string(&script_file).unwrap();
    assert!(script.contains("ln -f --"));
    assert!(dir.path().join("a.txt").exists());
    assert!(dir.path().join("b.txt").exists());
}

#[test]
fn cli_interactive_mode_respects_user_selection() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"interactive payload");
    write_file(dir.path(), "b.txt", b"interactive payload");

    let mut child = deduper_bin()
        .arg(dir.path())
        .args(["--interactive", "--delete", "--yes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Choose file [2] (b.txt) to keep, deleting [1] (a.txt).
    child.stdin.take().unwrap().write_all(b"2\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(!dir.path().join("a.txt").exists());
    assert!(dir.path().join("b.txt").exists());
}

#[test]
fn cli_verify_bytes_flag_succeeds() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"verified bytes");
    write_file(dir.path(), "b.txt", b"verified bytes");

    let output = deduper_bin()
        .arg(dir.path())
        .arg("--verify-bytes")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Duplicate Groups:  1"));
}

#[test]
fn cli_scans_multiple_roots_and_respects_first_root_policy() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    write_file(dir_a.path(), "keep_me.txt", b"multi-root data");
    write_file(dir_b.path(), "delete_me.txt", b"multi-root data");

    let output = deduper_bin()
        .args([dir_a.path(), dir_b.path()])
        .args(["--keep", "first-root", "--delete", "--yes"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(dir_a.path().join("keep_me.txt").exists());
    assert!(!dir_b.path().join("delete_me.txt").exists());
}

#[test]
fn cli_reference_dir_protects_originals_while_deleting_other_copies() {
    let ref_dir = tempdir().unwrap();
    let downloads = tempdir().unwrap();
    write_file(ref_dir.path(), "original.jpg", b"curated photo");
    write_file(downloads.path(), "copy.jpg", b"curated photo");

    let output = deduper_bin()
        .arg(downloads.path())
        .args(["--reference", ref_dir.path().to_str().unwrap()])
        .args(["--delete", "--yes"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(ref_dir.path().join("original.jpg").exists());
    assert!(!downloads.path().join("copy.jpg").exists());
}

#[test]
fn cli_composable_keep_and_prefer_delete_pattern() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "photo (1).jpg", b"same image bytes");
    write_file(dir.path(), "photo.jpg", b"same image bytes");

    let output = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "oldest,shortest-name",
            "--prefer-delete-pattern",
            "* (1).*",
            "--delete",
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(dir.path().join("photo.jpg").exists());
    assert!(!dir.path().join("photo (1).jpg").exists());
}

#[test]
fn cli_include_ext_glob_and_regex_filters() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "IMG_1.jpg", b"jpg dup");
    write_file(dir.path(), "IMG_2.jpg", b"jpg dup");
    write_file(dir.path(), "doc_1.txt", b"txt dup");
    write_file(dir.path(), "doc_2.txt", b"txt dup");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--include-ext", "jpg", "--regex", r"IMG_\d+"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Groups:  1"));
    assert!(stdout.contains("IMG_1.jpg"));
    assert!(!stdout.contains("doc_1.txt"));
}

#[test]
fn cli_same_name_and_dir_scope_flags() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "d1/same.txt", b"dup payload");
    write_file(dir.path(), "d2/same.txt", b"dup payload");
    write_file(dir.path(), "d1/other_name.txt", b"dup payload");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--same-name", "--cross-dir-only"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Groups:  1"));
    assert!(stdout.contains("Files to delete:   1"));
    assert!(!stdout.contains("other_name.txt"));
}

#[cfg(unix)]
#[test]
fn cli_report_hardlinks_outputs_hardlink_section() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "orig.bin", b"shared inode");
    std::fs::hard_link(dir.path().join("orig.bin"), dir.path().join("link.bin")).unwrap();

    let output = deduper_bin()
        .arg(dir.path())
        .arg("--report-hardlinks")
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Duplicate Groups:  0"));
    assert!(stdout.contains("Hardlink Groups"));
    assert!(stdout.contains("orig.bin"));
    assert!(stdout.contains("link.bin"));
}

#[test]
fn cli_respect_gitignore_skips_ignored_duplicates() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), ".gitignore", b"*.bak\n");
    write_file(dir.path(), "a.bak", b"ignored dup");
    write_file(dir.path(), "b.bak", b"ignored dup");

    let output = deduper_bin()
        .arg(dir.path())
        .arg("--respect-gitignore")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Duplicate Groups:  0"));
}

#[test]
fn cli_max_depth_limits_scan_depth() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "top.txt", b"deep dup");
    write_file(dir.path(), "sub/deep/nested.txt", b"deep dup");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--max-depth", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Duplicate Groups:  0"));
}
