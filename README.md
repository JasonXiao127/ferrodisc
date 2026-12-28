# ferroDisc

A portable, zero-bloat native Rust utility unifying **S.M.A.R.T. drive health** and **direct-I/O storage benchmarking** (desktop GUI + headless CLI) — designed as a clean alternative to CrystalDiskMark and CrystalDiskInfo.

- **Tier 1 (primary):** Windows (x64, ARM64) & Linux (x64, ARM64)
- **Tier 2 (compile-clean stub):** macOS (Apple Silicon / Intel) (no live testing yet) 

![ferroDisc benchmark view (light theme)](crates/ui/tests/snapshots/03_bench_completed_light.png)

## Highlights

- **Unified live telemetry:** Stacked throughput + temperature plots sharing a single monotonic clock, with `Warn`/`Crit`/`Abort` threshold bands and thermal-abort protection.
- **Full latency percentiles:** Reports `p50 / p95 / p99 / p99.9 / max` alongside mean/best throughput.
- **Native unbuffered async I/O:** Linux `io_uring` (with `pread`/`pwrite` fallback) and Windows IOCP (`FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED`) with zero subprocess spawning per test row.
- **Parallel drive discovery & rootless-first telemetry:** Benchmarks never require Admin/root. Linux `hwmon`/cached UDisks2 and Windows `STORAGE_QUERY_PROPERTY` run before suggesting elevation.
- **Portable atomic settings:** Stores `settings.json` next to the executable when writable, falling back to `%APPDATA%\ferrodisc`, `~/Library/Application Support/ferrodisc`, or `$XDG_CONFIG_HOME/ferrodisc` (`~/.config/ferrodisc`).

![ferroDisc S.M.A.R.T. tab](crates/ui/tests/snapshots/04_smart_tab_caution.png)

## Workspace Layout

| Crate | Binary | Purpose |
| --- | --- | --- |
| `ferrodisc-core` | — | Pure Rust types, presets, validation, formatting, export (`zero` OS/FS/UI deps) |
| `ferrodisc-bench` | — | Direct-I/O engines, `Xoshiro256PlusPlus` PRNG, aligned buffer pool, HDR histograms |
| `ferrodisc-smart` | — | Parallel discovery, mount mapping, 3-tier S.M.A.R.T. readers & parsers |
| `ferrodisc-cli` | `ferrodisc` | Headless CLI (`list`, `smart`, `bench`) |
| `ferrodisc-ui` | `ferrodisc-ui` | Native desktop GUI (`eframe`/`egui 0.38`) |

## Build & Run

Requires Rust **1.95.0+** (`edition = "2024"`, `resolver = "3"`).

```sh
# Build release binaries
cargo build --workspace --release --locked

# Launch desktop UI (use --mock to explore without hardware access)
cargo run -p ferrodisc-ui -- --mock

# CLI examples
cargo run -p ferrodisc-cli -- list --json
cargo run -p ferrodisc-cli -- smart linux:/dev/nvme0n1 --mask-serial
cargo run -p ferrodisc-cli -- bench /path/to/dir --preset default --size 1G --json -
```

### Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

*(Bundled typography is enabled by default: `Inter` and `JetBrains Mono` with their OFL licenses ship under `crates/ui/assets/fonts/` and fall back to egui's `default_fonts` when built with `--no-default-features`. See [crates/ui/assets/fonts/README.md](crates/ui/assets/fonts/README.md).)*

## Permissions (Rootless-First)

- **Benchmarks:** Never require root/Administrator — they write a temporary file inside the target directory you select and clean it up automatically.
- **Linux S.M.A.R.T.:** Reads `hwmon` and cached UDisks2 properties without root. For full direct NVMe/SATA pass-through, run with `sudo ferrodisc smart <drive-id>` or add a scoped udev rule using `GROUP="disk", MODE="0660"` (or `TAG+="uaccess"`). `ferroDisc` never invokes `pkexec`.
- **Windows S.M.A.R.T.:** Queries unprivileged properties first (`dwDesiredAccess = 0`). When elevation is required for pass-through, the UI offers a UAC relaunch banner (`ShellExecuteW("runas")`).

## Parity Scripts

- Linux (`fio --ioengine=io_uring --direct=1`): `scripts/parity_linux.sh`
- Windows (`diskspd.exe -Su`): `scripts/parity_windows.ps1`

## Architecture & Docs

- [docs/architecture.md](docs/architecture.md) — systems design, P0 invariants, OS backends, CLI/CI specs
- [docs/ui-spec.md](docs/ui-spec.md) — visual tokens, layout, widgets, accessibility, snapshots

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.
