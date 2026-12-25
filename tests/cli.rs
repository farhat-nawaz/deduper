#![cfg(feature = "cli")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::tempdir;

fn deduper_bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_deduper"));
    // Isolate tests from any personal `~/.config/deduper/config.toml` on the host.
    cmd.env("XDG_CONFIG_HOME", "/nonexistent-deduper-test-config");
    cmd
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

#[cfg(unix)]
#[test]
fn cli_hardlink_mode_links_duplicate_to_keeper_inode() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.bin", b"hardlink e2e payload");
    write_file(dir.path(), "b.bin", b"hardlink e2e payload");

    let output = deduper_bin()
        .arg(dir.path())
        .args(["--hardlink", "--yes"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let meta_a = std::fs::metadata(dir.path().join("a.bin")).unwrap();
    let meta_b = std::fs::metadata(dir.path().join("b.bin")).unwrap();
    assert_eq!((meta_a.dev(), meta_a.ino()), (meta_b.dev(), meta_b.ino()));
    assert_eq!(
        std::fs::read(dir.path().join("b.bin")).unwrap(),
        b"hardlink e2e payload"
    );
}

#[cfg(unix)]
#[test]
fn cli_relative_symlink_mode_creates_working_relative_link() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a/orig.txt", b"symlink e2e payload");
    write_file(dir.path(), "b/dup.txt", b"symlink e2e payload");

    let output = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--symlink",
            "--relative-symlinks",
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let link_target = std::fs::read_link(dir.path().join("b/dup.txt")).unwrap();
    assert!(link_target.is_relative());
    assert_eq!(
        std::fs::read(dir.path().join("b/dup.txt")).unwrap(),
        b"symlink e2e payload"
    );
}

#[test]
fn cli_apply_plan_with_move_to_and_invalid_plan_files() {
    let dir = tempdir().unwrap();
    let quarantine = tempdir().unwrap();
    let plan_dir = tempdir().unwrap();
    let plan_file = plan_dir.path().join("plan.json");

    write_file(dir.path(), "a.txt", b"apply move payload");
    write_file(dir.path(), "b.txt", b"apply move payload");

    let export_out = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--export-plan",
            plan_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(export_out.status.success());

    let apply_out = deduper_bin()
        .args([
            "--apply-plan",
            plan_file.to_str().unwrap(),
            "--move-to",
            quarantine.path().to_str().unwrap(),
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(
        apply_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply_out.stderr)
    );
    assert!(dir.path().join("a.txt").exists());
    assert!(!dir.path().join("b.txt").exists());
    assert!(quarantine.path().join("b.txt").exists());

    // Corrupt and missing plan files exit nonzero.
    let bad_plan = plan_dir.path().join("bad.json");
    std::fs::write(&bad_plan, "not json").unwrap();
    assert!(
        !deduper_bin()
            .args(["--apply-plan", bad_plan.to_str().unwrap()])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !deduper_bin()
            .args(["--apply-plan", "/no/such/plan.json"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[cfg(unix)]
#[test]
fn cli_strict_aborts_on_unreadable_dir_while_default_warns_and_continues() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"readable dup");
    write_file(dir.path(), "b.txt", b"readable dup");
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    write_file(&locked, "x.txt", b"secret");

    let mut perms = std::fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&locked, perms).unwrap();

    let default_out = deduper_bin().arg(dir.path()).output().unwrap();
    let strict_out = deduper_bin()
        .arg(dir.path())
        .arg("--strict")
        .output()
        .unwrap();

    let mut perms = std::fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&locked, perms).unwrap();

    assert!(default_out.status.success());
    let stdout = String::from_utf8_lossy(&default_out.stdout);
    let stderr = String::from_utf8_lossy(&default_out.stderr);
    assert!(stdout.contains("Duplicate Groups:  1"));
    assert!(stdout.contains("Skipped (errors):  1"));
    assert!(stderr.contains("warning:"));

    assert!(!strict_out.status.success());
}

#[test]
fn cli_modified_time_filters_and_invalid_bounds_behave_correctly() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"recent dup");
    write_file(dir.path(), "b.txt", b"recent dup");

    let after_ok = deduper_bin()
        .arg(dir.path())
        .args(["--modified-after", "2020-01-01"])
        .output()
        .unwrap();
    assert!(after_ok.status.success());
    assert!(String::from_utf8_lossy(&after_ok.stdout).contains("Duplicate Groups:  1"));

    let before_old = deduper_bin()
        .arg(dir.path())
        .args(["--modified-before", "2020-01-01"])
        .output()
        .unwrap();
    assert!(before_old.status.success());
    assert!(String::from_utf8_lossy(&before_old.stdout).contains("Duplicate Groups:  0"));

    // Invalid depth bounds exit nonzero.
    let bad_depth = deduper_bin()
        .arg(dir.path())
        .args(["--min-depth", "3", "--max-depth", "1"])
        .output()
        .unwrap();
    assert!(!bad_depth.status.success());
}

