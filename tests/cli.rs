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
