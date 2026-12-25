use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{DedupError, DedupResult};
use crate::fs::FileInfo;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Checks whether the directory entry on disk (without following symlinks)
/// is still a regular file with the same identity, size, and modification
/// timestamp recorded when it was discovered.
pub fn file_identity_is_preserved(file: &FileInfo) -> bool {
    let Ok(metadata) = fs::symlink_metadata(&file.path) else {
        return false;
    };

    if !metadata.file_type().is_file() {
        return false;
    }

    let Ok(modified) = metadata.modified() else {
        return false;
    };

    file.identity.dev == metadata.dev()
        && file.identity.ino == metadata.ino()
        && file.size == metadata.len()
        && file.modified == modified
}

fn ensure_identity(file: &FileInfo) -> DedupResult<()> {
    if !file_identity_is_preserved(file) {
        return Err(DedupError::IdentityChanged {
            path: file.path.clone(),
        });
    }
    Ok(())
}

/// Verifies that `file` has not changed since discovery, then removes it.
pub fn remove_verified_file(file: &FileInfo) -> DedupResult<()> {
    ensure_identity(file)?;

    fs::remove_file(&file.path).map_err(|source| DedupError::Delete {
        path: file.path.clone(),
        source,
    })
}

/// Verifies that `file` has not changed since discovery, then moves it to the
/// operating system's Trash / Recycle Bin.
pub fn trash_verified_file(file: &FileInfo) -> DedupResult<()> {
    ensure_identity(file)?;

    trash::delete(&file.path).map_err(|err| DedupError::Action {
        action: "move to trash",
        path: file.path.clone(),
        message: err.to_string(),
    })
}

/// Computes the quarantined destination path for `file_path` under `dest_dir`,
/// preserving its relative path under whichever root in `roots` contains it.
pub(crate) fn quarantine_destination_in_roots(
    file_path: &Path,
    roots: &[PathBuf],
    dest_dir: &Path,
) -> PathBuf {
    for root in roots {
        if let Ok(rel) = file_path.strip_prefix(root) {
            if roots.len() > 1
                && let Some(root_name) = root.file_name()
            {
                return dest_dir.join(root_name).join(rel);
            }
            return dest_dir.join(rel);
        }
    }

    let fallback: PathBuf = file_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect();
    dest_dir.join(fallback)
}

/// Verifies `file` and moves it into `dest_dir`, preserving its relative
/// path under `roots` and avoiding clobbering existing files.
pub fn move_verified_file(
    file: &FileInfo,
    roots: &[PathBuf],
    dest_dir: &Path,
) -> DedupResult<PathBuf> {
    ensure_identity(file)?;

    let desired = quarantine_destination_in_roots(&file.path, roots, dest_dir);
    let target = unique_destination_path(desired);

    let parent = target.parent().ok_or_else(|| DedupError::Action {
        action: "move",
        path: file.path.clone(),
        message: format!("invalid destination path `{}`", target.display()),
    })?;

    fs::create_dir_all(parent).map_err(|err| DedupError::Action {
        action: "move",
        path: file.path.clone(),
        message: format!("failed to create directory `{}`: {err}", parent.display()),
    })?;

    match fs::rename(&file.path, &target) {
        Ok(()) => Ok(target),
        Err(err) if err.kind() == std::io::ErrorKind::CrossesDevices => {
            let tmp = unique_temp_path(parent);
            if let Err(copy_err) = fs::copy(&file.path, &tmp) {
                let _ = fs::remove_file(&tmp);
                return Err(DedupError::Action {
                    action: "move",
                    path: file.path.clone(),
                    message: copy_err.to_string(),
                });
            }
            if let Err(ren_err) = fs::rename(&tmp, &target) {
                let _ = fs::remove_file(&tmp);
                return Err(DedupError::Action {
                    action: "move",
                    path: file.path.clone(),
                    message: ren_err.to_string(),
                });
            }
            fs::remove_file(&file.path).map_err(|source| DedupError::Delete {
                path: file.path.clone(),
                source,
            })?;
            Ok(target)
        }
        Err(err) => Err(DedupError::Action {
            action: "move",
            path: file.path.clone(),
            message: err.to_string(),
        }),
    }
}

/// Atomically replaces `file` with a hard link to `keeper` (must be on the
/// same filesystem).
pub fn replace_with_hardlink(keeper: &FileInfo, file: &FileInfo) -> DedupResult<()> {
    ensure_identity(file)?;

    if keeper.identity.dev != file.identity.dev {
        return Err(DedupError::Action {
            action: "hardlink",
            path: file.path.clone(),
            message: format!(
                "keeper `{}` and target are on different filesystems",
                keeper.path.display()
            ),
        });
    }

    let parent = file.path.parent().ok_or_else(|| DedupError::Action {
        action: "hardlink",
        path: file.path.clone(),
        message: "target path has no parent directory".to_string(),
    })?;
    let tmp = unique_temp_path(parent);

    fs::hard_link(&keeper.path, &tmp).map_err(|err| DedupError::Action {
        action: "hardlink",
        path: file.path.clone(),
        message: err.to_string(),
    })?;

    if let Err(err) = fs::rename(&tmp, &file.path) {
        let _ = fs::remove_file(&tmp);
        return Err(DedupError::Action {
            action: "hardlink",
            path: file.path.clone(),
            message: err.to_string(),
        });
    }

    Ok(())
}

