use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::HashAlgorithm;
use crate::error::{DedupError, DedupResult, ScanWarning};
use crate::fs::FileInfo;
use crate::hash::ContentHash;

const CACHE_MAGIC: &[u8; 8] = b"DDPCACHE";
const CACHE_VERSION: u32 = 1;
const HEADER_LEN: usize = 8 + 4 + 8; // magic + version + count
const RECORD_LEN: usize = 4 + 8 * 7 + 32; // algo, kind, len, reserved + 7 u64/i64 + 32-byte digest = 92
const CHECKSUM_LEN: usize = 32;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Distinguishes sampled partial fingerprints from full-file content hashes in the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CacheEntryKind {
    /// Sampled 3x64 KiB fingerprint for files at or above the 192 KiB threshold.
    Fingerprint = 0,
    /// Full-file content hash (also used for small files `< 192 KiB` during fingerprinting).
    FullHash = 1,
}

impl CacheEntryKind {
    const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Fingerprint),
            1 => Some(Self::FullHash),
            _ => None,
        }
    }
}

/// Metadata + algorithm key for an entry in [`HashCache`].
///
/// Keyed by `(algorithm, kind, dev, ino, size, mtime, ctime)` so any content
/// modification, truncation, inode replacement, or metadata change invalidates
/// the cached digest automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub algo: u8,
    pub kind: u8,
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
}

impl CacheKey {
    /// Builds a [`CacheKey`] from a discovered [`FileInfo`].
    ///
    /// Returns `None` if the `FileInfo` does not carry Unix `ctime` metadata
    /// (for example, a synthetic test fixture or legacy manifest entry).
    pub fn from_file(
        file: &FileInfo,
        algorithm: HashAlgorithm,
        kind: CacheEntryKind,
    ) -> Option<Self> {
        let (ctime_sec, ctime_nsec) = file.ctime?;
        let (mtime_sec, mtime_nsec) = system_time_to_unix_parts(file.modified);
        Some(Self {
            algo: algorithm.id(),
            kind: kind as u8,
            dev: file.identity.dev,
            ino: file.identity.ino,
            size: file.size,
            mtime_sec,
            mtime_nsec,
            ctime_sec,
            ctime_nsec,
        })
    }
}

/// Thread-safe, persistent on-disk hash cache with integrity verification and
/// atomic saves.
#[derive(Debug, Default)]
pub struct HashCache {
    entries: RwLock<HashMap<CacheKey, ContentHash>>,
    dirty: AtomicBool,
    hits: AtomicUsize,
    misses: AtomicUsize,
}

impl HashCache {
    /// Creates an empty in-memory cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads a [`HashCache`] from `path`, returning an empty cache if the file
    /// does not exist yet.
    ///
    /// Returns [`DedupError::CacheIo`] on I/O failures, version mismatches,
    /// truncation, or checksum validation failures.
    pub fn load(path: &Path) -> DedupResult<Self> {
        let bytes = match fs::read(path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => {
                return Err(DedupError::CacheIo {
                    path: path.to_path_buf(),
                    message: format!("could not read cache file: {err}"),
                });
            }
        };

        Self::decode(&bytes, path)
    }

    /// Loads a [`HashCache`] from `path`, falling back to an empty cache and
    /// returning a [`ScanWarning`] if the file is corrupt or unreadable.
    pub fn load_or_empty(path: &Path) -> (Self, Option<ScanWarning>) {
        match Self::load(path) {
            Ok(cache) => (cache, None),
            Err(err) => (Self::new(), Some(ScanWarning::from_error(&err))),
        }
    }

