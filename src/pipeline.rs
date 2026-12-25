use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::cache::{CacheEntryKind, CacheKey, HashCache};
use crate::config::{DirMatchScope, HashAlgorithm, ScanConfig};
use crate::error::{DedupError, DedupResult, ScanWarning};
use crate::events::{Observer, Phase, ScanEvent};
use crate::fs::{FileIdentity, FileInfo, walk::find_files_with_warnings};
use crate::hash::fingerprint::{
    FINGERPRINT_BUF_SIZE, Fingerprint, SAMPLE_SIZE, fingerprint_file_with_buf,
};
use crate::hash::{
    ContentHash, HASH_BUF_SIZE, files_are_byte_identical, hash_file_with_buf_and_algorithm,
};

pub(crate) struct CandidateGroup {
    pub(crate) files: Vec<FileInfo>,
    pub(crate) is_full_hash: bool,
}

/// A confirmed group of files with identical full-content hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub files: Vec<FileInfo>,
}

/// A group of paths pointing to the exact same underlying inode (hard links).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardlinkGroup {
    pub identity: FileIdentity,
    pub size: u64,
    pub paths: Vec<PathBuf>,
}

/// Aggregate file counts and per-stage timings collected during a scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub discovered_files: usize,
    pub size_candidates: usize,
    pub fingerprint_candidates: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub discover_duration: Duration,
    pub fingerprint_duration: Duration,
    pub full_hash_duration: Duration,
    pub verify_bytes_duration: Duration,
    pub total_duration: Duration,
}

/// Result of running the read-only duplicate detection pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub groups: Vec<DuplicateGroup>,
    pub hardlinks: Vec<HardlinkGroup>,
    pub warnings: Vec<ScanWarning>,
    pub stats: ScanStats,
}

/// Executes the full read-only detection pipeline: discovery, size bucketing,
/// fingerprinting, and full-content hashing.
pub fn scan(config: &ScanConfig, observer: &dyn Observer) -> DedupResult<ScanReport> {
    config.validate()?;

    let total_start = Instant::now();
    let threads = config.effective_threads();
    let algorithm = config.hash_algorithm;
    let mut warnings = Vec::new();
    let mut stats = ScanStats::default();

    let cache = if let Some(cache_path) = &config.cache_path {
        if config.strict {
            Some(HashCache::load(cache_path)?)
        } else {
            let (loaded, warning) = HashCache::load_or_empty(cache_path);
            if let Some(w) = warning {
                observer.on_event(ScanEvent::Warning(&w));
                warnings.push(w);
            }
            Some(loaded)
        }
    } else {
        None
    };

    let discover_start = Instant::now();
    observer.on_event(ScanEvent::PhaseStarted(Phase::Discover));
    let mut files = Vec::new();

    // Canonicalize reference roots so overlapping scan roots still protect
    // files residing inside a reference directory.
    let ref_canons: Vec<PathBuf> = config
        .reference_dirs
        .iter()
        .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
        .collect();

    // Walk reference directories first so they claim their inodes with
    // `is_reference = true` before any overlapping scan root.
    for ref_dir in &config.reference_dirs {
        let mut ref_files = find_files_with_warnings(
            ref_dir,
            &config.filter,
            config.strict,
            observer,
            &mut warnings,
        )?;
        for file in &mut ref_files {
            file.is_reference = true;
            file.root_index = 0;
        }
        files.extend(ref_files);
    }

    for (root_idx, root) in config.roots.iter().enumerate() {
        let mut root_files =
            find_files_with_warnings(root, &config.filter, config.strict, observer, &mut warnings)?;
        for file in &mut root_files {
            file.root_index = root_idx;
            if !ref_canons.is_empty() {
                let canon = std::fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone());
                if ref_canons
                    .iter()
                    .any(|ref_root| canon.starts_with(ref_root))
                {
                    file.is_reference = true;
                }
            }
        }
        files.extend(root_files);
    }
    stats.discovered_files = files.len();
    stats.discover_duration = discover_start.elapsed();
    observer.on_event(ScanEvent::PhaseFinished(Phase::Discover));

    let fp_start = Instant::now();
    let mut hardlinks = Vec::new();
    observer.on_event(ScanEvent::PhaseStarted(Phase::Fingerprint));
    let same_size_files = filter_same_size_candidates(
        files,
        config.same_name,
        config.report_hardlinks,
        &mut hardlinks,
    );
    stats.size_candidates = same_size_files.len();
    let candidates = fingerprint_candidates_with_options(
        same_size_files,
        threads,
        algorithm,
        cache.as_ref(),
        config.strict,
        config.same_name,
        observer,
        &mut warnings,
    )?;
    stats.fingerprint_candidates = candidates.iter().map(|c| c.files.len()).sum();
    stats.fingerprint_duration = fp_start.elapsed();
    observer.on_event(ScanEvent::PhaseFinished(Phase::Fingerprint));

    let hash_start = Instant::now();
    observer.on_event(ScanEvent::PhaseStarted(Phase::FullHash));
    let mut groups = find_duplicates_with_options(
        candidates,
        observer,
        threads,
        algorithm,
        cache.as_ref(),
        config.strict,
        config.same_name,
        &mut warnings,
    )?;
    stats.full_hash_duration = hash_start.elapsed();
    observer.on_event(ScanEvent::PhaseFinished(Phase::FullHash));

    if let (Some(cache_path), Some(cache)) = (&config.cache_path, &cache) {
        stats.cache_hits = cache.hits();
        stats.cache_misses = cache.misses();
        if let Err(err) = cache.save(cache_path) {
            if config.strict {
                return Err(err);
            }
            let warning = ScanWarning::from_error(&err);
            observer.on_event(ScanEvent::Warning(&warning));
            warnings.push(warning);
        }
    }

    if config.verify_bytes && !groups.is_empty() {
        let verify_start = Instant::now();
        observer.on_event(ScanEvent::PhaseStarted(Phase::VerifyBytes));
        groups = verify_groups_byte_for_byte(groups, config.strict, observer, &mut warnings)?;
        stats.verify_bytes_duration = verify_start.elapsed();
        observer.on_event(ScanEvent::PhaseFinished(Phase::VerifyBytes));
    }

    groups = apply_dir_scope(groups, config.dir_scope);
    stats.total_duration = total_start.elapsed();

    Ok(ScanReport {
        groups,
        hardlinks,
        warnings,
        stats,
    })
}