/// Computes the link target path for a symlink placed at `link_path` pointing
/// to `keeper_path` (either relative to `link_path`'s parent or absolute).
pub(crate) fn symlink_target_path(
    keeper_path: &Path,
    link_path: &Path,
    relative: bool,
) -> DedupResult<PathBuf> {
    let abs_keeper = fs::canonicalize(keeper_path).unwrap_or_else(|_| keeper_path.to_path_buf());
    if !relative {
        return Ok(abs_keeper);
    }

    let link_parent = link_path.parent().unwrap_or_else(|| Path::new("."));
    let abs_parent = fs::canonicalize(link_parent).unwrap_or_else(|_| link_parent.to_path_buf());

    Ok(compute_relative_path(&abs_parent, &abs_keeper))
}

/// Atomically replaces `file` with a symbolic link pointing to `keeper`.
pub fn replace_with_symlink(keeper: &FileInfo, file: &FileInfo, relative: bool) -> DedupResult<()> {
    ensure_identity(file)?;

    let target = symlink_target_path(&keeper.path, &file.path, relative)?;
    let parent = file.path.parent().ok_or_else(|| DedupError::Action {
        action: "symlink",
        path: file.path.clone(),
        message: "target path has no parent directory".to_string(),
    })?;
    let tmp = unique_temp_path(parent);

    std::os::unix::fs::symlink(&target, &tmp).map_err(|err| DedupError::Action {
        action: "symlink",
        path: file.path.clone(),
        message: err.to_string(),
    })?;

    if let Err(err) = fs::rename(&tmp, &file.path) {
        let _ = fs::remove_file(&tmp);
        return Err(DedupError::Action {
            action: "symlink",
            path: file.path.clone(),
            message: err.to_string(),
        });
    }

    Ok(())
}

/// Atomically replaces `file` with a copy-on-write reflink clone of `keeper`
/// (supported on APFS on macOS and Btrfs/XFS/bcachefs on Linux).
pub fn replace_with_reflink(keeper: &FileInfo, file: &FileInfo) -> DedupResult<()> {
    ensure_identity(file)?;

    let parent = file.path.parent().ok_or_else(|| DedupError::Action {
        action: "reflink",
        path: file.path.clone(),
        message: "target path has no parent directory".to_string(),
    })?;
    let tmp = unique_temp_path(parent);

    if let Err(err) = reflink_clone(&keeper.path, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(DedupError::Action {
            action: "reflink",
            path: file.path.clone(),
            message: err.to_string(),
        });
    }

    if let Err(err) = fs::rename(&tmp, &file.path) {
        let _ = fs::remove_file(&tmp);
        return Err(DedupError::Action {
            action: "reflink",
            path: file.path.clone(),
            message: err.to_string(),
        });
    }

    Ok(())
}

/// Removes empty ancestor directories of `removed_paths`, stopping before
/// any root in `stop_roots` (none of which are ever removed). Returns the
/// sorted list of pruned directories.
pub fn prune_empty_dirs(removed_paths: &[PathBuf], stop_roots: &[PathBuf]) -> Vec<PathBuf> {
    let stop_canons: Vec<PathBuf> = stop_roots
        .iter()
        .filter(|r| !r.as_os_str().is_empty())
        .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.clone()))
        .collect();
    if stop_canons.is_empty() {
        return Vec::new();
    }

    let mut pruned = HashSet::new();

    for path in removed_paths {
        let mut current = path.parent();
        while let Some(dir) = current {
            let dir_canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
            let under_some_root = stop_canons
                .iter()
                .any(|stop| dir_canon != *stop && dir_canon.starts_with(stop));
            if !under_some_root {
                break;
            }
            if fs::remove_dir(dir).is_ok() {
                pruned.insert(dir.to_path_buf());
                current = dir.parent();
            } else {
                break;
            }
        }
    }

    let mut out: Vec<PathBuf> = pruned.into_iter().collect();
    out.sort();
    out
}

fn unique_temp_path(parent: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".deduper-tmp-{pid}-{seq}"))
}

fn unique_destination_path(desired: PathBuf) -> PathBuf {
    if !desired.exists() && desired.symlink_metadata().is_err() {
        return desired;
    }

    let parent = desired.parent().unwrap_or_else(|| Path::new("."));
    let stem = desired
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "duplicate".to_string());
    let ext = desired
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for n in 1u64.. {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() && candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }

    desired
}

fn compute_relative_path(from_dir: &Path, to_path: &Path) -> PathBuf {
    let from_parts: Vec<Component<'_>> = from_dir.components().collect();
    let to_parts: Vec<Component<'_>> = to_path.components().collect();

    let common_len = from_parts
        .iter()
        .zip(to_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut rel = PathBuf::new();
    for _ in common_len..from_parts.len() {
        rel.push("..");
    }
    for part in &to_parts[common_len..] {
        rel.push(part.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    }
}

#[cfg(target_os = "macos")]
fn reflink_clone(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
    }

    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in source path"))?;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in destination path")
    })?;

    let rc = unsafe { clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn reflink_clone(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::raw::{c_int, c_ulong};

    // Linux FICLONE ioctl: _IOW(0x94, 9, int)
    const FICLONE: c_ulong = 0x4004_9409;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    let src_file = fs::File::open(src)?;
    let dst_file = fs::File::create(dst)?;

    let rc = unsafe { ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
    if rc == 0 {
        if let Ok(meta) = src_file.metadata() {
            let _ = dst_file.set_permissions(meta.permissions());
        }
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn reflink_clone(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "reflink is only supported on macOS (APFS) and Linux (Btrfs/XFS/bcachefs)",
    ))
}