    /// Looks up a cached digest, recording hit/miss statistics atomically.
    pub fn get(&self, key: &CacheKey) -> Option<ContentHash> {
        let found = self
            .entries
            .read()
            .expect("cache lock poisoned")
            .get(key)
            .copied();
        if found.is_some() {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        found
    }

    /// Inserts or updates a digest in the cache and marks the cache dirty.
    pub fn insert(&self, key: CacheKey, digest: ContentHash) {
        let mut map = self.entries.write().expect("cache lock poisoned");
        if map.insert(key, digest) != Some(digest) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// Persists the cache atomically to `path` (via temp file + rename).
    ///
    /// If the cache has not been modified since load and `path` already exists,
    /// this is a no-op to avoid unnecessary disk writes.
    pub fn save(&self, path: &Path) -> DedupResult<()> {
        if !self.is_dirty() && path.exists() {
            return Ok(());
        }

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| DedupError::CacheIo {
                path: path.to_path_buf(),
                message: format!("could not create cache directory: {err}"),
            })?;
        }

        let encoded = self.encode();
        let pid = std::process::id();
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("hashes.cache");
        let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));

        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&encoded)?;
            file.flush()?;
            let _ = file.sync_data();
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(DedupError::CacheIo {
                path: path.to_path_buf(),
                message: format!("could not write temp cache file: {err}"),
            });
        }

        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(DedupError::CacheIo {
                path: path.to_path_buf(),
                message: format!("could not replace cache file atomically: {err}"),
            });
        }

        self.dirty.store(false, Ordering::Relaxed);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.entries.read().expect("cache lock poisoned").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> usize {
        self.misses.load(Ordering::Relaxed)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn encode(&self) -> Vec<u8> {
        let map = self.entries.read().expect("cache lock poisoned");
        let count = map.len() as u64;
        let total_len = HEADER_LEN + map.len() * RECORD_LEN + CHECKSUM_LEN;
        let mut buf = Vec::with_capacity(total_len);

        buf.extend_from_slice(CACHE_MAGIC);
        buf.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());

        for (key, digest) in map.iter() {
            let (raw_digest, digest_len) = digest.raw_padded();
            buf.push(key.algo);
            buf.push(key.kind);
            buf.push(digest_len);
            buf.push(0); // reserved
            buf.extend_from_slice(&key.dev.to_le_bytes());
            buf.extend_from_slice(&key.ino.to_le_bytes());
            buf.extend_from_slice(&key.size.to_le_bytes());
            buf.extend_from_slice(&key.mtime_sec.to_le_bytes());
            buf.extend_from_slice(&key.mtime_nsec.to_le_bytes());
            buf.extend_from_slice(&key.ctime_sec.to_le_bytes());
            buf.extend_from_slice(&key.ctime_nsec.to_le_bytes());
            buf.extend_from_slice(&raw_digest);
        }

        let checksum = blake3::hash(&buf);
        buf.extend_from_slice(checksum.as_bytes());
        buf
    }

    fn decode(bytes: &[u8], path: &Path) -> DedupResult<Self> {
        let corrupt = |msg: &str| DedupError::CacheIo {
            path: path.to_path_buf(),
            message: msg.to_string(),
        };

        if bytes.len() < HEADER_LEN + CHECKSUM_LEN {
            return Err(corrupt("cache file is truncated"));
        }
        if &bytes[..8] != CACHE_MAGIC {
            return Err(corrupt("cache file has invalid magic header"));
        }

        let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if version != CACHE_VERSION {
            return Err(DedupError::CacheIo {
                path: path.to_path_buf(),
                message: format!("unsupported cache version {version} (expected {CACHE_VERSION})"),
            });
        }

        let count_u64 = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
        let count =
            usize::try_from(count_u64).map_err(|_| corrupt("cache entry count overflow"))?;
        let expected_len = count
            .checked_mul(RECORD_LEN)
            .and_then(|n| n.checked_add(HEADER_LEN + CHECKSUM_LEN))
            .ok_or_else(|| corrupt("cache length overflow"))?;
        if bytes.len() != expected_len {
            return Err(corrupt("cache file size does not match header entry count"));
        }

        let payload_end = bytes.len() - CHECKSUM_LEN;
        let expected_checksum = blake3::hash(&bytes[..payload_end]);
        if expected_checksum.as_bytes() != &bytes[payload_end..] {
            return Err(corrupt("cache file checksum mismatch"));
        }

        let mut entries = HashMap::with_capacity(count);
        let mut offset = HEADER_LEN;
        for _ in 0..count {
            let rec = &bytes[offset..offset + RECORD_LEN];
            offset += RECORD_LEN;

            let algo = rec[0];
            let kind = rec[1];
            let digest_len = rec[2];
            if HashAlgorithm::from_id(algo).is_none() || CacheEntryKind::from_u8(kind).is_none() {
                return Err(corrupt("cache entry has invalid algorithm or kind tag"));
            }

            let dev = u64::from_le_bytes(rec[4..12].try_into().unwrap());
            let ino = u64::from_le_bytes(rec[12..20].try_into().unwrap());
            let size = u64::from_le_bytes(rec[20..28].try_into().unwrap());
            let mtime_sec = i64::from_le_bytes(rec[28..36].try_into().unwrap());
            let mtime_nsec = i64::from_le_bytes(rec[36..44].try_into().unwrap());
            let ctime_sec = i64::from_le_bytes(rec[44..52].try_into().unwrap());
            let ctime_nsec = i64::from_le_bytes(rec[52..60].try_into().unwrap());
            let raw_digest: [u8; 32] = rec[60..92].try_into().unwrap();

            let digest = ContentHash::from_raw_padded(raw_digest, digest_len)
                .ok_or_else(|| corrupt("cache entry has invalid digest length or padding"))?;

            let key = CacheKey {
                algo,
                kind,
                dev,
                ino,
                size,
                mtime_sec,
                mtime_nsec,
                ctime_sec,
                ctime_nsec,
            };
            entries.insert(key, digest);
        }

        Ok(Self {
            entries: RwLock::new(entries),
            dirty: AtomicBool::new(false),
            hits: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
        })
    }
}

