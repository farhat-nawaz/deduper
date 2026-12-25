pub mod fingerprint;

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;

use blake3::Hash;
use sha2::{Digest, Sha256};
use xxhash_rust::xxh3::Xxh3;

use crate::config::HashAlgorithm;
use crate::error::{DedupError, DedupResult};

/// Scratch buffer size (128 KiB) used for streaming full-file hashing.
pub(crate) const HASH_BUF_SIZE: usize = 128 * 1024;

/// Fixed-capacity content digest produced by any supported [`HashAlgorithm`].
///
/// - [`HashAlgorithm::Blake3`] and [`HashAlgorithm::Sha256`] produce 32-byte digests.
/// - [`HashAlgorithm::Xxh3`] produces a 16-byte (128-bit) digest.
#[derive(Clone, Copy, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub struct ContentHash {
    bytes: [u8; 32],
    len: u8,
}

impl ContentHash {
    /// Constructs a [`ContentHash`] from a slice of 1..=32 bytes.
    pub fn from_bytes(slice: &[u8]) -> Option<Self> {
        if slice.is_empty() || slice.len() > 32 {
            return None;
        }
        let mut bytes = [0u8; 32];
        bytes[..slice.len()].copy_from_slice(slice);
        Some(Self {
            bytes,
            len: slice.len() as u8,
        })
    }

    /// Reconstructs a [`ContentHash`] from zero-padded storage bytes and explicit length.
    pub(crate) fn from_raw_padded(bytes: [u8; 32], len: u8) -> Option<Self> {
        if len == 0 || len > 32 {
            return None;
        }
        if bytes[len as usize..].iter().any(|&b| b != 0) {
            return None;
        }
        Some(Self { bytes, len })
    }

    /// Returns the raw zero-padded storage array and active digest length in bytes.
    pub(crate) fn raw_padded(&self) -> ([u8; 32], u8) {
        (self.bytes, self.len)
    }

    /// Returns the active digest bytes (`16` bytes for XXH3-128, `32` bytes for BLAKE3/SHA-256).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    /// Encodes the digest as lowercase hexadecimal.
    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(self.len as usize * 2);
        for &byte in self.as_bytes() {
            use fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }
}

impl From<Hash> for ContentHash {
    fn from(hash: Hash) -> Self {
        Self {
            bytes: *hash.as_bytes(),
            len: 32,
        }
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for &byte in self.as_bytes() {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({self})")
    }
}

/// Zero-allocation streaming hasher dispatching across all supported algorithms.
#[allow(clippy::large_enum_variant)]
pub(crate) enum ContentHasher {
    Blake3(blake3::Hasher),
    Sha256(Sha256),
    Xxh3(Xxh3),
}

impl ContentHasher {
    pub(crate) fn new(algorithm: HashAlgorithm) -> Self {
        match algorithm {
            HashAlgorithm::Blake3 => Self::Blake3(blake3::Hasher::new()),
            HashAlgorithm::Sha256 => Self::Sha256(Sha256::new()),
            HashAlgorithm::Xxh3 => Self::Xxh3(Xxh3::new()),
        }
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        match self {
            Self::Blake3(h) => {
                h.update(data);
            }
            Self::Sha256(h) => {
                h.update(data);
            }
            Self::Xxh3(h) => {
                h.update(data);
            }
        }
    }

