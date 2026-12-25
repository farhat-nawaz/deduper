# deduper

A fast, content-based file deduplication CLI and Rust library. Point it at a
directory, and it finds files that are byte-for-byte identical — not just
same name or same size — and either previews what would be removed (default
dry-run) or deletes the redundant copies to reclaim disk space.

> **Safety:** Runs in dry-run mode by default. Passing `--delete` prompts
> for interactive confirmation before removing files (use `-y`/`--yes` to
> skip confirmation in scripts).

## Features

- **Content-based, not name-based** — duplicates are found by hashing file
  contents with BLAKE3, so renamed or relocated copies are still caught.
- **Multi-stage detection** — unique-sized files are eliminated in memory
  with zero disk reads, same-size candidates are fingerprinted in parallel
  (reusing the full hash for files `< 192 KiB`), and only large colliding
  candidates pay for a full byte-for-byte hash.
- **Configurable keep policy** — keep the newest or oldest file in each
  duplicate group.
- **Filtering** — exclude by extension, exclude by directory name, restrict
  by min/max file size, opt in to hidden files.
- **Safe by default** — dry-run unless `--delete` is passed, and each target
  file's device/inode identity, size, and modification time are re-verified
  immediately before removal so a file that changed mid-run is never deleted
  based on stale information.
- **Usable as a CLI or a Rust library** — the core engine has zero CLI
  dependencies when compiled with `default-features = false`.

## How it works

```
walk directory tree
      │  (skip non-regular files / hidden / excluded dirs / excluded extensions / empty / out-of-range sizes)
      ▼
collapse hard links by (dev, ino) & group by exact file size
      │  unique-sized files are dropped immediately with zero file reads
      ▼
fingerprint remaining same-size files in parallel
      │  size + BLAKE3 hash of the first/middle/last 64 KiB
      │  (whole file if smaller than 192 KiB — already a confirmed full hash!)
      ▼
group files that share a fingerprint  ── candidates (< 192 KiB skip next stage)
      ▼
fully hash remaining >= 192 KiB candidate groups in parallel (BLAKE3, entire contents)
      ▼
group files that share a full hash  ── confirmed duplicates
      ▼
pick a "keeper" per group (newest or oldest)
      ▼
report the plan  →  (with --delete) verify keeper & targets via lstat, then remove
```

The fingerprint is intentionally cheap: for large files it only reads
192 KiB total instead of the whole file, quickly ruling out non-duplicates.
Because sampled regions can theoretically collide on two files that differ in
the unsampled gaps, the second full-hash stage always confirms exact content
equality before anything is reported or deleted.

## Requirements

- **Rust 1.85+** (uses Rust edition 2024)
- **Unix-like OS** (Linux, macOS, BSD). File identity is currently tracked via
  device + inode numbers; Windows support is on the roadmap.

## Installation

```bash
git clone https://github.com/farhat-nawaz/deduper.git
cd deduper
cargo build --release
```

The compiled binary will be at `target/release/deduper`. You can also install
it onto your `$PATH`:

```bash
cargo install --path .
```

## CLI Usage

```
deduper <PATH>... [OPTIONS]
```