#[test]
fn cli_rejects_conflicting_flags_and_handles_zero_duplicates_delete_without_prompting() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "only_unique.txt", b"solo");

    assert!(
        !deduper_bin()
            .arg(dir.path())
            .args(["--delete", "--trash"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !deduper_bin()
            .arg(dir.path())
            .args(["--same-dir-only", "--cross-dir-only"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !deduper_bin()
            .arg(dir.path())
            .arg("--relative-symlinks")
            .output()
            .unwrap()
            .status
            .success()
    );

    // With 0 duplicates, `--delete` without `--yes` and closed stdin must NOT print "Aborted".
    let no_dups = deduper_bin()
        .arg(dir.path())
        .arg("--delete")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(no_dups.status.success());
    assert!(!String::from_utf8_lossy(&no_dups.stdout).contains("Aborted"));
    assert!(dir.path().join("only_unique.txt").exists());
}

#[test]
fn cli_machine_readable_formats_json_jsonl_csv_paths_and_null() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"format payload");
    write_file(dir.path(), "b with space.txt", b"format payload");

    // JSON
    let json_out = deduper_bin()
        .arg(dir.path())
        .args(["--keep", "alphabetical", "--format", "json"])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed["summary"]["duplicate_groups"], 1);
    assert_eq!(parsed["summary"]["files_to_delete"], 1);
    assert_eq!(
        parsed["groups"][0]["to_delete"].as_array().unwrap().len(),
        1
    );

    // JSONL
    let jsonl_out = deduper_bin()
        .arg(dir.path())
        .args(["--keep", "alphabetical", "--format", "jsonl"])
        .output()
        .unwrap();
    assert!(jsonl_out.status.success());
    let lines: Vec<&str> = std::str::from_utf8(&jsonl_out.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(lines.len(), 1);
    let line_json: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert!(line_json["keeper"].as_str().unwrap().ends_with("a.txt"));

    // CSV
    let csv_out = deduper_bin()
        .arg(dir.path())
        .args(["--keep", "alphabetical", "--format", "csv"])
        .output()
        .unwrap();
    assert!(csv_out.status.success());
    let csv_text = String::from_utf8(csv_out.stdout).unwrap();
    assert!(csv_text.starts_with("group,action,size_bytes,path\n"));
    assert!(csv_text.contains("1,KEEP,14,"));
    assert!(csv_text.contains("1,DELETE,14,"));

    // Paths (only to_delete, not keeper)
    let paths_out = deduper_bin()
        .arg(dir.path())
        .args(["--keep", "alphabetical", "--format", "paths"])
        .output()
        .unwrap();
    assert!(paths_out.status.success());
    let paths_text = String::from_utf8(paths_out.stdout).unwrap();
    assert_eq!(paths_text.lines().count(), 1);
    assert!(paths_text.trim().ends_with("b with space.txt"));

    // Null (-0)
    let null_out = deduper_bin()
        .arg(dir.path())
        .args(["--keep", "alphabetical", "-0"])
        .output()
        .unwrap();
    assert!(null_out.status.success());
    assert!(null_out.stdout.ends_with(b"\0"));
    let stripped = &null_out.stdout[..null_out.stdout.len() - 1];
    assert!(
        std::str::from_utf8(stripped)
            .unwrap()
            .ends_with("b with space.txt")
    );
}

#[test]
fn cli_sort_reverse_top_and_summary_only() {
    let dir = tempdir().unwrap();
    // Small group: 2 copies of 10 bytes (reclaimable 10)
    write_file(dir.path(), "a_small_1.bin", &[1u8; 10]);
    write_file(dir.path(), "a_small_2.bin", &[1u8; 10]);
    // Big group: 2 copies of 500 bytes (reclaimable 500)
    write_file(dir.path(), "z_big_1.bin", &[2u8; 500]);
    write_file(dir.path(), "z_big_2.bin", &[2u8; 500]);

    // `--sort reclaimable --top 1` shows only the big group.
    let top_big = deduper_bin()
        .arg(dir.path())
        .args(["--sort", "reclaimable", "--top", "1", "--format", "json"])
        .output()
        .unwrap();
    assert!(top_big.status.success());
    let val: serde_json::Value = serde_json::from_slice(&top_big.stdout).unwrap();
    assert_eq!(val["groups"].as_array().unwrap().len(), 1);
    assert_eq!(val["groups"][0]["reclaimable_bytes"], 500);

    // `--sort reclaimable --reverse --top 1` shows only the small group.
    let top_small = deduper_bin()
        .arg(dir.path())
        .args([
            "--sort",
            "reclaimable",
            "--reverse",
            "--top",
            "1",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(top_small.status.success());
    let val: serde_json::Value = serde_json::from_slice(&top_small.stdout).unwrap();
    assert_eq!(val["groups"][0]["reclaimable_bytes"], 10);

    // `--summary-only` prints SUMMARY without group entries.
    let summary_out = deduper_bin()
        .arg(dir.path())
        .arg("--summary-only")
        .output()
        .unwrap();
    assert!(summary_out.status.success());
    let stdout = String::from_utf8_lossy(&summary_out.stdout);
    assert!(stdout.contains("SUMMARY:"));
    assert!(stdout.contains("Duplicate Groups:  2"));
    assert!(!stdout.contains("Duplicate Group:"));
}

#[test]
fn cli_si_bytes_color_verbose_quiet_and_no_progress_flags() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.bin", &[7u8; 1500]);
    write_file(dir.path(), "b.bin", &[7u8; 1500]);

    // --si prints 1.50 KB
    let si_out = deduper_bin()
        .arg(dir.path())
        .args(["--si", "--no-progress"])
        .output()
        .unwrap();
    assert!(si_out.status.success());
    assert!(String::from_utf8_lossy(&si_out.stdout).contains("1.50 KB"));

    // --bytes prints 1500 B
    let bytes_out = deduper_bin()
        .arg(dir.path())
        .arg("--bytes")
        .output()
        .unwrap();
    assert!(bytes_out.status.success());
    assert!(String::from_utf8_lossy(&bytes_out.stdout).contains("1500 B"));

    // --color always emits ANSI codes; --color never omits them
    let color_on = deduper_bin()
        .arg(dir.path())
        .args(["--color", "always"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&color_on.stdout).contains("\x1b[32m"));

    let color_off = deduper_bin()
        .arg(dir.path())
        .args(["--color", "never"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&color_off.stdout).contains("\x1b["));

    // -v prints Scan Stats to stderr
    let verbose_out = deduper_bin().arg(dir.path()).arg("-v").output().unwrap();
    assert!(verbose_out.status.success());
    assert!(String::from_utf8_lossy(&verbose_out.stderr).contains("Scan Stats:"));

    // -q suppresses human stdout completely, but still outputs machine-readable JSON
    let quiet_human = deduper_bin().arg(dir.path()).arg("-q").output().unwrap();
    assert!(quiet_human.status.success());
    assert!(quiet_human.stdout.is_empty());

    let quiet_json = deduper_bin()
        .arg(dir.path())
        .args(["-q", "--format", "json"])
        .output()
        .unwrap();
    assert!(quiet_json.status.success());
    let val: serde_json::Value = serde_json::from_slice(&quiet_json.stdout).unwrap();
    assert_eq!(val["summary"]["duplicate_groups"], 1);
}

#[test]
fn cli_check_exit_code_returns_zero_when_clean_and_two_when_duplicates_found() {
    let clean_dir = tempdir().unwrap();
    write_file(clean_dir.path(), "unique_1.txt", b"one");
    write_file(clean_dir.path(), "unique_2.txt", b"two");

    let clean_out = deduper_bin()
        .arg(clean_dir.path())
        .arg("--check")
        .output()
        .unwrap();
    assert_eq!(clean_out.status.code(), Some(0));

    let dup_dir = tempdir().unwrap();
    write_file(dup_dir.path(), "a.txt", b"dup");
    write_file(dup_dir.path(), "b.txt", b"dup");

    let dup_out = deduper_bin()
        .arg(dup_dir.path())
        .arg("--exit-code")
        .output()
        .unwrap();
    assert_eq!(dup_out.status.code(), Some(2));

    // Runtime error still returns exit code 1 (distinct from 2).
    let missing_out = deduper_bin()
        .arg(dup_dir.path().join("does_not_exist"))
        .arg("--check")
        .output()
        .unwrap();
    assert_eq!(missing_out.status.code(), Some(1));
}

#[test]
fn cli_json_with_delete_keeps_stdout_valid_json_and_color_always_overrides_no_color() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "a.txt", b"same");
    write_file(dir.path(), "b.txt", b"same");

    // NO_COLOR=1 with --color auto emits no ANSI; --color always overrides NO_COLOR=1.
    let auto_no_color = deduper_bin()
        .arg(dir.path())
        .env("NO_COLOR", "1")
        .args(["--color", "auto"])
        .output()
        .unwrap();
    assert!(auto_no_color.status.success());
    assert!(!String::from_utf8_lossy(&auto_no_color.stdout).contains("\x1b["));

    let always_with_no_color = deduper_bin()
        .arg(dir.path())
        .env("NO_COLOR", "1")
        .args(["--color", "always"])
        .output()
        .unwrap();
    assert!(always_with_no_color.status.success());
    assert!(String::from_utf8_lossy(&always_with_no_color.stdout).contains("\x1b[32m"));

    // --format json --delete --yes deletes duplicate without mixing human text into JSON stdout.
    let del_json = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--format",
            "json",
            "--delete",
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(del_json.status.success());
    let val: serde_json::Value = serde_json::from_slice(&del_json.stdout).unwrap();
    assert_eq!(val["summary"]["files_to_delete"], 1);
    assert!(dir.path().join("a.txt").exists());
    assert!(!dir.path().join("b.txt").exists());
}