fn apply_dir_scope(groups: Vec<DuplicateGroup>, scope: DirMatchScope) -> Vec<DuplicateGroup> {
    match scope {
        DirMatchScope::Any => groups,
        DirMatchScope::SameDirOnly => {
            let mut scoped = Vec::new();
            for group in groups {
                let mut by_parent: HashMap<Option<PathBuf>, Vec<FileInfo>> = HashMap::new();
                for file in group.files {
                    let parent = file.path.parent().map(std::path::Path::to_path_buf);
                    by_parent.entry(parent).or_default().push(file);
                }
                for (_, mut sub) in by_parent {
                    if sub.len() > 1 {
                        sub.sort_by(|a, b| a.path.cmp(&b.path));
                        scoped.push(DuplicateGroup { files: sub });
                    }
                }
            }
            sort_duplicate_groups(&mut scoped);
            scoped
        }
        DirMatchScope::CrossDirOnly => {
            let mut scoped: Vec<DuplicateGroup> = groups
                .into_iter()
                .filter(|group| {
                    let parents: HashSet<Option<&std::path::Path>> =
                        group.files.iter().map(|f| f.path.parent()).collect();
                    parents.len() > 1
                })
                .collect();
            sort_duplicate_groups(&mut scoped);
            scoped
        }
    }
}

fn sort_duplicate_groups(groups: &mut [DuplicateGroup]) {
    groups.sort_by(|a, b| {
        let reclaim_a = (a.files.len().saturating_sub(1) as u64).saturating_mul(a.files[0].size);
        let reclaim_b = (b.files.len().saturating_sub(1) as u64).saturating_mul(b.files[0].size);
        Reverse(reclaim_a)
            .cmp(&Reverse(reclaim_b))
            .then_with(|| a.files[0].path.cmp(&b.files[0].path))
    });
}

