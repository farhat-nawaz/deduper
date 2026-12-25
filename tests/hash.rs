use std::io::Write;
use std::path::{Path, PathBuf};

use deduper::HashAlgorithm;
use deduper::error::DedupError;
use deduper::fs::FileInfo;
use deduper::hash::fingerprint::{fingerprint_file, fingerprint_file_with_algorithm};
use deduper::hash::{files_are_byte_identical, hash_file, hash_file_with_algorithm};
use tempfile::{NamedTempFile, tempdir};

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> FileInfo {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write test file");
    FileInfo::try_from(path).unwrap()
}

fn file_with(bytes: &[u8]) -> NamedTempFile {
    let mut f = NamedTempFile::new().expect("create temp file");
    f.write_all(bytes).expect("write temp file");
    f.flush().expect("flush temp file");
    f
}

fn sparse_file(dir: &Path, name: &str, len: u64) -> PathBuf {
    let path = dir.join(name);
    let f = std::fs::File::create(&path).expect("create sparse file");
    f.set_len(len).expect("set sparse file length");
    path
}

fn pattern(byte: u8, len: usize) -> Vec<u8> {
    vec![byte; len]
}

fn info_for(path: &Path) -> FileInfo {
    FileInfo::try_from(path.to_path_buf()).unwrap()
}

// ====================================================================
// 1. hash_file
// ====================================================================

#[test]
fn hashes_a_normal_file_successfully() {
    let dir = tempdir().unwrap();
    let file_info = write_file(dir.path(), "normal.bin", b"just some ordinary content");
    assert!(hash_file(&file_info.path).is_ok());
}

#[test]
fn same_content_produces_same_hash() {
    let dir = tempdir().unwrap();
    let content = pattern(0x88, 50 * 1024);
    let a = write_file(dir.path(), "a.bin", &content);
    let b = write_file(dir.path(), "b.bin", &content);
    assert_eq!(hash_file(&a.path).unwrap(), hash_file(&b.path).unwrap());
}

#[test]
fn different_content_produces_different_hash() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.bin", b"content A");
    let b = write_file(dir.path(), "b.bin", b"content B, not the same");
    assert_ne!(hash_file(&a.path).unwrap(), hash_file(&b.path).unwrap());
}

#[test]
fn empty_file_hashes_successfully() {
    let dir = tempdir().unwrap();
    let file_info = write_file(dir.path(), "empty.bin", b"");
    assert!(hash_file(&file_info.path).is_ok());
}

#[test]
fn hash_errors_on_nonexistent_file() {
    let path = PathBuf::from("/definitely/does/not/exist/abc123.bin");
    assert!(hash_file(&path).is_err());
}

#[test]
fn hashing_does_not_modify_the_file() {
    let dir = tempdir().unwrap();
    let content = pattern(0x33, 50 * 1024);
    let file_info = write_file(dir.path(), "untouched.bin", &content);
    let before = std::fs::read(&file_info.path).unwrap();

    let _ = hash_file(&file_info.path).unwrap();

    let after = std::fs::read(&file_info.path).unwrap();
    assert_eq!(before, after);
}

#[test]
fn hashing_is_deterministic() {
    let dir = tempdir().unwrap();
    let content = pattern(0x77, 10 * 1024);
    let file_info = write_file(dir.path(), "stable.bin", &content);
    assert_eq!(
        hash_file(&file_info.path).unwrap(),
        hash_file(&file_info.path).unwrap()
    );
}

#[test]
#[ignore = "slow: allocates a multi-GB sparse file"]
fn hashes_multi_gigabyte_file_without_panicking() {
    let dir = tempdir().unwrap();
    let path = sparse_file(dir.path(), "huge.bin", 4 * 1024 * 1024 * 1024);
    assert!(hash_file(&path).is_ok());
}

// ====================================================================
// 2. fingerprint_file (public contract)
// ====================================================================

#[test]
fn fingerprint_errors_on_directory_path() {
    let dir = tempdir().expect("create temp dir");
    assert!(
        matches!(fingerprint_file(&info_for(dir.path())), Err(DedupError::Read { source, .. }) if source.kind() == std::io::ErrorKind::IsADirectory)
    );
}

#[cfg(unix)]
#[test]
fn fingerprint_errors_on_unreadable_file() {
    use std::os::unix::fs::PermissionsExt;

    let file = file_with(b"top secret");
    let file_info = info_for(file.path());
    let mut perms = std::fs::metadata(&file_info.path).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(file.path(), perms).unwrap();

    let result = fingerprint_file(&file_info);

    let mut perms = std::fs::metadata(file.path()).unwrap().permissions();
    perms.set_mode(0o644);
    std::fs::set_permissions(file.path(), perms).unwrap();

    assert!(
        matches!(result, Err(DedupError::Open { source, .. }) if source.kind() == std::io::ErrorKind::PermissionDenied)
    );
}

