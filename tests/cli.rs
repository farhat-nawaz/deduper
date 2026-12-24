#![cfg(feature = "cli")]

use std::path::Path;
use std::process::Command;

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
fn cli_delete_removes_duplicate_and_keeps_one_copy() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "copy_1.txt", b"same data here");
    write_file(dir.path(), "copy_2.txt", b"same data here");
    write_file(dir.path(), "unique.txt", b"different data");

    let output = deduper_bin()
        .arg(dir.path())
        .arg("--delete")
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