fn verify_groups_byte_for_byte(
    groups: Vec<DuplicateGroup>,
    strict: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<DuplicateGroup>> {
    let mut verified = Vec::with_capacity(groups.len());

    for group in groups {
        let mut subgroups: Vec<Vec<FileInfo>> = Vec::new();

        for file in group.files {
            observer.on_event(ScanEvent::ProcessingFile(&file.path));
            let mut placed = false;

            for subgroup in &mut subgroups {
                match files_are_byte_identical(&subgroup[0].path, &file.path) {
                    Ok(true) => {
                        subgroup.push(file.clone());
                        placed = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(err) if strict => return Err(err),
                    Err(err) => {
                        let warning = ScanWarning::from_error(&err);
                        observer.on_event(ScanEvent::Warning(&warning));
                        warnings.push(warning);
                        placed = true;
                        break;
                    }
                }
            }

            if !placed {
                subgroups.push(vec![file]);
            }
        }

        for mut subgroup in subgroups {
            if subgroup.len() > 1 {
                subgroup.sort_by(|a, b| a.path.cmp(&b.path));
                verified.push(DuplicateGroup { files: subgroup });
            }
        }
    }

    verified.sort_by(|a, b| {
        let reclaim_a = (a.files.len().saturating_sub(1) as u64).saturating_mul(a.files[0].size);
        let reclaim_b = (b.files.len().saturating_sub(1) as u64).saturating_mul(b.files[0].size);
        Reverse(reclaim_a)
            .cmp(&Reverse(reclaim_b))
            .then_with(|| a.files[0].path.cmp(&b.files[0].path))
    });

    Ok(verified)
}

/// Stage 0: Deduplicates hard links by inode (optionally recording hardlink
/// alias groups) and discards files with a unique size (or `(size, name)` when
/// `same_name` is set) in memory before performing any file I/O.
pub(crate) fn filter_same_size_candidates(
    files: Vec<FileInfo>,
    same_name: bool,
    report_hardlinks: bool,
    hardlinks: &mut Vec<HardlinkGroup>,
) -> Vec<FileInfo> {
    let mut seen_identities: HashSet<FileIdentity> = HashSet::with_capacity(files.len());
    let mut inode_aliases: HashMap<FileIdentity, (u64, Vec<PathBuf>)> = if report_hardlinks {
        HashMap::with_capacity(files.len())
    } else {
        HashMap::new()
    };
    let mut by_key: HashMap<(u64, Option<OsString>), Vec<FileInfo>> = HashMap::new();

    for file in files {
        if report_hardlinks {
            let entry = inode_aliases
                .entry(file.identity)
                .or_insert_with(|| (file.size, Vec::new()));
            if !entry.1.contains(&file.path) {
                entry.1.push(file.path.clone());
            }
        }
        if !seen_identities.insert(file.identity) {
            continue;
        }
        let name_key = if same_name {
            file.path.file_name().map(std::ffi::OsStr::to_os_string)
        } else {
            None
        };
        by_key.entry((file.size, name_key)).or_default().push(file);
    }

    if report_hardlinks {
        let mut collected: Vec<HardlinkGroup> = inode_aliases
            .into_iter()
            .filter_map(|(identity, (size, mut paths))| {
                if paths.len() > 1 {
                    paths.sort();
                    Some(HardlinkGroup {
                        identity,
                        size,
                        paths,
                    })
                } else {
                    None
                }
            })
            .collect();
        collected.sort_by(|a, b| {
            Reverse(a.size)
                .cmp(&Reverse(b.size))
                .then_with(|| a.paths[0].cmp(&b.paths[0]))
        });
        hardlinks.extend(collected);
    }

    by_key
        .into_values()
        .filter(|bucket| bucket.len() > 1)
        .flatten()
        .collect()
}

#[cfg(test)]
pub(crate) fn find_candidates(
    files: Vec<FileInfo>,
    threads: usize,
) -> DedupResult<Vec<CandidateGroup>> {
    let mut warnings = Vec::new();
    let mut hardlinks = Vec::new();
    find_candidates_with_options(
        files,
        threads,
        true,
        false,
        false,
        &crate::events::NoopObserver,
        &mut hardlinks,
        &mut warnings,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn find_candidates_with_options(
    files: Vec<FileInfo>,
    threads: usize,
    strict: bool,
    same_name: bool,
    report_hardlinks: bool,
    observer: &dyn Observer,
    hardlinks: &mut Vec<HardlinkGroup>,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<CandidateGroup>> {
    let same_size_files =
        filter_same_size_candidates(files, same_name, report_hardlinks, hardlinks);
    fingerprint_candidates_with_options(
        same_size_files,
        threads,
        HashAlgorithm::Blake3,
        None,
        strict,
        same_name,
        observer,
        warnings,
    )
}

#[allow(clippy::too_many_arguments)]
fn fingerprint_candidates_with_options(
    same_size_files: Vec<FileInfo>,
    threads: usize,
    algorithm: HashAlgorithm,
    cache: Option<&HashCache>,
    strict: bool,
    same_name: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<CandidateGroup>> {
    if same_size_files.is_empty() {
        return Ok(Vec::new());
    }

    let fingerprinted = parallel_try_map(
        same_size_files,
        threads,
        strict,
        observer,
        warnings,
        || vec![0u8; FINGERPRINT_BUF_SIZE],
        |file, buf| {
            observer.on_event(ScanEvent::ProcessingFile(&file.path));
            let expected_full = file.size < SAMPLE_SIZE;
            let cache_kind = if expected_full {
                CacheEntryKind::FullHash
            } else {
                CacheEntryKind::Fingerprint
            };
            let cache_key = cache.and_then(|_| CacheKey::from_file(&file, algorithm, cache_kind));

            if let (Some(cache), Some(key)) = (cache, cache_key)
                && let Some(digest) = cache.get(&key)
            {
                let fingerprint = Fingerprint::from_cached(file.size, digest, expected_full);
                return Ok((fingerprint, file));
            }

            let fingerprint = fingerprint_file_with_buf(&file, algorithm, buf)?;
            if let (Some(cache), Some(key)) = (cache, cache_key)
                && fingerprint.size() == file.size
                && fingerprint.is_full_hash() == expected_full
            {
                cache.insert(key, fingerprint.partial_hash());
            }
            Ok((fingerprint, file))
        },
    )?;

    let mut fingerprints: HashMap<(Fingerprint, Option<OsString>), Vec<FileInfo>> = HashMap::new();
    for (fingerprint, file) in fingerprinted {
        let name_key = if same_name {
            file.path.file_name().map(std::ffi::OsStr::to_os_string)
        } else {
            None
        };
        fingerprints
            .entry((fingerprint, name_key))
            .or_default()
            .push(file);
    }

    fingerprints.retain(|_, paths| paths.len() > 1);
    Ok(fingerprints
        .into_iter()
        .map(|((fp, _), files)| CandidateGroup {
            files,
            is_full_hash: fp.is_full_hash(),
        })
        .collect())
}

#[cfg(test)]
pub(crate) fn find_duplicates(
    candidates: Vec<CandidateGroup>,
    observer: &dyn Observer,
    threads: usize,
) -> DedupResult<Vec<DuplicateGroup>> {
    let mut warnings = Vec::new();
    find_duplicates_with_options(
        candidates,
        observer,
        threads,
        HashAlgorithm::Blake3,
        None,
        true,
        false,
        &mut warnings,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn find_duplicates_with_options(
    candidates: Vec<CandidateGroup>,
    observer: &dyn Observer,
    threads: usize,
    algorithm: HashAlgorithm,
    cache: Option<&HashCache>,
    strict: bool,
    same_name: bool,
    warnings: &mut Vec<ScanWarning>,
) -> DedupResult<Vec<DuplicateGroup>> {
    let mut confirmed = Vec::new();
    let mut needs_full_hash = Vec::new();

    for candidate_group in candidates {
        if candidate_group.files.len() <= 1 {
            continue;
        }

        // Files below the 192 KiB sampling threshold were already fully hashed
        // during fingerprinting — skip the redundant second disk read.
        if candidate_group.is_full_hash {
            confirmed.push(DuplicateGroup {
                files: candidate_group.files,
            });
        } else {
            needs_full_hash.extend(candidate_group.files);
        }
    }

    if !needs_full_hash.is_empty() {
        let hashed = parallel_try_map(
            needs_full_hash,
            threads,
            strict,
            observer,
            warnings,
            || vec![0u8; HASH_BUF_SIZE],
            |file, buf| {
                observer.on_event(ScanEvent::ProcessingFile(&file.path));
                let cache_key = cache
                    .and_then(|_| CacheKey::from_file(&file, algorithm, CacheEntryKind::FullHash));

                if let (Some(cache), Some(key)) = (cache, cache_key)
                    && let Some(digest) = cache.get(&key)
                {
                    return Ok((digest, file));
                }

                let (hash, bytes_read) =
                    hash_file_with_buf_and_algorithm(&file.path, algorithm, buf)?;
                if let (Some(cache), Some(key)) = (cache, cache_key)
                    && bytes_read == file.size
                {
                    cache.insert(key, hash);
                }
                Ok((hash, file))
            },
        )?;

        let mut duplicates: HashMap<(ContentHash, Option<OsString>), Vec<FileInfo>> =
            HashMap::new();
        for (hash, file) in hashed {
            let name_key = if same_name {
                file.path.file_name().map(std::ffi::OsStr::to_os_string)
            } else {
                None
            };
            duplicates.entry((hash, name_key)).or_default().push(file);
        }

        duplicates.retain(|_, paths| paths.len() > 1);
        confirmed.extend(
            duplicates
                .into_values()
                .map(|files| DuplicateGroup { files }),
        );
    }

    for group in &mut confirmed {
        group.files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    sort_duplicate_groups(&mut confirmed);

    Ok(confirmed)
}

/// Maps `items` across up to `threads` scoped worker threads using a shared
/// atomic work queue and one reusable byte scratch buffer per worker.
///
/// When `strict` is `false`, per-item errors are recorded as [`ScanWarning`]s
/// and emitted via `observer` instead of aborting the batch.
fn parallel_try_map<T, U, Init, F>(
    items: Vec<T>,
    threads: usize,
    strict: bool,
    observer: &dyn Observer,
    warnings: &mut Vec<ScanWarning>,
    init_buf: Init,
    f: F,
) -> DedupResult<Vec<U>>
where
    T: Send,
    U: Send,
    Init: Fn() -> Vec<u8> + Sync,
    F: Fn(T, &mut [u8]) -> DedupResult<U> + Sync,
{
    let worker_count = threads.max(1).min(items.len());
    if worker_count <= 1 {
        let mut buf = init_buf();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match f(item, &mut buf) {
                Ok(val) => out.push(val),
                Err(err) if strict => return Err(err),
                Err(err) => {
                    let warning = ScanWarning::from_error(&err);
                    observer.on_event(ScanEvent::Warning(&warning));
                    warnings.push(warning);
                }
            }
        }
        return Ok(out);
    }

    let slots: Vec<Mutex<Option<T>>> = items
        .into_iter()
        .map(|item| Mutex::new(Some(item)))
        .collect();
    let cursor = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let results: Mutex<Vec<U>> = Mutex::new(Vec::with_capacity(slots.len()));
    let collected_warnings: Mutex<Vec<ScanWarning>> = Mutex::new(Vec::new());
    let first_error: Mutex<Option<DedupError>> = Mutex::new(None);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let mut buf = init_buf();
                let mut local_results = Vec::new();
                let mut local_warnings = Vec::new();

                loop {
                    if strict && failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = cursor.fetch_add(1, Ordering::Relaxed);
                    if idx >= slots.len() {
                        break;
                    }
                    let item = slots[idx]
                        .lock()
                        .expect("slot lock poisoned")
                        .take()
                        .expect("slot claimed once");

                    match f(item, &mut buf) {
                        Ok(val) => local_results.push(val),
                        Err(err) if strict => {
                            failed.store(true, Ordering::Relaxed);
                            let mut err_slot = first_error.lock().expect("error lock poisoned");
                            if err_slot.is_none() {
                                *err_slot = Some(err);
                            }
                            break;
                        }
                        Err(err) => {
                            let warning = ScanWarning::from_error(&err);
                            observer.on_event(ScanEvent::Warning(&warning));
                            local_warnings.push(warning);
                        }
                    }
                }

                if !local_results.is_empty() {
                    results
                        .lock()
                        .expect("results lock poisoned")
                        .extend(local_results);
                }
                if !local_warnings.is_empty() {
                    collected_warnings
                        .lock()
                        .expect("warnings lock poisoned")
                        .extend(local_warnings);
                }
            });
        }
    });

    if let Some(err) = first_error.into_inner().expect("error lock poisoned") {
        return Err(err);
    }

    let mut worker_warnings = collected_warnings
        .into_inner()
        .expect("warnings lock poisoned");
    worker_warnings.sort_by(|a, b| a.path.cmp(&b.path));
    warnings.extend(worker_warnings);

    Ok(results.into_inner().expect("results lock poisoned"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::error::DedupError;
    use crate::events::NoopObserver;
    use tempfile::tempdir;

    const CHUNK_SIZE: usize = 64 * 1024;

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> FileInfo {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write test file");
        FileInfo::try_from(path).unwrap()
    }

    fn pattern(byte: u8, len: usize) -> Vec<u8> {
        vec![byte; len]
    }

    fn normalize_groups(mut groups: Vec<Vec<FileInfo>>) -> Vec<Vec<FileInfo>> {
        for group in &mut groups {
            group.sort_by(|a, b| a.path.cmp(&b.path));
        }
        groups.sort_by(|a, b| a.iter().map(|f| &f.path).cmp(b.iter().map(|f| &f.path)));
        groups
    }

    // ====================================================================
    // 0. Stage 0: filter_same_size_candidates
    // ====================================================================

    #[test]
    fn unique_sized_files_are_discarded_without_opening_them() {
        let dir = tempdir().unwrap();
        let unique_a = write_file(dir.path(), "unique_a.bin", b"123");
        let unique_b = write_file(dir.path(), "unique_b.bin", b"12345");
        std::fs::remove_file(&unique_b.path).unwrap();

        let result = find_candidates(vec![unique_a, unique_b], 2).unwrap();
        assert!(result.is_empty());
    }

    // ====================================================================
    // 1. find_candidates
    // ====================================================================

    #[test]
    fn empty_input_returns_empty_map() {
        let files: Vec<FileInfo> = vec![];
        let result = find_candidates(files, 1).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn all_unique_files_produce_no_candidates() {
        let dir = tempdir().unwrap();
        let files = vec![
            write_file(dir.path(), "a.bin", b"content A"),
            write_file(dir.path(), "b.bin", b"content B, different"),
            write_file(dir.path(), "c.bin", b"content C, also different"),
        ];
        let result = find_candidates(files, 2).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn duplicate_pair_is_grouped_and_isolated_from_uniques() {
        let dir = tempdir().unwrap();
        let content = pattern(0x55, 10 * 1024);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);
        let c = write_file(dir.path(), "c.bin", b"totally different, unique");
        let expected_names = vec![
            a.path.file_name().unwrap().to_os_string(),
            b.path.file_name().unwrap().to_os_string(),
        ];

        let result = find_candidates(vec![a, b, c], 2).unwrap();

        assert_eq!(result.len(), 1);
        let group = &result[0];
        assert!(group.is_full_hash, "10 KiB files should be fully hashed");
        let mut names: Vec<_> = group
            .files
            .iter()
            .map(|p| p.path.file_name().unwrap().to_os_string())
            .collect();
        names.sort();
        let mut expected = expected_names;
        expected.sort();
        assert_eq!(names, expected);
    }

    #[test]
    fn group_of_five_identical_files() {
        let dir = tempdir().unwrap();
        let content = pattern(0xAA, 5 * 1024);
        let files: Vec<FileInfo> = (0..5)
            .map(|i| write_file(dir.path(), &format!("dup_{i}.bin"), &content))
            .collect();

        let result = find_candidates(files, 4).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].files.len(), 5);
    }

    #[test]
    fn two_independent_duplicate_groups_stay_separate() {
        let dir = tempdir().unwrap();
        let content1 = pattern(0x11, 4096);
        let content2 = pattern(0x22, 8192);
        let files = vec![
            write_file(dir.path(), "a1.bin", &content1),
            write_file(dir.path(), "a2.bin", &content1),
            write_file(dir.path(), "b1.bin", &content2),
            write_file(dir.path(), "b2.bin", &content2),
        ];

        let result = find_candidates(files, 2).unwrap();
        assert_eq!(result.len(), 2);
        for group in result {
            assert_eq!(group.files.len(), 2);
        }
    }

    #[test]
    fn same_inode_listed_twice_is_deduplicated() {
        let dir = tempdir().unwrap();
        let file = write_file(dir.path(), "only.bin", b"just one file");
        let files = vec![file.clone(), file];

        let result = find_candidates(files, 2).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn errors_gracefully_when_a_same_size_file_vanishes_before_fingerprinting() {
        let dir = tempdir().unwrap();
        let good = write_file(dir.path(), "good.bin", b"same");
        let vanished = write_file(dir.path(), "vanished.bin", b"size");
        std::fs::remove_file(&vanished.path).unwrap();

        let result = find_candidates(vec![good, vanished], 2);
        assert!(matches!(result, Err(DedupError::Open { .. })));
    }

    // ====================================================================
    // 2. find_duplicates
    // ====================================================================

    #[test]
    fn empty_candidates_returns_empty_duplicates() {
        let result = find_duplicates(Vec::new(), &NoopObserver, 2).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn single_member_groups_produce_no_duplicates() {
        let dir = tempdir().unwrap();
        let file_info = write_file(dir.path(), "solo.bin", b"only one");
        let candidates = vec![CandidateGroup {
            files: vec![file_info],
            is_full_hash: false,
        }];

        let result = find_duplicates(candidates, &NoopObserver, 2).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn true_duplicates_in_a_single_candidate_group_are_reported() {
        let dir = tempdir().unwrap();
        let content = pattern(0x66, 2048);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);
        let candidates = vec![CandidateGroup {
            files: vec![a, b],
            is_full_hash: false,
        }];

        let result = find_duplicates(candidates, &NoopObserver, 2).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].files.len(), 2);
    }

    #[test]
    fn small_candidate_groups_skip_redundant_full_hash_pass() {
        let dir = tempdir().unwrap();
        let content = pattern(0x33, 4096);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);

        let candidates = find_candidates(vec![a, b], 2).unwrap();
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].is_full_hash);

        let full_hash_calls = AtomicUsize::new(0);
        let observer = |event: ScanEvent<'_>| {
            if matches!(event, ScanEvent::ProcessingFile(_)) {
                full_hash_calls.fetch_add(1, Ordering::Relaxed);
            }
        };

        let duplicates = find_duplicates(candidates, &observer, 2).unwrap();
        assert_eq!(duplicates.len(), 1);
        assert_eq!(duplicates[0].files.len(), 2);
        assert_eq!(
            full_hash_calls.load(Ordering::Relaxed),
            0,
            "files < 192 KiB should skip full re-hashing"
        );
    }

    #[test]
    fn group_of_three_true_duplicates_stays_together() {
        let dir = tempdir().unwrap();
        let content = pattern(0x99, 2048);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);
        let c = write_file(dir.path(), "c.bin", &content);
        let candidates = vec![CandidateGroup {
            files: vec![a, b, c],
            is_full_hash: false,
        }];

        let result = find_duplicates(candidates, &NoopObserver, 2).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].files.len(), 3);
    }

    #[test]
    fn multiple_candidate_groups_are_all_processed() {
        let dir = tempdir().unwrap();
        let content1 = pattern(0x11, 1024);
        let content2 = pattern(0x22, 2048);
        let a1 = write_file(dir.path(), "a1.bin", &content1);
        let a2 = write_file(dir.path(), "a2.bin", &content1);
        let b1 = write_file(dir.path(), "b1.bin", &content2);
        let b2 = write_file(dir.path(), "b2.bin", &content2);

        let expected = normalize_groups(vec![
            vec![a1.clone(), a2.clone()],
            vec![b1.clone(), b2.clone()],
        ]);
        let candidates = vec![
            CandidateGroup {
                files: vec![a1, a2],
                is_full_hash: false,
            },
            CandidateGroup {
                files: vec![b1, b2],
                is_full_hash: false,
            },
        ];

        let result = find_duplicates(candidates, &NoopObserver, 4).unwrap();
        let normalized = normalize_groups(result.into_iter().map(|g| g.files).collect());
        assert_eq!(normalized, expected);
    }

    #[test]
    fn splits_apart_a_fingerprint_false_positive() {
        let dir = tempdir().unwrap();
        let size = 400 * 1024;
        let mut a = pattern(0x66, size);
        let mut b = pattern(0x66, size);
        let gap = CHUNK_SIZE + 500;
        a[gap] = 0x01;
        b[gap] = 0x02;
        let path_a = write_file(dir.path(), "a.bin", &a);
        let path_b = write_file(dir.path(), "b.bin", &b);

        let candidates = vec![CandidateGroup {
            files: vec![path_a, path_b],
            is_full_hash: false,
        }];

        let result = find_duplicates(candidates, &NoopObserver, 2).unwrap();
        assert!(
            result.is_empty(),
            "false-positive candidates should be split apart, not reported as duplicates"
        );
    }

    #[test]
    fn propagates_error_when_a_candidate_file_vanishes_before_hashing() {
        let dir = tempdir().unwrap();
        let content = pattern(0x22, 5 * 1024);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);
        std::fs::remove_file(&a.path).unwrap();

        let candidates = vec![CandidateGroup {
            files: vec![a, b],
            is_full_hash: false,
        }];
        let result = find_duplicates(candidates, &NoopObserver, 2);
        assert!(result.is_err());
    }

    // ====================================================================
    // 3. Integration: find_candidates -> find_duplicates
    // ====================================================================

    #[test]
    fn integration_genuine_duplicates_survive_both_stages() {
        let dir = tempdir().unwrap();
        let content = pattern(0x77, 400 * 1024);
        let files = vec![
            write_file(dir.path(), "a.bin", &content),
            write_file(dir.path(), "b.bin", &content),
        ];

        let candidates = find_candidates(files, 2).unwrap();
        assert!(!candidates[0].is_full_hash);
        let duplicates = find_duplicates(candidates, &NoopObserver, 2).unwrap();

        assert_eq!(duplicates.len(), 1);
        assert_eq!(duplicates[0].files.len(), 2);
    }

    #[test]
    fn integration_fingerprint_false_positive_ends_up_empty() {
        let dir = tempdir().unwrap();
        let size = 400 * 1024;
        let mut a = pattern(0x66, size);
        let mut b = pattern(0x66, size);
        let gap = CHUNK_SIZE + 500;
        a[gap] = 0x01;
        b[gap] = 0x02;
        let files = vec![
            write_file(dir.path(), "a.bin", &a),
            write_file(dir.path(), "b.bin", &b),
        ];

        let candidates = find_candidates(files, 2).unwrap();
        assert_eq!(
            candidates.len(),
            1,
            "should still collide at the cheap fingerprint stage"
        );
        assert!(!candidates[0].is_full_hash);

        let duplicates = find_duplicates(candidates, &NoopObserver, 2).unwrap();
        assert!(
            duplicates.is_empty(),
            "full-content hash should have told them apart"
        );
    }

    #[test]
    fn integration_mixed_batch_finds_only_genuine_duplicates() {
        let dir = tempdir().unwrap();

        let unique1 = write_file(dir.path(), "unique1.bin", b"nothing else looks like this");
        let unique2 = write_file(dir.path(), "unique2.bin", &pattern(0x9A, 20 * 1024));

        let small_dup_content = pattern(0x44, 3 * 1024);
        let small_a = write_file(dir.path(), "small_a.bin", &small_dup_content);
        let small_b = write_file(dir.path(), "small_b.bin", &small_dup_content);

        let large_dup_content = pattern(0x55, 400 * 1024);
        let large_a = write_file(dir.path(), "large_a.bin", &large_dup_content);
        let large_b = write_file(dir.path(), "large_b.bin", &large_dup_content);

        let size = 400 * 1024;
        let mut fake_a = pattern(0x66, size);
        let mut fake_b = pattern(0x66, size);
        let gap = CHUNK_SIZE + 500;
        fake_a[gap] = 0x01;
        fake_b[gap] = 0x02;
        let fake_a_file = write_file(dir.path(), "fake_a.bin", &fake_a);
        let fake_b_file = write_file(dir.path(), "fake_b.bin", &fake_b);

        let expected = normalize_groups(vec![
            vec![small_a.clone(), small_b.clone()],
            vec![large_a.clone(), large_b.clone()],
        ]);

        let files = vec![
            unique1,
            unique2,
            small_a,
            small_b,
            large_a,
            large_b,
            fake_a_file,
            fake_b_file,
        ];

        let candidates = find_candidates(files, 4).unwrap();
        let duplicates = find_duplicates(candidates, &NoopObserver, 4).unwrap();
        let normalized = normalize_groups(duplicates.into_iter().map(|g| g.files).collect());

        assert_eq!(normalized, expected);
    }

    // ====================================================================
    // 4. White-box tests for verify_groups_byte_for_byte, dir_scope & warnings
    // ====================================================================

    #[test]
    fn verify_groups_byte_for_byte_splits_a_synthetic_hash_collision() {
        let dir = tempdir().unwrap();
        let a = write_file(dir.path(), "a.bin", b"identical payload");
        let b = write_file(dir.path(), "b.bin", b"identical payload");
        let imposter = write_file(dir.path(), "imposter.bin", b"different payload");

        let mut warnings = Vec::new();
        let groups = vec![DuplicateGroup {
            files: vec![a.clone(), imposter, b.clone()],
        }];
        let verified =
            verify_groups_byte_for_byte(groups, true, &NoopObserver, &mut warnings).unwrap();

        assert!(warnings.is_empty());
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].files.len(), 2);
        assert_eq!(verified[0].files[0].path, a.path);
        assert_eq!(verified[0].files[1].path, b.path);
    }

    #[test]
    fn verify_groups_byte_for_byte_drops_group_when_all_files_differ() {
        let dir = tempdir().unwrap();
        let a = write_file(dir.path(), "a.bin", b"content one");
        let b = write_file(dir.path(), "b.bin", b"content two");

        let mut warnings = Vec::new();
        let verified = verify_groups_byte_for_byte(
            vec![DuplicateGroup { files: vec![a, b] }],
            true,
            &NoopObserver,
            &mut warnings,
        )
        .unwrap();

        assert!(verified.is_empty());
    }

    #[test]
    fn verify_groups_byte_for_byte_warns_or_errors_when_file_vanishes() {
        let dir = tempdir().unwrap();
        let a = write_file(dir.path(), "a.bin", b"same");
        let b = write_file(dir.path(), "b.bin", b"same");
        std::fs::remove_file(&b.path).unwrap();

        let mut warnings = Vec::new();
        let warned = verify_groups_byte_for_byte(
            vec![DuplicateGroup {
                files: vec![a.clone(), b.clone()],
            }],
            false,
            &NoopObserver,
            &mut warnings,
        )
        .unwrap();
        assert!(warned.is_empty());
        assert_eq!(warnings.len(), 1);

        let mut strict_warnings = Vec::new();
        let strict = verify_groups_byte_for_byte(
            vec![DuplicateGroup { files: vec![a, b] }],
            true,
            &NoopObserver,
            &mut strict_warnings,
        );
        assert!(strict.is_err());
    }

    #[test]
    fn apply_dir_scope_splits_same_dir_and_filters_cross_dir() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("d1")).unwrap();
        std::fs::create_dir_all(dir.path().join("d2")).unwrap();
        std::fs::create_dir_all(dir.path().join("d3")).unwrap();

        let d1_a = write_file(dir.path(), "d1/a.bin", b"same");
        let d1_b = write_file(dir.path(), "d1/b.bin", b"same");
        let d2_a = write_file(dir.path(), "d2/a.bin", b"same");
        let d2_b = write_file(dir.path(), "d2/b.bin", b"same");
        let d3_solo = write_file(dir.path(), "d3/solo.bin", b"same");

        let mixed = vec![DuplicateGroup {
            files: vec![
                d1_a.clone(),
                d1_b.clone(),
                d2_a.clone(),
                d2_b.clone(),
                d3_solo,
            ],
        }];

        // SameDirOnly should split into 2 groups (d1 and d2) and drop solo d3.
        let same_only = apply_dir_scope(mixed.clone(), DirMatchScope::SameDirOnly);
        assert_eq!(same_only.len(), 2);
        assert!(same_only.iter().all(|g| g.files.len() == 2));

        // CrossDirOnly keeps the mixed group (3 distinct parents) and drops single-dir groups.
        let single_dir_only = vec![DuplicateGroup {
            files: vec![d1_a, d1_b],
        }];
        assert_eq!(apply_dir_scope(mixed, DirMatchScope::CrossDirOnly).len(), 1);
        assert!(apply_dir_scope(single_dir_only, DirMatchScope::CrossDirOnly).is_empty());
    }

    #[test]
    fn warn_and_continue_skips_vanished_file_during_parallel_fingerprinting() {
        let dir = tempdir().unwrap();
        let good_a = write_file(dir.path(), "good_a.bin", b"same_size");
        let good_b = write_file(dir.path(), "good_b.bin", b"same_size");
        let vanished = write_file(dir.path(), "vanished.bin", b"same_size");
        std::fs::remove_file(&vanished.path).unwrap();

        let mut warnings = Vec::new();
        let mut hardlinks = Vec::new();
        let candidates = find_candidates_with_options(
            vec![good_a, good_b, vanished],
            4,
            false,
            false,
            false,
            &NoopObserver,
            &mut hardlinks,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].files.len(), 2);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn warn_and_continue_skips_vanished_file_during_parallel_full_hashing() {
        let dir = tempdir().unwrap();
        let payload = pattern(0x42, 220 * 1024);
        let a = write_file(dir.path(), "a.bin", &payload);
        let b = write_file(dir.path(), "b.bin", &payload);
        let vanished = write_file(dir.path(), "vanished.bin", &payload);
        std::fs::remove_file(&vanished.path).unwrap();

        let candidates = vec![CandidateGroup {
            files: vec![a, b, vanished],
            is_full_hash: false,
        }];
        let mut warnings = Vec::new();
        let dups = find_duplicates_with_options(
            candidates,
            &NoopObserver,
            4,
            HashAlgorithm::Blake3,
            None,
            false,
            false,
            &mut warnings,
        )
        .unwrap();

        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].files.len(), 2);
        assert_eq!(warnings.len(), 1);
    }
}