#[cfg(unix)]
#[test]
fn valid_symlink_matches_its_target_fingerprint() {
    let target = file_with(b"hello world, this is the target file");
    let dir = tempdir().unwrap();
    let link = dir.path().join("good_link");
    std::os::unix::fs::symlink(target.path(), &link).unwrap();

    let direct = fingerprint_file(&info_for(target.path())).unwrap();
    let via_link = fingerprint_file(&info_for(&link)).unwrap();
    assert_eq!(direct.size(), via_link.size());
    assert_eq!(direct.partial_hash(), via_link.partial_hash());
}

#[test]
fn fingerprint_handles_unicode_and_symbols_in_filename() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("héllo wörld 世界 🚀.bin");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"unicode path test").unwrap();
    f.flush().unwrap();
    assert!(fingerprint_file(&info_for(&path)).is_ok());
}

#[test]
fn empty_file_fingerprints_with_size_zero() {
    let file = file_with(b"");
    let result = fingerprint_file(&info_for(file.path())).expect("empty file should not error");
    assert_eq!(result.size(), 0);
}

#[test]
fn single_byte_file_fingerprints_successfully() {
    let file = file_with(&[0x7F]);
    let result = fingerprint_file(&info_for(file.path())).expect("1-byte file should not error");
    assert_eq!(result.size(), 1);
}

#[test]
fn same_content_gives_same_fingerprint() {
    let bytes = pattern(0x42, 500 * 1024);
    let a = file_with(&bytes);
    let b = file_with(&bytes);
    let ra = fingerprint_file(&info_for(a.path())).unwrap();
    let rb = fingerprint_file(&info_for(b.path())).unwrap();
    assert_eq!(ra.size(), rb.size());
    assert_eq!(ra.partial_hash(), rb.partial_hash());
}

#[test]
fn repeated_fingerprints_are_deterministic() {
    let bytes = pattern(0x99, 10 * 1024);
    let file = file_with(&bytes);
    let r1 = fingerprint_file(&info_for(file.path())).unwrap();
    let r2 = fingerprint_file(&info_for(file.path())).unwrap();
    assert_eq!(r1.partial_hash(), r2.partial_hash());
}

#[test]
fn small_files_one_byte_apart_fingerprint_differently() {
    let mut a = pattern(0x00, 10 * 1024);
    let b = a.clone();
    a[5_000] = 0xFF;

    let fa = file_with(&a);
    let fb = file_with(&b);
    let ra = fingerprint_file(&info_for(fa.path())).unwrap();
    let rb = fingerprint_file(&info_for(fb.path())).unwrap();

    assert_eq!(ra.size(), rb.size());
    assert_ne!(ra.partial_hash(), rb.partial_hash());
}

#[test]
fn fingerprinting_does_not_modify_the_file() {
    let bytes = pattern(0x33, 300 * 1024);
    let file = file_with(&bytes);
    let before = std::fs::read(file.path()).unwrap();

    let _ = fingerprint_file(&info_for(file.path())).unwrap();

    let after = std::fs::read(file.path()).unwrap();
    assert_eq!(
        before, after,
        "fingerprinting must never mutate file contents"
    );
}

#[test]
fn fingerprint_reflects_content_appended_after_discovery() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("growing.bin");
    std::fs::write(&path, b"0123456789").unwrap();
    let stale_info = info_for(&path);
    assert_eq!(stale_info.size, 10);

    // Append more data after FileInfo was captured.
    std::fs::write(&path, b"0123456789_appended_bytes").unwrap();
    let fresh_info = info_for(&path);

    let from_stale = fingerprint_file(&stale_info).unwrap();
    let from_fresh = fingerprint_file(&fresh_info).unwrap();
    assert_eq!(from_stale.size(), fresh_info.size);
    assert_eq!(from_stale, from_fresh);
}

#[test]
fn files_are_byte_identical_detects_equal_and_differing_files() {
    let dir = tempdir().unwrap();
    let a = write_file(dir.path(), "a.bin", &pattern(0x5A, 150 * 1024));
    let b = write_file(dir.path(), "b.bin", &pattern(0x5A, 150 * 1024));
    let mut diff_bytes = pattern(0x5A, 150 * 1024);
    diff_bytes[100_000] = 0x00;
    let c = write_file(dir.path(), "c.bin", &diff_bytes);
    let d = write_file(dir.path(), "d.bin", &pattern(0x5A, 100));

    assert!(files_are_byte_identical(&a.path, &b.path).unwrap());
    assert!(!files_are_byte_identical(&a.path, &c.path).unwrap());
    assert!(!files_are_byte_identical(&a.path, &d.path).unwrap());
}