#[test]
fn cli_sort_criteria_and_top_zero() {
    let dir = tempdir().unwrap();
    // 3 copies of 10 bytes (path a_*) -> count=3, size=10, reclaimable=20
    write_file(dir.path(), "a1.bin", &[1u8; 10]);
    write_file(dir.path(), "a2.bin", &[1u8; 10]);
    write_file(dir.path(), "a3.bin", &[1u8; 10]);
    // 2 copies of 100 bytes (path z_*) -> count=2, size=100, reclaimable=100
    write_file(dir.path(), "z1.bin", &[2u8; 100]);
    write_file(dir.path(), "z2.bin", &[2u8; 100]);

    let by_count = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--sort",
            "count",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(by_count.status.success());
    let val: serde_json::Value = serde_json::from_slice(&by_count.stdout).unwrap();
    assert_eq!(val["groups"][0]["file_size"], 10);

    let by_size = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--sort",
            "size",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(by_size.status.success());
    let val: serde_json::Value = serde_json::from_slice(&by_size.stdout).unwrap();
    assert_eq!(val["groups"][0]["file_size"], 100);

    let by_path = deduper_bin()
        .arg(dir.path())
        .args([
            "--keep",
            "alphabetical",
            "--sort",
            "path",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(by_path.status.success());
    let val: serde_json::Value = serde_json::from_slice(&by_path.stdout).unwrap();
    assert!(
        val["groups"][0]["keeper"]
            .as_str()
            .unwrap()
            .ends_with("a1.bin")
    );

    let top_zero = deduper_bin()
        .arg(dir.path())
        .args(["--top", "0", "--format", "json"])
        .output()
        .unwrap();
    assert!(top_zero.status.success());
    let val: serde_json::Value = serde_json::from_slice(&top_zero.stdout).unwrap();
    assert!(val["groups"].as_array().unwrap().is_empty());
}

#[test]
fn cli_hash_algorithms_and_persistent_cache_end_to_end() {
    let dir = tempdir().unwrap();
    let cache_dir = tempdir().unwrap();
    let cache_file = cache_dir.path().join("hashes.cache");

    let big = vec![0x77u8; 256 * 1024];
    write_file(dir.path(), "a.bin", &big);
    write_file(dir.path(), "b.bin", &big);

    for algo in ["blake3", "sha256", "xxh3"] {
        let out = deduper_bin()
            .arg(dir.path())
            .args(["--hash", algo, "--format", "json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "algo {algo} failed");
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(val["summary"]["duplicate_groups"], 1);
    }

    // Cold run with --cache=<PATH> and -v reports cache misses.
    let cache_arg = format!("--cache={}", cache_file.display());
    let cold = deduper_bin()
        .arg(dir.path())
        .args([&cache_arg, "-v"])
        .output()
        .unwrap();
    assert!(cold.status.success());
    let cold_stderr = String::from_utf8_lossy(&cold.stderr);
    assert!(cold_stderr.contains("Hash Cache:   0 hit(s), 4 miss(es)"));
    assert!(cache_file.exists());

    // Warm run reports 4 hits, 0 misses.
    let warm = deduper_bin()
        .arg(dir.path())
        .args([&cache_arg, "-v"])
        .output()
        .unwrap();
    assert!(warm.status.success());
    let warm_stderr = String::from_utf8_lossy(&warm.stderr);
    assert!(warm_stderr.contains("Hash Cache:   4 hit(s), 0 miss(es)"));
}

#[test]
fn cli_config_files_global_local_precedence_and_cli_override() {
    let work = tempdir().unwrap();
    let xdg_dir = tempdir().unwrap();
    let global_cfg = xdg_dir.path().join("deduper").join("config.toml");
    std::fs::create_dir_all(global_cfg.parent().unwrap()).unwrap();

    write_file(work.path(), "a.txt", b"dup");
    write_file(work.path(), "b.txt", b"dup");
    write_file(work.path(), "ignored/c.txt", b"dup");

    // Global config sets format = "json", exclude_dir = ["ignored"], and check = true.
    std::fs::write(
        &global_cfg,
        r#"
format = "json"
exclude_dir = ["ignored"]
check = true
"#,
    )
    .unwrap();

    // Local `.deduper.toml` in cwd overrides `keep` while inheriting global `format` and `exclude_dir`.
    std::fs::write(
        work.path().join(".deduper.toml"),
        r#"
keep = ["alphabetical"]
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_deduper"))
        .current_dir(work.path())
        .env("XDG_CONFIG_HOME", xdg_dir.path())
        .arg(work.path())
        .output()
        .unwrap();
    // `check = true` from global config -> exit code 2
    assert_eq!(out.status.code(), Some(2));
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    // `ignored/c.txt` excluded -> only 1 file to delete, keeper is `a.txt`
    assert_eq!(val["summary"]["files_to_delete"], 1);
    assert!(
        val["groups"][0]["keeper"]
            .as_str()
            .unwrap()
            .ends_with("a.txt")
    );

    // `--no-config` ignores both global and local configs -> default human output, exit 0, 2 files to delete.
    let no_cfg = Command::new(env!("CARGO_BIN_EXE_deduper"))
        .current_dir(work.path())
        .env("XDG_CONFIG_HOME", xdg_dir.path())
        .arg(work.path())
        .arg("--no-config")
        .output()
        .unwrap();
    assert_eq!(no_cfg.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&no_cfg.stdout);
    assert!(stdout.contains("Files to delete:   2"));

    // Explicit `--config <FILE>` loads only that file and fails if missing.
    let custom_cfg = work.path().join("custom.toml");
    std::fs::write(&custom_cfg, "format = \"paths\"\n").unwrap();
    let explicit = Command::new(env!("CARGO_BIN_EXE_deduper"))
        .current_dir(work.path())
        .env("XDG_CONFIG_HOME", xdg_dir.path())
        .arg(work.path())
        .args(["--config", custom_cfg.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(explicit.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(explicit.stdout).unwrap().lines().count(),
        2
    );

    let missing_cfg = deduper_bin()
        .arg(work.path())
        .args(["--config", "/nonexistent/config.toml"])
        .output()
        .unwrap();
    assert_eq!(missing_cfg.status.code(), Some(1));
}

#[test]
fn cli_generates_shell_completions_and_man_page() {
    for shell in ["bash", "zsh", "fish"] {
        let out = deduper_bin()
            .args(["--generate-completions", shell])
            .output()
            .unwrap();
        assert!(out.status.success(), "shell {shell} failed");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains("deduper"),
            "completion script for {shell} should reference deduper"
        );
    }

    let man = deduper_bin().arg("--generate-man").output().unwrap();
    assert!(man.status.success());
    let roff = String::from_utf8(man.stdout).unwrap();
    assert!(roff.contains(".TH deduper 1"));
    assert!(roff.contains(".SH OPTIONS"));
    assert!(roff.contains(r"\-\-hash"));
    assert!(roff.contains(r"\-\-cache"));
}