| Flag | Description | Default |
|---|---|---|
| `<PATH>...` | One or more directories/files to scan (required unless `--apply-plan` is set) | — |
| `--reference <DIR>` / `--keep-in <DIR>` | Protected reference directories (never modified, always preferred as keepers; repeatable) | none |
| `--delete` | Permanently remove duplicate files (prompts for confirmation) | off (dry run) |
| `--trash` | Move duplicate files to OS Trash / Recycle Bin | off |
| `--move-to <DIR>` | Quarantine duplicate files into `<DIR>` (preserving relative paths) | off |
| `--hardlink` | Replace duplicates with hard links to the keeper (same filesystem) | off |
| `--symlink` | Replace duplicates with symlinks to the keeper | off |
| `--relative-symlinks` | Use relative paths with `--symlink` | off |
| `--reflink` | Deduplicate using copy-on-write reflinks (APFS / Btrfs / XFS) | off |
| `-y`, `--yes` | Skip confirmation prompt on mutating actions | off |
| `-i`, `--interactive` | Interactively choose which copy to keep per group | off |
| `--export-plan <FILE>` | Export the generated plan to JSON without executing | off |
| `--apply-plan <FILE>` | Load and execute a previously exported JSON plan | off |
| `--output-script <FILE>` | Write a reviewable POSIX shell script instead of executing | off |
| `--prune-empty-dirs` | Remove directories left empty after removing/moving duplicates | off |
| `--verify-bytes` | Full byte-for-byte comparison after hash matches (paranoid mode) | off |
| `--include-hidden-files` | Include dotfiles and dot-directories | off |
| `--include-empty` | Include 0-byte (empty) files in duplicate detection | off |
| `--respect-gitignore` / `--no-ignore` | Honor (or disable) `.gitignore` / `.ignore` rules | off |
| `--max-depth <N>` / `--min-depth <N>` | Limit directory traversal depth | none |
| `-x`, `--one-file-system` | Do not cross filesystem/mount boundaries | off |
| `-L`, `--follow-symlinks` | Follow symbolic links (with cycle detection) | off |
| `--report-hardlinks` | List hard-linked inode alias groups separately | off |
| `--modified-after <TIME>` / `--modified-before <TIME>` | Filter by modification time/age (`30d`, `24h`, `2025-01-01`) | none |
| `--same-name` | Only match duplicates sharing the exact same filename | off |
| `--same-dir-only` / `--cross-dir-only` | Restrict matches to within the same dir or across different dirs | any |
| `--keep <POLICY,...>` | Comma-separated tie-breaker policies (`newest`, `oldest`, `newest-created`, `oldest-created`, `shortest-path`, `longest-path`, `shallowest`, `deepest`, `shortest-name`, `longest-name`, `alphabetical`, `reverse-alphabetical`, `first-root`, `last-root`) | `newest` |
| `--prefer-keep-pattern <PAT>` | Prefer keeping paths matching a glob (or `regex:<EXPR>`) pattern (repeatable) | none |
| `--prefer-delete-pattern <PAT>` | Prefer deleting paths matching a glob (or `regex:<EXPR>`) pattern (repeatable) | none |
| `--include-ext <a,b,c>` | Comma-separated allowlist of extensions to include (leading `.` optional) | all |
| `--exclude-ext <a,b,c>` | Comma-separated list of extensions to skip (leading `.` optional) | none |
| `--exclude-dir <a,b,c>` | Comma-separated list of directory names to skip | none |
| `--include <GLOB>` / `--exclude <GLOB>` | Glob path allowlist / denylist (repeatable) | none |
| `--regex <PAT>` / `--exclude-regex <PAT>` | Regular expression path allowlist / denylist (repeatable) | none |
| `--max-file-size <SIZE>` | Skip files larger than `SIZE` | none |
| `--min-file-size <SIZE>` | Skip files smaller than `SIZE` | none |
| `-j`, `--threads <N>` | Worker threads for hashing | CPU core count |
| `--hash <ALGO>` | Content hash algorithm: `blake3`, `sha256`, `xxh3` | `blake3` |
| `--cache[=PATH]` / `--no-cache` | Enable persistent on-disk hash cache keyed by `(dev, ino, size, mtime, ctime)` (default `~/.cache/deduper/hashes.cache`), or disable cache from config | off |
| `--config <FILE>` / `--no-config` | Load a specific TOML config file, or ignore `~/.config/deduper/config.toml` and `.deduper.toml` | auto-load |
| `--generate-completions <SHELL>` | Print shell completions (`bash`, `zsh`, `fish`, `elvish`, `powershell`) to stdout | — |
| `--generate-man` | Print roff man page (`deduper(1)`) to stdout | — |
| `--strict` / `--fail-fast` | Abort on the first non-fatal I/O or permission error | off (warn & continue) |
| `--format <FMT>` | Output format: `human`, `json`, `jsonl`, `csv`, `paths`, `null` | `human` |
| `-0`, `--null` | Shorthand for `--format null` (NUL-delimited duplicate paths for `xargs -0`) | off |
| `--sort <KEY>` | Sort duplicate groups by `reclaimable`, `size`, `count`, `path`, or `mtime` | `reclaimable` |
| `--reverse` | Reverse duplicate group sort order | off |
| `--top <N>` | Show only the top `N` duplicate groups after sorting | all |
| `--summary-only` | Print aggregate summary without per-group listings | off |
| `-q`, `--quiet` | Suppress human output, live progress, and warnings | off |
| `-v`, `--verbose` | Print per-stage timing and candidate counts to `stderr` | off |
| `--no-progress` | Disable live progress output on `stderr` | off |
| `--color <WHEN>` | ANSI color mode: `auto`, `always`, `never` (respects `NO_COLOR`) | `auto` |
| `--si` / `--bytes` | Display sizes in decimal SI units (`KB`/`MB`) or exact raw bytes | binary (`KiB`/`MiB`) |
| `--check` / `--exit-code` | Exit with status code `2` when duplicates are found (CI mode) | off |
| `-V`, `--version` | Print version information | — |

**Size format:** a number (integers or decimals like `1.5MB`) followed by a
unit (optional whitespace allowed). Decimal SI units (`KB`, `MB`, `GB`, `TB`)
use powers of 1000; binary IEC units (`K`/`KiB`, `M`/`MiB`, `G`/`GiB`,
`T`/`TiB`) use powers of 1024; `B` is raw bytes (case-insensitive). A unit is
required; bare numbers like `500` are rejected. Examples: `500MB`, `2GiB`,
`1.5 MiB`, `100kb`.

### Examples

```bash
# Dry run: scan ~/Downloads, prefer keeping the oldest copy in each group
deduper ~/Downloads --keep oldest

# Skip common build/VCS directories
deduper ~/projects --exclude-dir node_modules,target,.git

# Only look at files between 1 MB and 2 GB, including hidden files
deduper ~/backups --include-hidden-files --min-file-size 1MB --max-file-size 2GB

# Ignore video files and disk images entirely
deduper ~/media --exclude-ext mp4,iso

# Delete duplicates after reviewing a dry run
deduper ~/Downloads --delete
```