#[test]
fn hash_and_fingerprint_support_blake3_sha256_and_xxh3_for_small_and_large_files() {
    let dir = tempdir().unwrap();
    let small_a = write_file(dir.path(), "small_a.bin", b"identical small payload");
    let small_b = write_file(dir.path(), "small_b.bin", b"identical small payload");
    let small_c = write_file(dir.path(), "small_c.bin", b"different small payload");

    let large_payload = pattern(0x42, 300 * 1024);
    let mut large_diff_mid = large_payload.clone();
    large_diff_mid[150 * 1024] ^= 0xFF;
    let large_a = write_file(dir.path(), "large_a.bin", &large_payload);
    let large_b = write_file(dir.path(), "large_b.bin", &large_payload);
    let large_c = write_file(dir.path(), "large_c.bin", &large_diff_mid);

    for algo in [
        HashAlgorithm::Blake3,
        HashAlgorithm::Sha256,
        HashAlgorithm::Xxh3,
    ] {
        let expected_len = match algo {
            HashAlgorithm::Blake3 | HashAlgorithm::Sha256 => 32,
            HashAlgorithm::Xxh3 => 16,
        };

        let ha = hash_file_with_algorithm(&small_a.path, algo).unwrap();
        let hb = hash_file_with_algorithm(&small_b.path, algo).unwrap();
        let hc = hash_file_with_algorithm(&small_c.path, algo).unwrap();
        assert_eq!(ha.as_bytes().len(), expected_len);
        assert_eq!(ha, hb);
        assert_ne!(ha, hc);

        // Small files take the full-hash fingerprint path and match full hash directly.
        let fp_small = fingerprint_file_with_algorithm(&small_a, algo).unwrap();
        assert!(fp_small.is_full_hash());
        assert_eq!(fp_small.partial_hash(), ha);

        // Large files take the sampled path (`is_full_hash == false`) and full hash distinguishes middle diffs.
        let fp_la = fingerprint_file_with_algorithm(&large_a, algo).unwrap();
        let fp_lb = fingerprint_file_with_algorithm(&large_b, algo).unwrap();
        let fp_lc = fingerprint_file_with_algorithm(&large_c, algo).unwrap();
        assert!(!fp_la.is_full_hash());
        assert_eq!(fp_la, fp_lb);
        assert_ne!(fp_la, fp_lc);

        assert_eq!(
            hash_file_with_algorithm(&large_a.path, algo).unwrap(),
            hash_file_with_algorithm(&large_b.path, algo).unwrap()
        );
        assert_ne!(
            hash_file_with_algorithm(&large_a.path, algo).unwrap(),
            hash_file_with_algorithm(&large_c.path, algo).unwrap()
        );
    }

    // Distinct algorithms produce distinct digests for the same content.
    let h_b3 = hash_file_with_algorithm(&small_a.path, HashAlgorithm::Blake3).unwrap();
    let h_sha = hash_file_with_algorithm(&small_a.path, HashAlgorithm::Sha256).unwrap();
    let h_xxh = hash_file_with_algorithm(&small_a.path, HashAlgorithm::Xxh3).unwrap();
    assert_ne!(h_b3, h_sha);
    assert_ne!(h_b3, h_xxh);
    assert_ne!(h_sha, h_xxh);
}

#[test]
#[ignore = "slow: allocates a multi-GB sparse file"]
fn multi_gigabyte_sparse_file_fingerprints_without_panicking() {
    let file = NamedTempFile::new().unwrap();
    file.as_file().set_len(4 * 1024 * 1024 * 1024).unwrap();
    assert!(fingerprint_file(&info_for(file.path())).is_ok());
}

#[test]
#[ignore = "timing-dependent; run manually / in a loop, not routine CI"]
fn shrinking_file_during_fingerprinting_never_panics() {
    for _ in 0..20 {
        let bytes = pattern(0x01, 2 * 1024 * 1024);
        let file = file_with(&bytes);
        let path = file.path().to_path_buf();

        let writer = std::thread::spawn({
            let path = path.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_micros(20));
                if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path) {
                    let _ = f.set_len(50);
                }
            }
        });

        let outcome = fingerprint_file(&info_for(&path));
        writer.join().unwrap();

        assert!(matches!(
            outcome,
            Ok(_) | Err(DedupError::Read { path: _, source: _ })
        ));
    }
}
