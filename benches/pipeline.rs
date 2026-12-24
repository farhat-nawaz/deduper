use std::hint::black_box;
use std::path::Path;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use deduper::fs::FileInfo;
use deduper::hash::fingerprint::fingerprint_file;
use deduper::hash::hash_file;
use deduper::{Deduper, ScanConfig};
use tempfile::tempdir;

fn deterministic_bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add((i.wrapping_mul(31) ^ (i >> 7)) as u8))
        .collect()
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> FileInfo {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write benchmark fixture");
    FileInfo::try_from(path).expect("stat benchmark fixture")
}

fn bench_fingerprint(c: &mut Criterion) {
    let dir = tempdir().expect("create tempdir");
    let small = write_file(
        dir.path(),
        "small_64k.bin",
        &deterministic_bytes(1, 64 * 1024),
    );
    let large = write_file(
        dir.path(),
        "large_4m.bin",
        &deterministic_bytes(2, 4 * 1024 * 1024),
    );

    let mut group = c.benchmark_group("fingerprint_file");

    group.throughput(Throughput::Bytes(small.size));
    group.bench_function("small_64KiB_full", |b| {
        b.iter(|| fingerprint_file(black_box(&small)).expect("fingerprint small"))
    });

    // For files >= 192 KiB, fingerprinting reads exactly 192 KiB (3 x 64 KiB samples).
    group.throughput(Throughput::Bytes(192 * 1024));
    group.bench_function("large_4MiB_sampled", |b| {
        b.iter(|| fingerprint_file(black_box(&large)).expect("fingerprint large"))
    });

    group.finish();
}

fn bench_hash_file(c: &mut Criterion) {
    let dir = tempdir().expect("create tempdir");
    let one_mib = write_file(dir.path(), "1m.bin", &deterministic_bytes(3, 1024 * 1024));
    let eight_mib = write_file(
        dir.path(),
        "8m.bin",
        &deterministic_bytes(4, 8 * 1024 * 1024),
    );

    let mut group = c.benchmark_group("hash_file");

    for (label, file) in [("1MiB", &one_mib), ("8MiB", &eight_mib)] {
        group.throughput(Throughput::Bytes(file.size));
        group.bench_with_input(BenchmarkId::from_parameter(label), file, |b, f| {
            b.iter(|| hash_file(black_box(&f.path)).expect("hash file"))
        });
    }

    group.finish();
}

fn bench_scan_scenarios(c: &mut Criterion) {
    let mut group = c.benchmark_group("scan");

    // 1. Mostly unique files: exercises Stage 0 zero-I/O size bucketing.
    {
        let dir = tempdir().expect("create tempdir");
        for i in 0..300 {
            let content = deterministic_bytes(i as u8, 512 + i * 17);
            write_file(dir.path(), &format!("unique_{i:03}.bin"), &content);
        }
        let config = ScanConfig::new(dir.path()).with_threads(4);
        group.bench_function("300_unique_files", |b| {
            b.iter(|| Deduper::new(config.clone()).scan().expect("scan unique"))
        });
    }

    // 2. Small duplicate pairs (< 192 KiB): exercises the skip-rehash fast path.
    {
        let dir = tempdir().expect("create tempdir");
        let mut total_bytes = 0u64;
        for i in 0..50 {
            let content = deterministic_bytes(i as u8, 16 * 1024);
            let a = write_file(dir.path(), &format!("small_{i:02}_a.bin"), &content);
            let b = write_file(dir.path(), &format!("small_{i:02}_b.bin"), &content);
            total_bytes += a.size + b.size;
        }
        let config = ScanConfig::new(dir.path()).with_threads(4);
        group.throughput(Throughput::Bytes(total_bytes));
        group.bench_function("100_small_duplicates_16KiB", |b| {
            b.iter(|| {
                Deduper::new(config.clone())
                    .scan()
                    .expect("scan small dups")
            })
        });
    }

    // 3. Large duplicate files (>= 192 KiB): compare 1 thread vs 4 threads.
    {
        let dir = tempdir().expect("create tempdir");
        let mut total_bytes = 0u64;
        for i in 0..4 {
            let content = deterministic_bytes(i as u8, 2 * 1024 * 1024);
            let a = write_file(dir.path(), &format!("large_{i}_a.bin"), &content);
            let b = write_file(dir.path(), &format!("large_{i}_b.bin"), &content);
            total_bytes += a.size + b.size;
        }

        group.throughput(Throughput::Bytes(total_bytes));
        for threads in [1, 4] {
            let config = ScanConfig::new(dir.path()).with_threads(threads);
            group.bench_with_input(
                BenchmarkId::new("8_large_duplicates_2MiB", format!("threads_{threads}")),
                &config,
                |b, cfg| b.iter(|| Deduper::new(cfg.clone()).scan().expect("scan large dups")),
            );
        }
    }

    group.finish();
}

criterion_group!(
    benches,
    bench_fingerprint,
    bench_hash_file,
    bench_scan_scenarios
);
criterion_main!(benches);