### Sample output

```
Duplicate Group:
  KEEP    /photos/2024/vacation.jpg
  DELETE  /backup/vacation.jpg
  DELETE  /old/vacation.jpg

  2 file(s), 8.40 MiB reclaimable

Duplicate Group:
  KEEP    /documents/report.pdf
  DELETE  /downloads/report.pdf

  1 file(s), 2.10 MiB reclaimable

SUMMARY:
  Duplicate Groups:  2
  Files to delete:   3
  Reclaimable Space: 10.50 MiB
```

## Using as a Library

Disable default features to depend on the core engine without pulling in CLI
dependencies (`clap`, `anyhow`):

```toml
[dependencies]
deduper = { path = ".", default-features = false }
```

```rust
use deduper::{Action, Deduper, FileFilter, KeepPolicy, ScanConfig};

fn main() -> deduper::DedupResult<()> {
    let config = ScanConfig::new("/path/to/scan")
        .with_filter(FileFilter {
            exclude_dirs: vec!["node_modules".into(), "target".into()],
            ..FileFilter::default()
        })
        .with_keep_policy(KeepPolicy::Oldest)
        .with_action(Action::DryRun);

    let deduper = Deduper::new(config);
    let report = deduper.scan()?;
    let plan = deduper.plan(report);

    println!(
        "{} duplicate group(s), {} reclaimable byte(s)",
        plan.groups.len(),
        plan.total_reclaimable_bytes()
    );
    Ok(())
}
```

## Safety notes

- Nothing is removed from disk unless `--delete` is explicitly passed, and
  interactive confirmation is required unless `-y`/`--yes` is also passed.
- Immediately before removing each duplicate, both the **keeper** and the
  target file are re-checked via `symlink_metadata` (`lstat`) against the
  device/inode identity, size, and modification time recorded during the scan.
  If a target file changed or was replaced by a symlink, it is skipped; if a
  group's keeper vanished or changed, all duplicates in that group are spared.
- Hard links sharing the same `(dev, ino)` are deduplicated before grouping so
  they are never counted as reclaimable space or unlinked as duplicates.
- Empty (0-byte) files are skipped by default unless `--include-empty` is passed.
- Special files (named pipes / FIFOs, sockets, devices) and symbolic links
  are skipped during directory traversal (`file_type().is_file()`).

## Roadmap

See [TODO.md](TODO.md) for the full list of planned safety fixes,
performance improvements, and upcoming features/flags.

## Development

```bash
# run the fast test suite (unit + integration + CLI tests)
cargo test

# verify the library builds and passes tests without CLI dependencies
cargo test --no-default-features

# include slow/ignored tests (multi-gigabyte files, timing-sensitive races)
cargo test -- --ignored

# run Criterion benchmarks
cargo bench

# lint and formatting checks (same as CI)
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

### Architecture & Module Layout

| Path | Responsibility |
|---|---|
| `src/lib.rs` | Public library facade (`Deduper`) and re-exports; Unix-only guard. |
| `src/config.rs` | Domain config types (`ScanConfig`, `FileFilter`, `KeepPolicy`, `Action`, `FileSize`). |
| `src/error.rs` | Typed `DedupError` (`thiserror`) and `DedupResult<T>`. |
| `src/events.rs` | Structured `Observer` trait, `Phase`, `ScanEvent`, and `NoopObserver`. |
| `src/fs/` | `FileInfo`/`FileIdentity` (`mod.rs`), directory walking/filtering (`walk.rs`), verified file ops (`ops.rs`). |
| `src/hash/` | Full BLAKE3 hashing (`mod.rs`) and sampled fingerprinting (`fingerprint.rs`). |
| `src/pipeline.rs` | Owned-value detection pipeline (`find_candidates` → `find_duplicates` → `ScanReport`). |
| `src/plan.rs` | Keeper selection, `DeletionPlan`, and `execute_deletion_plan` → `ExecutionReport`. |
| `src/main.rs` & `src/cli/` | Thin CLI binary (`clap` args, TTY-aware `stderr` progress observer, human report rendering). |
| `tests/` | Black-box integration tests (`walk.rs`, `hash.rs`, `deduper.rs`, `cli.rs`). |

### Built with

[`blake3`](https://crates.io/crates/blake3) · [`walkdir`](https://crates.io/crates/walkdir) ·
[`thiserror`](https://crates.io/crates/thiserror) · [`clap`](https://crates.io/crates/clap) (optional `cli` feature) ·
[`anyhow`](https://crates.io/crates/anyhow) (optional `cli` feature) ·
[`tempfile`](https://crates.io/crates/tempfile) (dev-dependency)

## Contributing

Issues and PRs are welcome. If you're fixing a bug, a regression test that
would have caught it is the fastest way to get a review turned around.

## License

Licensed under the [MIT License](LICENSE).