/// Resolves the default persistent hash cache file path (`$XDG_CACHE_HOME/deduper/hashes.cache`
/// or `~/.cache/deduper/hashes.cache`).
pub fn default_cache_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("deduper").join("hashes.cache"));
    }
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".cache")
            .join("deduper")
            .join("hashes.cache"),
    )
}

fn system_time_to_unix_parts(ts: SystemTime) -> (i64, i64) {
    match ts.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
        Err(err) => {
            let d = err.duration();
            if d.subsec_nanos() == 0 {
                (-(d.as_secs() as i64), 0)
            } else {
                (
                    -(d.as_secs() as i64) - 1,
                    1_000_000_000 - d.subsec_nanos() as i64,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tempfile::tempdir;

    use super::*;
    use crate::fs::FileIdentity;

    fn sample_key(algo: HashAlgorithm, kind: CacheEntryKind, ino: u64) -> CacheKey {
        CacheKey {
            algo: algo.id(),
            kind: kind as u8,
            dev: 42,
            ino,
            size: 12345,
            mtime_sec: 1_700_000_000,
            mtime_nsec: 123_456_789,
            ctime_sec: 1_700_000_001,
            ctime_nsec: 987_654_321,
        }
    }

    #[test]
    fn round_trips_entries_across_algorithms_and_kinds_and_tracks_hits_misses() {
        let dir = tempdir().unwrap();
        let cache_file = dir.path().join("nested").join("hashes.cache");

        // Loading a nonexistent cache succeeds with an empty cache.
        let cache = HashCache::load(&cache_file).unwrap();
        assert!(cache.is_empty());

        let k_b3 = sample_key(HashAlgorithm::Blake3, CacheEntryKind::FullHash, 1);
        let k_sha = sample_key(HashAlgorithm::Sha256, CacheEntryKind::Fingerprint, 2);
        let k_xxh = sample_key(HashAlgorithm::Xxh3, CacheEntryKind::FullHash, 3);

        let d_b3 = ContentHash::from(blake3::hash(b"alpha"));
        let d_sha = ContentHash::from_bytes(&[0x55; 32]).unwrap();
        let d_xxh = ContentHash::from_bytes(&[0xAA; 16]).unwrap();

        cache.insert(k_b3, d_b3);
        cache.insert(k_sha, d_sha);
        cache.insert(k_xxh, d_xxh);
        assert!(cache.is_dirty());

        cache.save(&cache_file).unwrap();
        assert!(!cache.is_dirty());
        assert!(cache_file.exists());

        // No leftover temp files in parent dir.
        let entries: Vec<_> = fs::read_dir(cache_file.parent().unwrap())
            .unwrap()
            .collect();
        assert_eq!(entries.len(), 1);

        let reloaded = HashCache::load(&cache_file).unwrap();
        assert_eq!(reloaded.len(), 3);
        assert_eq!(reloaded.get(&k_b3), Some(d_b3));
        assert_eq!(reloaded.get(&k_sha), Some(d_sha));
        assert_eq!(reloaded.get(&k_xxh), Some(d_xxh));

        // Changing any key field results in a cache miss.
        let mut wrong_ctime = k_b3;
        wrong_ctime.ctime_nsec += 1;
        assert_eq!(reloaded.get(&wrong_ctime), None);

        let mut wrong_algo = k_b3;
        wrong_algo.algo = HashAlgorithm::Sha256.id();
        assert_eq!(reloaded.get(&wrong_algo), None);

        assert_eq!(reloaded.hits(), 3);
        assert_eq!(reloaded.misses(), 2);
    }

    #[test]
    fn detects_corrupt_magic_version_truncation_and_checksum_tampering() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("hashes.cache");

        // Truncated file
        fs::write(&path, b"DDP").unwrap();
        assert!(HashCache::load(&path).is_err());

        // Valid save then mutate magic, version, and payload byte
        let cache = HashCache::new();
        cache.insert(
            sample_key(HashAlgorithm::Blake3, CacheEntryKind::FullHash, 9),
            ContentHash::from(blake3::hash(b"payload")),
        );
        cache.save(&path).unwrap();
        let valid_bytes = fs::read(&path).unwrap();

        // Bad magic
        let mut bad_magic = valid_bytes.clone();
        bad_magic[0] = b'X';
        fs::write(&path, &bad_magic).unwrap();
        assert!(HashCache::load(&path).is_err());

        // Bad version
        let mut bad_version = valid_bytes.clone();
        bad_version[8..12].copy_from_slice(&99u32.to_le_bytes());
        fs::write(&path, &bad_version).unwrap();
        assert!(HashCache::load(&path).is_err());

        // Tampered digest byte (checksum mismatch)
        let mut tampered = valid_bytes.clone();
        tampered[HEADER_LEN + 60] ^= 0xFF;
        fs::write(&path, &tampered).unwrap();
        assert!(HashCache::load(&path).is_err());

        // load_or_empty degrades gracefully with a warning instead of failing
        let (fallback, warning) = HashCache::load_or_empty(&path);
        assert!(fallback.is_empty());
        assert!(warning.is_some());
    }

    #[test]
    fn cache_key_handles_pre_epoch_mtime_and_missing_ctime() {
        let file_without_ctime = FileInfo {
            path: PathBuf::from("/tmp/a"),
            size: 10,
            modified: UNIX_EPOCH - Duration::new(5, 250_000_000),
            created: None,
            ctime: None,
            identity: FileIdentity { dev: 1, ino: 2 },
            root_index: 0,
            is_reference: false,
        };
        assert!(
            CacheKey::from_file(
                &file_without_ctime,
                HashAlgorithm::Blake3,
                CacheEntryKind::FullHash
            )
            .is_none()
        );

        let mut file_with_ctime = file_without_ctime;
        file_with_ctime.ctime = Some((100, 200));
        let key = CacheKey::from_file(
            &file_with_ctime,
            HashAlgorithm::Xxh3,
            CacheEntryKind::Fingerprint,
        )
        .unwrap();
        assert_eq!(key.mtime_sec, -6);
        assert_eq!(key.mtime_nsec, 750_000_000);
        assert_eq!(key.ctime_sec, 100);
        assert_eq!(key.ctime_nsec, 200);
    }
}