    pub(crate) fn finalize(self) -> ContentHash {
        match self {
            Self::Blake3(h) => ContentHash::from(h.finalize()),
            Self::Sha256(h) => {
                let digest = h.finalize();
                let mut bytes = [0u8; 32];
                bytes.copy_from_slice(&digest);
                ContentHash { bytes, len: 32 }
            }
            Self::Xxh3(h) => {
                let mut bytes = [0u8; 32];
                bytes[..16].copy_from_slice(&h.digest128().to_le_bytes());
                ContentHash { bytes, len: 16 }
            }
        }
    }
}

/// Computes the full BLAKE3 content hash of a file.
pub fn hash_file(path: &Path) -> DedupResult<Hash> {
    let mut buffer = vec![0u8; HASH_BUF_SIZE];
    let mut hasher = blake3::Hasher::new();
    let mut file = fs::File::open(path).map_err(|source| DedupError::Open {
        path: path.to_path_buf(),
        source,
    })?;

    loop {
        let bytes_read = file.read(&mut buffer).map_err(|source| DedupError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }

    Ok(hasher.finalize())
}

/// Computes the full content hash of a file using the selected [`HashAlgorithm`].
pub fn hash_file_with_algorithm(path: &Path, algorithm: HashAlgorithm) -> DedupResult<ContentHash> {
    let mut buffer = vec![0u8; HASH_BUF_SIZE];
    let (digest, _) = hash_file_with_buf_and_algorithm(path, algorithm, &mut buffer)?;
    Ok(digest)
}

/// Computes the full content hash of a file using a caller-supplied scratch
/// buffer, returning `(digest, total_bytes_read)` so callers can avoid caching
/// hashes for files whose size changed while streaming.
pub(crate) fn hash_file_with_buf_and_algorithm(
    path: &Path,
    algorithm: HashAlgorithm,
    buffer: &mut [u8],
) -> DedupResult<(ContentHash, u64)> {
    debug_assert!(!buffer.is_empty());

    let mut hasher = ContentHasher::new(algorithm);
    let mut file = fs::File::open(path).map_err(|source| DedupError::Open {
        path: path.to_path_buf(),
        source,
    })?;

    let mut total_read = 0u64;
    loop {
        let bytes_read = file.read(buffer).map_err(|source| DedupError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
        total_read += bytes_read as u64;
    }

    Ok((hasher.finalize(), total_read))
}

/// Performs a full byte-for-byte comparison of two files.
pub fn files_are_byte_identical(a: &Path, b: &Path) -> DedupResult<bool> {
    const COMPARE_BUF_SIZE: usize = 64 * 1024;

    let mut file_a = fs::File::open(a).map_err(|source| DedupError::Open {
        path: a.to_path_buf(),
        source,
    })?;
    let mut file_b = fs::File::open(b).map_err(|source| DedupError::Open {
        path: b.to_path_buf(),
        source,
    })?;

    let mut buf_a = vec![0u8; COMPARE_BUF_SIZE];
    let mut buf_b = vec![0u8; COMPARE_BUF_SIZE];

    loop {
        let n_a = read_full_or_eof(&mut file_a, &mut buf_a).map_err(|source| DedupError::Read {
            path: a.to_path_buf(),
            source,
        })?;
        let n_b = read_full_or_eof(&mut file_b, &mut buf_b).map_err(|source| DedupError::Read {
            path: b.to_path_buf(),
            source,
        })?;

        if n_a != n_b || buf_a[..n_a] != buf_b[..n_b] {
            return Ok(false);
        }
        if n_a == 0 {
            return Ok(true);
        }
    }
}

fn read_full_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_hasher_matches_reference_vectors_for_all_algorithms() {
        // Empty input SHA-256: e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        let mut sha = ContentHasher::new(HashAlgorithm::Sha256);
        sha.update(b"");
        let sha_empty = sha.finalize();
        assert_eq!(sha_empty.as_bytes().len(), 32);
        assert_eq!(
            sha_empty.to_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        // "abc" SHA-256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        let mut sha_abc = ContentHasher::new(HashAlgorithm::Sha256);
        sha_abc.update(b"ab");
        sha_abc.update(b"c");
        assert_eq!(
            sha_abc.finalize().to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // BLAKE3 matches blake3::hash directly
        let mut b3 = ContentHasher::new(HashAlgorithm::Blake3);
        b3.update(b"hello world");
        let b3_digest = b3.finalize();
        assert_eq!(b3_digest.as_bytes().len(), 32);
        assert_eq!(b3_digest, ContentHash::from(blake3::hash(b"hello world")));

        // XXH3-128 produces 16-byte digest and matches streaming vs one-shot
        let mut xxh = ContentHasher::new(HashAlgorithm::Xxh3);
        xxh.update(b"hello ");
        xxh.update(b"world");
        let xxh_digest = xxh.finalize();
        assert_eq!(xxh_digest.as_bytes().len(), 16);
        assert_eq!(
            xxh_digest.as_bytes(),
            &xxhash_rust::xxh3::xxh3_128(b"hello world").to_le_bytes()
        );
    }

    #[test]
    fn content_hash_from_bytes_and_raw_padded_reject_invalid_inputs() {
        assert!(ContentHash::from_bytes(&[]).is_none());
        assert!(ContentHash::from_bytes(&[0u8; 33]).is_none());

        let valid = ContentHash::from_bytes(&[0xAB; 16]).unwrap();
        let (padded, len) = valid.raw_padded();
        assert_eq!(len, 16);
        assert_eq!(ContentHash::from_raw_padded(padded, len), Some(valid));

        // Non-zero trailing byte past `len` is rejected as corrupt.
        let mut bad_padded = padded;
        bad_padded[20] = 1;
        assert!(ContentHash::from_raw_padded(bad_padded, 16).is_none());
        assert!(ContentHash::from_raw_padded([0u8; 32], 0).is_none());
        assert!(ContentHash::from_raw_padded([0u8; 32], 33).is_none());
    }
}
