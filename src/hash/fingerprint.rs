use std::fs;
use std::io::{Read, Seek, SeekFrom};

use crate::config::HashAlgorithm;
use crate::error::{DedupError, DedupResult};
use crate::fs::FileInfo;
use crate::hash::{ContentHash, ContentHasher};

// chunk of 64 KiB
const CHUNK_SIZE: u64 = 64 * 1024;
// sample size of 192 KiB total
pub(crate) const SAMPLE_SIZE: u64 = 3 * CHUNK_SIZE;

/// Scratch buffer size (64 KiB) required by [`fingerprint_file_with_buf`].
pub(crate) const FINGERPRINT_BUF_SIZE: usize = CHUNK_SIZE as usize;

/// A cheap, content-based fingerprint used to group candidate duplicates.
///
/// The fingerprint consists of the file size and a hash of 64 KiB samples
/// from the start, middle, and end of sufficiently large files. For files
/// smaller than 192 KiB, the entire file is hashed and
/// [`Fingerprint::is_full_hash`] returns `true`.
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
pub struct Fingerprint {
    size: u64,
    partial_hash: ContentHash,
    is_full: bool,
}

impl Fingerprint {
    pub(crate) fn from_cached(size: u64, partial_hash: ContentHash, is_full: bool) -> Self {
        Self {
            size,
            partial_hash,
            is_full,
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn partial_hash(&self) -> ContentHash {
        self.partial_hash
    }

    /// Returns `true` when the entire file was hashed during fingerprinting
    /// (below the 192 KiB sampling threshold), eliminating the need for a
    /// second full-hash pass.
    pub fn is_full_hash(&self) -> bool {
        self.is_full
    }
}

pub fn fingerprint_file(file_info: &FileInfo) -> DedupResult<Fingerprint> {
    fingerprint_file_with_algorithm(file_info, HashAlgorithm::Blake3)
}

pub fn fingerprint_file_with_algorithm(
    file_info: &FileInfo,
    algorithm: HashAlgorithm,
) -> DedupResult<Fingerprint> {
    let mut buffer = vec![0u8; FINGERPRINT_BUF_SIZE];
    fingerprint_file_with_buf(file_info, algorithm, &mut buffer)
}

/// Computes a [`Fingerprint`] using a caller-supplied scratch buffer of at
/// least [`FINGERPRINT_BUF_SIZE`] bytes to avoid per-file heap allocations.
pub(crate) fn fingerprint_file_with_buf(
    file_info: &FileInfo,
    algorithm: HashAlgorithm,
    buffer: &mut [u8],
) -> DedupResult<Fingerprint> {
    debug_assert!(buffer.len() >= FINGERPRINT_BUF_SIZE);

    let mut file = fs::File::open(&file_info.path).map_err(|source| DedupError::Open {
        path: file_info.path.clone(),
        source,
    })?;
    let error = |source| DedupError::Read {
        path: file_info.path.clone(),
        source,
    };
    let actual_size = file
        .metadata()
        .map_err(|source| DedupError::Metadata {
            path: file_info.path.clone(),
            source,
        })?
        .len();
    let mut hasher = ContentHasher::new(algorithm);
    let chunk_buf = &mut buffer[..FINGERPRINT_BUF_SIZE];

    let (recorded_size, is_full) = if actual_size >= SAMPLE_SIZE {
        hasher.update(b"START");
        file.read_exact(chunk_buf).map_err(error)?;
        hasher.update(chunk_buf);

        hasher.update(b"MIDDLE");
        let middle_chunk = (actual_size - CHUNK_SIZE) / 2;
        file.seek(SeekFrom::Start(middle_chunk)).map_err(error)?;
        file.read_exact(chunk_buf).map_err(error)?;
        hasher.update(chunk_buf);

        hasher.update(b"END");
        let end_chunk = actual_size - CHUNK_SIZE;
        file.seek(SeekFrom::Start(end_chunk)).map_err(error)?;
        file.read_exact(chunk_buf).map_err(error)?;
        hasher.update(chunk_buf);
        (actual_size, false)
    } else {
        let mut total_read = 0u64;
        loop {
            let n = file.read(chunk_buf).map_err(error)?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk_buf[..n]);
            total_read += n as u64;
        }
        (total_read, true)
    };

    Ok(Fingerprint {
        size: recorded_size,
        partial_hash: hasher.finalize(),
        is_full,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::Path;
    use tempfile::NamedTempFile;

    fn file_with(bytes: &[u8]) -> NamedTempFile {
        let mut f = NamedTempFile::new().expect("create temp file");
        f.write_all(bytes).expect("write temp file");
        f.flush().expect("flush temp file");
        f
    }

    fn pattern(byte: u8, len: usize) -> Vec<u8> {
        vec![byte; len]
    }

    fn info_for(path: &Path) -> FileInfo {
        FileInfo::try_from(path.to_path_buf()).unwrap()
    }

    // ====================================================================
    // White-box tests: internal 64 KiB / 192 KiB sampling layout & math
    // ====================================================================

    #[test]
    fn just_below_threshold_takes_whole_file_branch() {
        let bytes = pattern(0xAB, SAMPLE_SIZE as usize - 1);
        let file = file_with(&bytes);
        assert!(fingerprint_file(&info_for(file.path())).is_ok());
    }

    #[test]
    fn exactly_at_threshold_does_not_panic() {
        let bytes = pattern(0xCD, SAMPLE_SIZE as usize);
        let file = file_with(&bytes);
        assert!(fingerprint_file(&info_for(file.path())).is_ok());
    }

    #[test]
    fn one_byte_above_threshold_does_not_panic() {
        let bytes = pattern(0xEF, SAMPLE_SIZE as usize + 1);
        let file = file_with(&bytes);
        assert!(fingerprint_file(&info_for(file.path())).is_ok());
    }

    #[test]
    fn threshold_neighbors_produce_different_fingerprints() {
        let below = pattern(0x11, SAMPLE_SIZE as usize - 1);
        let at = pattern(0x11, SAMPLE_SIZE as usize);
        let f_below = file_with(&below);
        let f_at = file_with(&at);

        let r_below = fingerprint_file(&info_for(f_below.path())).unwrap();
        let r_at = fingerprint_file(&info_for(f_at.path())).unwrap();

        assert_ne!(r_below.size, r_at.size);
        assert_ne!(r_below.partial_hash, r_at.partial_hash);
    }

    #[test]
    fn middle_offset_formula_centers_the_chunk() {
        let size = 10_000_000u64;
        let middle_chunk = (size - CHUNK_SIZE) / 2;
        let chunk_center = middle_chunk + CHUNK_SIZE / 2;
        let file_center = size / 2;
        assert!(chunk_center.abs_diff(file_center) <= 1);
    }

    #[test]
    fn large_files_differing_in_start_chunk_hash_differently() {
        let size = 400 * 1024;
        let mut a = pattern(0x01, size);
        let b = a.clone();
        a[0] = 0xFF;
        let fa = file_with(&a);
        let fb = file_with(&b);
        assert_ne!(
            fingerprint_file(&info_for(fa.path())).unwrap().partial_hash,
            fingerprint_file(&info_for(fb.path())).unwrap().partial_hash
        );
    }

    #[test]
    fn large_files_differing_in_middle_chunk_hash_differently() {
        let size = 400 * 1024;
        let mut a = pattern(0x01, size);
        let b = a.clone();
        let mid = ((size as u64 - CHUNK_SIZE) / 2) as usize;
        a[mid] = 0xFF;
        let fa = file_with(&a);
        let fb = file_with(&b);
        assert_ne!(
            fingerprint_file(&info_for(fa.path())).unwrap().partial_hash,
            fingerprint_file(&info_for(fb.path())).unwrap().partial_hash
        );
    }

    #[test]
    fn large_files_differing_in_end_chunk_hash_differently() {
        let size = 400 * 1024;
        let mut a = pattern(0x01, size);
        let b = a.clone();
        a[size - 1] = 0xFF;
        let fa = file_with(&a);
        let fb = file_with(&b);
        assert_ne!(
            fingerprint_file(&info_for(fa.path())).unwrap().partial_hash,
            fingerprint_file(&info_for(fb.path())).unwrap().partial_hash
        );
    }

    #[test]
    fn large_files_differing_only_outside_sampled_regions_collide() {
        let size = 400 * 1024;
        let mut a = pattern(0x01, size);
        let mut b = pattern(0x01, size);

        let gap_offset = CHUNK_SIZE as usize + 10;
        a[gap_offset] = 0xAA;
        b[gap_offset] = 0xBB;

        let fa = file_with(&a);
        let fb = file_with(&b);
        let ra = fingerprint_file(&info_for(fa.path())).unwrap();
        let rb = fingerprint_file(&info_for(fb.path())).unwrap();

        assert_eq!(ra.size, rb.size);
        assert_eq!(
            ra.partial_hash, rb.partial_hash,
            "expected the sampling gap to produce a collision here"
        );
    }

    #[test]
    fn swapping_start_and_end_content_still_hashes_differently() {
        let size = 400 * 1024;
        let chunk = CHUNK_SIZE as usize;

        let mut a = pattern(0x00, size);
        a[0..chunk].fill(0x01);
        a[size - chunk..size].fill(0x02);

        let mut b = pattern(0x00, size);
        b[0..chunk].fill(0x02);
        b[size - chunk..size].fill(0x01);

        let fa = file_with(&a);
        let fb = file_with(&b);
        assert_ne!(
            fingerprint_file(&info_for(fa.path())).unwrap().partial_hash,
            fingerprint_file(&info_for(fb.path())).unwrap().partial_hash
        );
    }
}
