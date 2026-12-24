use std::collections::{HashMap, HashSet};

use blake3::Hash;

use crate::config::ScanConfig;
use crate::error::DedupResult;
use crate::events::{Observer, Phase, ScanEvent};
use crate::fs::{FileIdentity, FileInfo, walk::find_files};
use crate::hash::fingerprint::{Fingerprint, fingerprint_file};
use crate::hash::hash_file;

pub(crate) struct CandidateGroup {
    pub(crate) files: Vec<FileInfo>,
}

/// A confirmed group of files with identical full-content hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub files: Vec<FileInfo>,
}

/// Result of running the read-only duplicate detection pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub groups: Vec<DuplicateGroup>,
}

/// Executes the full read-only detection pipeline: discovery, fingerprinting,
/// and full-content hashing.
pub fn scan(config: &ScanConfig, observer: &dyn Observer) -> DedupResult<ScanReport> {
    observer.on_event(ScanEvent::PhaseStarted(Phase::Discover));
    let files = find_files(&config.root_dir, &config.filter)?;
    observer.on_event(ScanEvent::PhaseFinished(Phase::Discover));

    observer.on_event(ScanEvent::PhaseStarted(Phase::Fingerprint));
    let candidates = find_candidates(files)?;
    observer.on_event(ScanEvent::PhaseFinished(Phase::Fingerprint));

    observer.on_event(ScanEvent::PhaseStarted(Phase::FullHash));
    let groups = find_duplicates(candidates, observer)?;
    observer.on_event(ScanEvent::PhaseFinished(Phase::FullHash));

    Ok(ScanReport { groups })
}

pub(crate) fn find_candidates(files: Vec<FileInfo>) -> DedupResult<Vec<CandidateGroup>> {
    let mut seen_identities: HashSet<FileIdentity> = HashSet::with_capacity(files.len());
    let mut fingerprints: HashMap<Fingerprint, Vec<FileInfo>> = HashMap::new();

    for file in files {
        if !seen_identities.insert(file.identity) {
            continue;
        }
        let fingerprint = fingerprint_file(&file)?;
        fingerprints.entry(fingerprint).or_default().push(file);
    }

    fingerprints.retain(|_, paths| paths.len() > 1);
    Ok(fingerprints
        .into_values()
        .map(|files| CandidateGroup { files })
        .collect())
}

pub(crate) fn find_duplicates(
    candidates: Vec<CandidateGroup>,
    observer: &dyn Observer,
) -> DedupResult<Vec<DuplicateGroup>> {
    let mut duplicates: HashMap<Hash, Vec<FileInfo>> = HashMap::new();

    for candidate_group in candidates {
        for file in candidate_group.files {
            observer.on_event(ScanEvent::ProcessingFile(&file.path));
            let hash = hash_file(&file.path)?;
            duplicates.entry(hash).or_default().push(file);
        }
    }

    duplicates.retain(|_, paths| paths.len() > 1);

    Ok(duplicates
        .into_values()
        .map(|files| DuplicateGroup { files })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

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
    // 1. find_candidates
    // ====================================================================

    #[test]
    fn empty_input_returns_empty_map() {
        let files: Vec<FileInfo> = vec![];
        let result = find_candidates(files).unwrap();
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
        let result = find_candidates(files).unwrap();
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

        let result = find_candidates(vec![a, b, c]).unwrap();

        assert_eq!(result.len(), 1);
        let group = &result[0];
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

        let result = find_candidates(files).unwrap();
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

        let result = find_candidates(files).unwrap();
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

        let result = find_candidates(files).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn errors_gracefully_when_a_file_vanishes_before_fingerprinting() {
        let dir = tempdir().unwrap();
        let good = write_file(dir.path(), "good.bin", b"fine");
        let vanished = write_file(dir.path(), "vanished.bin", b"gone soon");
        std::fs::remove_file(&vanished.path).unwrap();

        let result = find_candidates(vec![good, vanished]);
        assert!(matches!(result, Err(DedupError::Open { .. })));
    }

    // ====================================================================
    // 2. find_duplicates
    // ====================================================================

    #[test]
    fn empty_candidates_returns_empty_duplicates() {
        let result = find_duplicates(Vec::new(), &NoopObserver).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn single_member_groups_produce_no_duplicates() {
        let dir = tempdir().unwrap();
        let file_info = write_file(dir.path(), "solo.bin", b"only one");
        let candidates = vec![CandidateGroup {
            files: vec![file_info],
        }];

        let result = find_duplicates(candidates, &NoopObserver).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn true_duplicates_in_a_single_candidate_group_are_reported() {
        let dir = tempdir().unwrap();
        let content = pattern(0x66, 2048);
        let a = write_file(dir.path(), "a.bin", &content);
        let b = write_file(dir.path(), "b.bin", &content);
        let candidates = vec![CandidateGroup { files: vec![a, b] }];

        let result = find_duplicates(candidates, &NoopObserver).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].files.len(), 2);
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
        }];

        let result = find_duplicates(candidates, &NoopObserver).unwrap();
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
            },
            CandidateGroup {
                files: vec![b1, b2],
            },
        ];

        let result = find_duplicates(candidates, &NoopObserver).unwrap();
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
        }];

        let result = find_duplicates(candidates, &NoopObserver).unwrap();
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

        let candidates = vec![CandidateGroup { files: vec![a, b] }];
        let result = find_duplicates(candidates, &NoopObserver);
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

        let candidates = find_candidates(files).unwrap();
        let duplicates = find_duplicates(candidates, &NoopObserver).unwrap();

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

        let candidates = find_candidates(files).unwrap();
        assert_eq!(
            candidates.len(),
            1,
            "should still collide at the cheap fingerprint stage"
        );

        let duplicates = find_duplicates(candidates, &NoopObserver).unwrap();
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

        let candidates = find_candidates(files).unwrap();
        let duplicates = find_duplicates(candidates, &NoopObserver).unwrap();
        let normalized = normalize_groups(duplicates.into_iter().map(|g| g.files).collect());

        assert_eq!(normalized, expected);
    }
}
