## 1. Product Vision & Scope

A **single, portable, zero-bloat native Rust utility** unifying **Drive Health (S.M.A.R.T.)** and **Storage Benchmarking** (desktop GUI + headless CLI) — eliminating adware installers, subprocess spawning per test row, and slow sequential startup.

* **Tier 1 (Day One):** **Windows** (x64, ARM64) and **Linux** (x64, ARM64).
* **Tier 2 (Compile-Clean Stub, Post-MVP):** **macOS** (Apple Silicon / Intel) behind OS traits (`F_NOCACHE` + `IOKit`). `cargo check --workspace` must pass on macOS from `T0.1`.
* **Key Differentiators vs. CrystalDiskMark / CrystalDiskInfo:**
  * Unified live **throughput + temperature + thermal-throttle** stacked plots sharing one monotonic clock.
  * Full latency percentiles (**p50 / p95 / p99 / p99.9 / max** + mean) instead of a single summary average.
  * Instant parallel drive startup (detached per-drive worker threads, 1500 ms deadline, per-drive `in_flight` guard — sleeping HDDs never block NVMe cards or pile up threads).
  * Native unbuffered async I/O (`io_uring` / IOCP) with zero subprocesses per test row.
  * Rootless-first telemetry (benchmarks never require Admin/root; Linux `hwmon`/cached UDisks2 and Windows `STORAGE_QUERY_PROPERTY` run before ever suggesting elevation).
* **Explicit v1 Non-Goals:** No proprietary RAID drivers or reverse-engineered USB bridge protocols (optional `smartctl -a --json=c` fallback); no background daemon, tray service, or email/webhook alerting.

---

## 2. Repository Layout, Toolchain & Dependencies

### 2.1 Directory Tree & Acyclic Crate Graph

```text
ferrodisc/
├── Cargo.toml                  # Virtual workspace, edition 2024, resolver 3, pinned deps
├── .gitignore                  # /target, snapshot diff/new PNGs, .opencode/plans/ + .opencode/audit/
├── AGENTS.md                   # Short rule router for Antigravity (Helium) + DeepSeek
├── docs/
│   ├── architecture.md         # Systems & backend spec (T0.1–T2.3, T4.1)
│   └── ui-spec.md              # Visual, widget & UX spec (T3.1–T3.3)
├── scripts/
│   ├── parity_linux.sh         # fio (--ioengine=io_uring --direct=1) ±5% avg_mb_s check w/ cooldown
│   └── parity_windows.ps1      # diskspd (-Su) ±5% avg_mb_s check w/ cooldown
├── crates/
│   ├── core/                   # Pure Rust (zero FS/OS/UI): types, traits, presets, validate, export
│   ├── bench/                  # Direct-I/O engines, zero-dep PRNG, aligned pool, histograms, temp guard
│   ├── smart/                  # Parallel discovery, mount mapping, 3-tier SMART readers & parsers
│   ├── cli/                    # Headless CLI (list, smart, bench)
│   └── ui/                     # eframe/egui 0.38 desktop app (Section 7)
└── .github/workflows/
    ├── ci.yml                  # Linux/Windows fmt+clippy+test gates + macOS Tier 2 check
    └── release.yml             # ubuntu-22.04 (glibc 2.35): Linux x64/ARM64 + Windows x64/ARM64; SHA256SUMS + attestations
```

| Crate | Allowed Internal Deps | Forbidden Dependencies |
| --- | --- | --- |
| `core` | *(none)* | OS APIs, filesystem checks, `io-uring`, `windows`, `zbus`, `crossbeam-channel`, `ctrlc`, `egui` |
| `bench` | `core` | `smart`, `ui`, `cli` |
| `smart` | `core` | `bench`, `ui`, `cli` |
| `cli` | `core`, `bench`, `smart` | `ui`, `egui` |
| `ui` | `core`, `bench`, `smart` | `cli` |

### 2.2 Root `Cargo.toml`

*(Toolchain: verified with Rust stable **`1.100.1`**, **`edition = "2024"`**, **`resolver = "3"`**, MSRV **`1.95.0`**. `default-features = false` is set in `[workspace.dependencies]` to avoid Cargo 1.99+ edition-2024 override quirks.)*

```toml
[workspace]
resolver = "3"
members = [
    "crates/core",
    "crates/bench",
    "crates/smart",
    "crates/cli",
    "crates/ui",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.95.0"
license = "MIT OR Apache-2.0"
publish = false

[workspace.dependencies]
ferrodisc-core  = { path = "crates/core" }
ferrodisc-bench = { path = "crates/bench" }
ferrodisc-smart = { path = "crates/smart" }

# Pure / shared
serde             = { version = "1.0.230", default-features = false, features = ["derive", "std"] }
serde_json        = { version = "1.0.157", default-features = false, features = ["std"] }
thiserror         = { version = "2.0.21",  default-features = false }
csv               = { version = "1.4.0",   default-features = false }
hdrhistogram      = { version = "7.6.0",   default-features = false }
crossbeam-channel = { version = "0.5.17",  default-features = false, features = ["std"] }
clap              = { version = "4.6.10",  default-features = false, features = ["std", "derive", "help", "usage", "error-context"] }
ctrlc             = { version = "3",       default-features = false }

# Platform backends
io-uring = { version = "0.7.17", default-features = false }
rustix   = { version = "1.1.6",  default-features = false, features = ["std", "fs"] }
libc     = { version = "0.2",    default-features = false, features = ["std"] }
zbus     = { version = "6.7.0" } # Async proxies via zbus::block_on + zbus::Variant; NO blocking-api
windows  = { version = "0.101",  default-features = false }

# UI & testing (NEVER add egui_mcp or egui_extras to Cargo.toml)
egui         = { version = "0.38.1", default-features = false, features = ["default_fonts"] }
eframe       = { version = "0.38.1", default-features = false, features = ["default_fonts", "glow", "accesskit"] }
egui_plot    = { version = "0.39.0", default-features = false }
egui_kittest = { version = "0.38.0", default-features = false, features = ["wgpu", "snapshot", "eframe"] }

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_debug_implementations = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
unwrap_used = "warn"
expect_used = "warn"
todo = "warn"
undocumented_unsafe_blocks = "deny"

[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "unwind"   # REQUIRED: keeps Drop guards + catch_unwind active for temp-file cleanup
opt-level = 3
```

**Forbidden crates:** `zvariant`, `zbus_names` (merged into `zbus 6` as `zbus::wire` / `zbus::names`), `rand`, `rand_xoshiro` (replaced by zero-dep `Xoshiro256PlusPlus`), `egui_mcp` (external CLI from `rerun-io/egui_crates`), `egui_extras` (skip — use `ScrollArea::show_rows`). Never use UPX/packers on release binaries.

**Required in EVERY member `crates/*/Cargo.toml`:**
```toml
[lints]
workspace = true
```

**Per-crate Cargo wiring:**
* `crates/core`: `serde`, `serde_json`, `thiserror`, `csv`.
* `crates/bench`: `ferrodisc-core`, `hdrhistogram`; `[target.'cfg(unix)'.dependencies]`: `rustix`, `libc`; `[target.'cfg(target_os = "linux")'.dependencies]`: `io-uring`; `[target.'cfg(windows)'.dependencies]`: `windows` (`Win32_Foundation`, `Win32_Storage_FileSystem`, `Win32_System_IO`, `Win32_System_Ioctl`, `Win32_Security`, `Win32_System_Threading`). *(Pass literal `0u16` for `COMPRESSION_FORMAT_NONE`.)*
* `crates/smart`: `ferrodisc-core`, `serde_json`, `crossbeam-channel`; `[features] default = ["udisks2"], udisks2 = []` (pure `cfg` gate — never `optional = true` under `[target.'cfg(...)']`); `[target.'cfg(target_os = "linux")'.dependencies]`: `rustix`, `libc`, `zbus = { workspace = true }`; `[target.'cfg(windows)'.dependencies]`: `windows` (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_Storage_IscsiDisc`, `Win32_System_IO`, `Win32_System_Ioctl`, `Win32_Devices_DeviceAndDriverInstallation`, `Win32_System_WindowsProgramming`).
* `crates/cli`: `ferrodisc-core`, `ferrodisc-bench`, `ferrodisc-smart`, `clap`, `ctrlc`, `serde_json`, `crossbeam-channel`.
* `crates/ui`: `ferrodisc-core`, `ferrodisc-bench`, `ferrodisc-smart`, `egui`, `eframe`, `egui_plot`, `crossbeam-channel`, `serde`, `serde_json`; `[target.'cfg(target_os = "linux")'.dependencies]`: `eframe = { workspace = true, features = ["x11", "wayland"] }`; `[target.'cfg(windows)'.dependencies]`: `windows` (`Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_Storage_FileSystem`, `Win32_Foundation`; use `const DRIVE_REMOTE: u32 = 4;` with `GetDriveTypeW`); `[features] default = ["bundled-fonts"], dev-inspection = ["eframe/inspection"], bundled-fonts = []`; `[dev-dependencies]`: `egui_kittest`.
* **Fonts:** `bundled-fonts` is enabled by default and embeds the real `Inter-Regular.ttf` / `JetBrainsMono-Regular.ttf` assets (plus their OFL licenses) from `crates/ui/assets/fonts/`, prepended at index `0` with egui `default_fonts` fallbacks behind them. `--no-default-features` falls back cleanly to `default_fonts` alone.

### 2.3 `.gitignore` Entries
```gitignore
/target
**/tests/snapshots/**/*.diff.png
**/tests/snapshots/**/*.new.png
**/tests/snapshots/**/*.old.png
.opencode/plans/
.opencode/audit/
.bench_*.tmp
.settings*.tmp
.settings.tmp.*
.settings.probe*
settings.json
build-dir/
.flatpak-builder/
flatpak-repo/
dist/
```

---

## 3. Canonical `crates/core` Contracts

### 3.1 `crates/core/src/types.rs`

```rust
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub type DriveId = String; // "win:\\\\.\\PhysicalDrive0" | "linux:/dev/nvme0n1"

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusType { Nvme, Sata, UsbBridge, Scsi, Virtual, Unknown }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountTarget {
    pub path: PathBuf,
    pub label: Option<String>,
    pub fs_type: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub is_multi_device: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalDrive {
    pub id: DriveId,
    pub model: String,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub capacity_bytes: u64,           // Linux: ALWAYS /sys/block/<dev>/size * 512
    pub bus: BusType,
    pub interface_desc: String,
    pub is_rotational: Option<bool>,
    pub is_removable: bool,
    pub logical_block_size: u32,
    pub physical_block_size: Option<u32>,
    pub controller_path: Option<String>, // resolved via sysfs (handles nvme-multipath)
    pub mount_points: Vec<MountTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetrySource { UnprivilegedOs, DirectIoctl, SmartctlFallback, Unavailable }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DegradationReason {
    PermissionDenied,
    UsbBridgeUnsupported,
    DriverUnsupported,
    NoSensorExposed,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthStatus { Good, Caution, Critical, Unknown }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawSmartAttribute {
    pub id: u16,
    pub name: String,
    pub current: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>,         // from optional ATA 0xD1 READ THRESHOLDS
    pub is_prefail: bool,              // ATA: `flags & 1 != 0`; NVMe: false
    pub raw_value: u64,
    pub raw_display: String,
    pub status: HealthStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSnapshot {
    pub drive_id: DriveId,
    pub sampled_at_epoch_ms: u64,
    pub source: TelemetrySource,
    pub degradation: Option<DegradationReason>,
    pub health_status: HealthStatus,
    pub wear_percent_used: Option<u8>, // counts UP: 0 = new, 100 = worn out
    pub available_spare: Option<u8>,
    pub available_spare_threshold: Option<u8>,
    pub critical_warning_bits: Option<u8>,
    pub temp_celsius: Option<f32>,
    pub temp_warn_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub extra_temps_celsius: Vec<(String, f32)>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub total_bytes_written: Option<u64>, // checked_mul(512_000) from NVMe u128
    pub total_bytes_read: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub throttle_transitions: Option<u64>,
    pub throttle_time_secs: Option<u64>,
    pub raw_attributes: Vec<RawSmartAttribute>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SmartReadOptions {
    pub fast_temp_only: bool,
    pub avoid_waking_standby: bool,
    pub allow_smartctl_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessPattern { Sequential, Random }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillMode { Random, Zero }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DurabilityMode {
    Unbuffered,   // O_DIRECT / FILE_FLAG_NO_BUFFERING + end-of-phase flush
    WriteThrough, // + O_DSYNC / FILE_FLAG_WRITE_THROUGH
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchPhaseSpec {
    pub pattern: AccessPattern,
    pub block_size_bytes: u32,  // power-of-two, <= 64 MiB
    pub queue_depth: u32,       // per thread
    pub threads: u32,           // <= 64
    pub read_percent: u8,       // 100 = read, 0 = write, 70 = R70/W30 mix
    pub warmup_ms: u64,
    pub duration_ms: u64,
    pub passes: u32,
}

impl BenchPhaseSpec {
    pub fn short_label(&self) -> String {
        let p = match self.pattern {
            AccessPattern::Sequential => "SEQ",
            AccessPattern::Random => "RND",
        };
        let bs = if self.block_size_bytes >= 1_048_576 {
            format!("{}M", self.block_size_bytes / 1_048_576)
        } else if self.block_size_bytes >= 1_024 {
            format!("{}K", self.block_size_bytes / 1_024)
        } else {
            format!("{}B", self.block_size_bytes)
        };
        format!("{p}{bs} Q{}T{}", self.queue_depth, self.threads)
    }

    pub fn direction_label(&self) -> String {
        match self.read_percent {
            100 => "Read".to_string(),
            0 => "Write".to_string(),
            p => format!("Mix {p}/{}", 100 - p),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchConfig {
    pub target_dir: PathBuf,
    pub test_file_size_bytes: u64,     // default 1 GiB
    pub fill_mode: FillMode,
    pub durability: DurabilityMode,
    pub alignment_bytes: u32,          // >= 512; max(4096 [macOS: 16384], logical_bs, STATX_DIOALIGN)
    pub tick_interval_ms: u64,         // >= 20; default 100 ms
    pub thermal_abort_c: Option<f32>,  // enforced by ui/cli smart_poller setting `cancel`
    pub phases: Vec<BenchPhaseSpec>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct LatencyStats {
    pub mean_us: f64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub p999_us: u64,
    pub max_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchTick {
    pub phase_idx: usize,
    pub pass_idx: u32,
    pub is_warmup: bool,        // excluded from PhaseSummary & scored metrics; plotted faded in UI
    pub elapsed_ms: u64,        // monotonic ms since `run_start`
    pub phase_elapsed_ms: u64,
    pub interval_mb_s: f64,     // finite decimal MB/s (10^6 B/s)
    pub interval_iops: f64,
    pub interval_latency: LatencyStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalSample {
    pub elapsed_ms: u64,        // monotonic ms since `run_start`
    pub temp_celsius: Option<f32>,
    pub extra_temps_celsius: Vec<(String, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseSummary {
    pub phase_idx: usize,
    pub spec: BenchPhaseSpec,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub ops_completed: u64,
    pub avg_mb_s: f64,          // mean across timed window (fio / diskspd parity)
    pub best_mb_s: f64,         // max pass MB/s (manual CrystalDiskMark parity)
    pub median_mb_s: f64,
    pub avg_iops: f64,
    pub latency: LatencyStats,  // cumulative across timed passes (warmup excluded)
    pub per_pass_mb_s: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: u32,    // = 1
    pub privacy_masked: bool,
    pub app_version: String,
    pub os_info: String,
    pub engine_name: String,    // "linux-io_uring" | "linux-pread-fallback" | "win-iocp" | "macos" | "mock"
    pub drive: Option<PhysicalDrive>,
    pub config: BenchConfig,
    pub started_at_epoch_ms: u64,
    pub duration_ms: u64,
    pub smart_before: Option<SmartSnapshot>,
    pub smart_after: Option<SmartSnapshot>,
    pub phases: Vec<PhaseSummary>,
    pub ticks: Vec<BenchTick>,
    pub thermal_samples: Vec<ThermalSample>,
}

/// Progress-only events emitted by `BenchBackend::run`.
#[derive(Debug, Clone)]
pub enum BenchEvent {
    Allocating { bytes_written: u64, total_bytes: u64 },
    Flushing { phase_idx: Option<usize>, elapsed_ms: u64 },
    PhaseStarted { phase_idx: usize, spec: BenchPhaseSpec },
    WarmupStarted { phase_idx: usize, pass_idx: u32 },
    Tick(BenchTick),
    PhaseCompleted { phase_idx: usize, summary: PhaseSummary },
}

#[derive(Debug, Error, Clone)]
pub enum DiskError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("insufficient disk space: need {required_bytes} B, available {available_bytes} B")]
    InsufficientSpace { required_bytes: u64, available_bytes: u64 },
    #[error("direct I/O unsupported on target filesystem: {0}")]
    DirectIoUnsupported(String),
    #[error("device disconnected or unavailable: {0}")]
    DeviceDisconnected(String),
    #[error("benchmark cancelled")]
    Cancelled,
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("I/O error ({os_code:?}): {message}")]
    Io { os_code: Option<i32>, message: String },
}

pub trait BenchBackend: Send {
    fn engine_name(&self) -> &'static str;
    /// `run_start` MUST be captured immediately AFTER `smart_before` finishes and shared with
    /// `smart_poller`. Terminal states come from `Result`, never `BenchEvent`.
    fn run(
        &mut self,
        config: &BenchConfig,
        run_start: Instant,
        cancel: &AtomicBool,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
    ) -> Result<BenchReport, DiskError>;
}

pub trait SmartProvider: Send + Sync {
    fn discover_drives(&self) -> Vec<PhysicalDrive>;
    fn read_smart(&self, drive: &PhysicalDrive, opts: SmartReadOptions) -> SmartSnapshot;
}
```

### 3.2 Remaining `crates/core/src/` Modules
* **`presets.rs`:** `Default` (`1 GiB`: `SEQ1M Q8T1`, `SEQ1M Q1T1`, `RND4K Q32T1`, `RND4K Q1T1` R+W, `warmup=1000ms, duration=5000ms, passes=3`), `NvmeSsd` (`SEQ1M Q8T1`, `SEQ128K Q32T1`, `RND4K Q32T16`, `RND4K Q1T1`), `Peak` (`SEQ1M Q8T1`, `RND4K Q32T16`), `RealWorld` (`SEQ1M Q1T1`, `RND4K Q1T1`), `ThermalStress` (`16 GiB`, `SEQ1M Q8T1` write-only, `warmup=0ms, duration=120_000ms, passes=1`), `Custom`. Optional `mix_read_percent` appends a 3rd mixed phase per row.
* **`validate.rs`:** **Pure structural (zero filesystem calls).** Enforces non-empty `phases`, `alignment >= 512`, `tick_interval >= 20`, power-of-two `block_size`/`alignment`, `block_size <= 64 MiB`, `block_size % alignment == 0`, `queue_depth >= 1`, `1 <= threads <= 64`, checked `(block_size * queue_depth * threads) <= 512 MiB`, `read_percent <= 100`, `1 <= duration_ms <= 7 days`, `warmup_ms <= 7 days`, `passes >= 1`, `test_file_size % block_size == 0`, `test_file_size / block_size >= threads`.
* **`format.rs`:** `sanitize_f64` (`NaN`/`Inf` → `0.0`), `fmt_mb_s` ($10^6$), `fmt_mib_s` ($2^{20}$), `fmt_bytes_decimal`, `fmt_bytes_binary`, `fmt_iops`, `fmt_latency_us`, `fmt_temp`, `fmt_duration_hms`, `mask_serial`, `masked_drive`, `masked_report`.
* **`thresholds.rs`:** `resolve_temp_thresholds(drive, smart) -> (warn_c, crit_c)` (valid `temp_warn_c`/`temp_crit_c` in `20..=120` w/ `warn < crit`; else HDD `(45.0, 55.0)`, SSD/NVMe `(65.0, 75.0)`).
* **`export.rs`:** `SmartDelta`, `export_report_json`, `export_phases_csv` (`csv::Writer`, separate `label` + `direction` cols), `export_ticks_csv`, `format_summary_text`.
* **`mount_match.rs`:** `resolve_mount_for_path` (longest canonical prefix, strips Windows `\\?\`).

---

## 4. `crates/bench` — Direct-I/O Engines & Safety Invariants

* **`prng.rs`:** Zero-dependency `Xoshiro256PlusPlus` + `SplitMix64` seeder (Blackman & Vigna reference):
  ```rust
  #[derive(Debug, Clone)]
  pub struct Xoshiro256PlusPlus { s: [u64; 4] }

  impl Xoshiro256PlusPlus {
      pub fn from_seed(seed: u64) -> Self {
          let mut z = seed;
          let mut next = || {
              z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
              let mut x = z;
              x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
              x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
              x ^ (x >> 31)
          };
          Self { s: [next(), next(), next(), next()] }
      }
      #[inline]
      pub fn next_u64(&mut self) -> u64 {
          let res = (self.s[0].wrapping_add(self.s[3])).rotate_left(23).wrapping_add(self.s[0]);
          let t = self.s[1] << 17;
          self.s[2] ^= self.s[0]; self.s[3] ^= self.s[1];
          self.s[1] ^= self.s[2]; self.s[0] ^= self.s[3];
          self.s[2] ^= t; self.s[3] = self.s[3].rotate_left(45);
          res
      }
      pub fn fill_bytes(&mut self, buf: &mut [u8]) {
          let mut chunks = buf.chunks_exact_mut(8);
          for c in &mut chunks { c.copy_from_slice(&self.next_u64().to_le_bytes()); }
          let rem = chunks.into_remainder();
          if !rem.is_empty() { rem.copy_from_slice(&self.next_u64().to_le_bytes()[..rem.len()]); }
      }
  }
  ```
* **`aligned_buf.rs`:** `std::alloc::Layout::from_size_align` (`max(4096 [macOS: 16384], logical_bs, STATX_DIOALIGN)`), `NonNull<u8>`, safe `Drop`, `Send + Sync`.
* **`buffer_pool.rs`:** Single contiguous `AlignedBuf` sized `max(16 MiB, max_block_size)`, expanded to cover the largest write phase's `block_size * queue_depth * threads` (power-of-two block count, bounded by 512 MiB; read-only phases need only one block). Zero-copy writes: `let num_blocks = pool.len() / block_size; let offset = ((seq.wrapping_mul(7).wrapping_add(thread_id)) % num_blocks) * block_size;`.
* **`tempfile.rs`:** `.bench_<pid>_<nonce>.tmp` (`O_EXCL`/`CREATE_NEW`). Free-space check: `size + max(size / 10, 128 MiB)` (`#[cfg(unix)]` `statvfs`, Windows `GetDiskFreeSpaceExW`). Panic hook registry + `Drop` unlink + `sweep_orphans(dir)` for files whose owning PID is dead (**Unix:** guard `pid > 0 && pid <= i32::MAX as u32` before `libc::kill(pid as i32, 0) == ESRCH`; **Windows:** `OpenProcess`/`GetExitCodeProcess` via `Win32_System_Threading`, conservatively keeping access-denied/unknown PIDs alive; live processes' files are never unlinked by age). Linux: map `EINVAL` from `open(..., O_DIRECT)` → `DirectIoUnsupported` (`tmpfs` `/tmp`); try `FS_IOC_SETFLAGS` (`FS_NOCOW_FL`) on new empty Btrfs file. Windows: open creator handle with `FILE_SHARE_READ | FILE_SHARE_WRITE`, close before spawning workers (avoids error 32), issue `FSCTL_SET_COMPRESSION` with literal `0u16` (ignore non-NTFS errors).
* **`histogram.rs`:** `hdrhistogram::Histogram<u64>` bounds `1..=60_000_000_000` ns, `sigfig = 3`, `saturating_record(ns.max(1))`; convert to `*_us` in `LatencyStats`.
* **`workload.rs`:** `SEQ` disjoint slice `[t * num_blocks / threads, (t + 1) * num_blocks / threads)` (`u128`), wrap mod `slice_len`; `RND` seed `base_seed ^ (thread_id + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)`; assert `offset < test_file_size_bytes`.
* **`runner.rs`:** (1) `validate_config` + `if !config.target_dir.is_dir()`, (2) orphan sweep + space + temp file + compression/CoW flags, (3) 1-block DirectIO probe (**seek/offset back to `0` before read-back**), (4) full direct-I/O PRNG pre-fill (never sparse `fallocate`/`SetEndOfFile`; check `cancel` & emit `Allocating` per 16 MiB) + emit `Flushing { phase_idx: None, elapsed_ms }` + flush + **close creator handle**, (5) `std::thread::scope` per phase, single time-bucket aggregator using actual monotonic `Instant` ns (`sanitize_f64`; emit warmup ticks w/ `is_warmup: true`, exclude from `PhaseSummary`; skip trailing `< 20 ms` bucket), emit `Flushing { phase_idx: Some(i), elapsed_ms }` + phase-end flush barrier, (6) return `Ok(BenchReport)` (SMART fields `None`).
* **`engine/linux_uring.rs`:** `O_RDWR | O_DIRECT` (`| O_DSYNC` only if `WriteThrough`), `STATX_DIOALIGN`, 1 ring/thread, zero-copy pool writes, `is_warmup` slot tag. Call `submit_with_args(1, &SubmitArgs::new().timespec(&ts))` (50 ms) **only when `in_flight > 0 && ring.completion().is_empty()`**. Treat `-ETIME`/`-EINTR` as benign wakeups; retry `-EAGAIN`; validate `cqe.result() == block_size as i32`. Fallback to `linux_pread` on ring setup `ENOSYS`/`EPERM`/`EINVAL` or when `IORING_FEAT_EXT_ARG` is absent, latching `engine_name()` to `"linux-pread-fallback"`.
* **`engine/linux_pread.rs`:** `"linux-pread-fallback"` threaded `O_DIRECT` `rustix::io::pread`/`pwrite`.
* **`engine/win_iocp.rs`:** 1 handle + 1 IOCP per thread (`FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED`, `+ WRITE_THROUGH` only if requested, `FILE_SHARE_READ | FILE_SHARE_WRITE`, `OPEN_EXISTING`). `#[repr(C)] OverlappedSlot` w/ `OVERLAPPED` as field 0 in pinned `Box<OverlappedSlot>` slots (`PinnedSlot`). Zero `OVERLAPPED` each call; split full 64-bit offset (`Offset = offset as u32; OffsetHigh = (offset >> 32) as u32;`). Pass `None` for `lpNumberOfBytesTransferred`. **Do NOT set `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`**. In `GetQueuedCompletionStatus(..., 50)`, **always inspect `lpOverlapped`**: non-null → decrement `in_flight` even on `Err` (`ERROR_OPERATION_ABORTED` on cancel/drain). Verify `bytes_transferred == block_size`.
* **`engine/macos.rs`:** Tier 2 stub (`F_NOCACHE` + `pread`/`pwrite` + `F_FULLFSYNC`, 16 KiB align).
* **DMA Drain Safety (both OSes):** Drain guard drops **before** `BufferPool`/`OVERLAPPED` slots. Loop until `in_flight == 0`; if wedged > 5 s, `std::mem::forget` in-flight buffers/slots rather than freeing kernel-referenced memory.

---

## 5. `crates/smart` — Parallel Discovery & 3-Tier Rootless Telemetry

* **Orchestrator:** Detached named worker threads + `crossbeam-channel` (1500 ms deadline → `TimedOut`, accept late replies), `in_flight: Mutex<HashSet<DriveId>>` guard + backoff (`15 s → 60 s`). Handle `ENODEV`/`ERROR_DEVICE_NOT_CONNECTED`/`UnknownObject` by marking disconnected & triggering refresh. Pass `SmartReadOptions` directly (`opts.fast_temp_only`, `opts.avoid_waking_standby`, `opts.allow_smartctl_fallback`).
* **Tier 1 (`UnprivilegedOs`):**
  * *Linux `hwmon`:* resolve symlinks (`/sys/block/<dev>/device/hwmon*`, `/sys/class/nvme/<ctrl>/hwmon*`, multipath-safe); pick `temp1_input` / `"Composite"` explicitly (never arbitrary `read_dir`), `temp2+` → `extra_temps_celsius`, `temp1_max`/`temp1_crit` → rootless thresholds. Prefer `drivetemp` on HDDs.
  * *Linux UDisks2 (`#[cfg(feature = "udisks2")]`, `zbus 6.7.0`):* single cached `Connection::system()` (latch `udisks2_available = false` if missing D-Bus socket until refresh), `zbus::block_on` + `zbus::Variant`, `GetManagedObjects` path lookup. Read cached properties only — **never call `SmartUpdate()`**.
  * *Windows:* open `\\.\PhysicalDriveN` with `dwDesiredAccess = 0` → fallback `GENERIC_READ | GENERIC_WRITE`. `StorageDeviceTemperatureProperty` gives `temp_celsius` + `WarningTemperature`/`CriticalTemperature`. NVMe Log `0x02` via contiguous:
    ```rust
    #[repr(C)]
    struct NvmeLogQuery { property_id: u32, query_type: u32, proto: STORAGE_PROTOCOL_SPECIFIC_DATA, data: [u8; 512] }
    ```
    Assert `offset_of!(NvmeLogQuery, proto) == 8`; `ProtocolDataOffset = size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32`; try `StorageAdapterProtocolSpecificProperty` (`SubValue=0xFFFFFFFF`) ↔ `StorageDeviceProtocolSpecificProperty` (`SubValue=0`). Check `ProtocolDataLength >= 512`.
* **Tier 2 (`DirectIoctl`):**
  * If `opts.avoid_waking_standby` and drive is rotational HDD (`is_rotational == Some(true)`), skip Tier 2 pass-through on periodic polls (or check ATA `0xE5` `CHECK POWER MODE` first).
  * *Linux:* resolved controller `/dev/nvmeX`. `NVME_IOCTL_ADMIN_CMD` (`0xC048_4E41`, 72 B `#[repr(C)]`): Log `0x02` tries `cdw10=0x007F_8002` (`RAE=1`), retries once with `0x007F_0002` (`RAE=0`) on Invalid Field; Identify `opcode=0x06, nsid=0, cdw10=1, data_len=4096`. SATA via `SG_IO` (`0xD0`, optional `0xD1`, `0xDA`).
  * *Windows (`Win32_Storage_IscsiDisc`):* contiguous `#[repr(C)] AtaSmartBuf { header: ATA_PASS_THROUGH_EX, data: [u8; 512] }`, `Length = size_of::<ATA_PASS_THROUGH_EX>() as u16`, `AtaFlags = ATA_FLAGS_DATA_IN as u16`, `DataTransferLength = 512`, `TimeOutValue = 2`, `DataBufferOffset = offset_of!(AtaSmartBuf, data)`, `CurrentTaskFile = [0xD0, 0x01, 0x00, 0x4F, 0xC2, 0x00, 0xB0, 0x00]` (repeat `0xD1` for thresholds).
* **Tier 3 (`SmartctlFallback`):** Only if `opts.allow_smartctl_fallback` and Tiers 1–2 fail on `UsbBridge`/`Unknown`. Search `PATH` (+ `C:\Program Files\smartmontools\bin\smartctl.exe`). Windows: map `PhysicalDriveN` → **`/dev/pdN`**, pass `CREATE_NO_WINDOW`. 2000 ms kill timeout. Accept JSON when **`(exit_code & 0b11) == 0`**.
* **Discovery:** Linux `/sys/block/` (skip virtuals; **capacity = `size_sectors * 512`** always), sysfs multipath controller resolution, `mountinfo` scan for literal `"-"` (`fs_type = sep + 1`, `mount_source = sep + 2`), partition resolution via `/sys/class/block/<dev>/..`, recursive `slaves/` walk. Windows `CM_Get_Device_Interface_ListW` (zero WMI), bounds-checked `read_cstr_at`, `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` handling `ERROR_MORE_DATA`. macOS: no-op `macos.rs` stub.
* **Polling Etiquette:** 500 ms `opts.fast_temp_only = true` (`hwmon`/NVMe); throttle SATA pass-through to 2000 ms during active benchmarks.
* **Binary Maps & Health:**
  * *NVMe Log `0x02`:* `[0]` crit_warn · `[1..=2]` temp K (`0 => None`) · `[3]` spare · `[4]` spare_thresh · `[5]` pct_used · `[32..=47]`/`[48..=63]` data units (`u64::try_from(v).ok().and_then(|x| x.checked_mul(512_000))`) · `[112..=191]` cycles/POH/unsafe/media/err_log · `[192..=199]` warn/crit temp min · `[200..=215]` sensors 1..=8 (`0 => None`) · `[216..=231]` TMT1/2 transitions & seconds. `is_prefail = false`.
  * *NVMe Identify:* `[4..=23]` SN · `[24..=63]` MN · `[64..=71]` FR · `[266..=267]` `WCTEMP` · `[268..=269]` `CCTEMP`.
  * *SAT-16:* `0xD0`/`0xD1`: `SG_DXFER_FROM_DEV = -3`, `CK_COND=0`, require `hdr.status == 0 && host_status == 0 && driver_status == 0`. `0xDA`: `SG_DXFER_NONE = -1`, `CK_COND=1`, require `host_status == 0 && (driver_status & !0x08) == 0 && hdr.status == 0x02 && sb_len_wr >= 8`; walk descriptor sense (`0x72`/`0x73`) bounded by `sb_len_wr` for `d[0]==0x09 && d.len()>=14`, `lba_mid=d[9]`, `lba_high=d[11]` (`0xF4/0x2C` fail, `0x4F/0xC2` OK).
  * *ATA `0xD0`/`0xD1`:* 30 × 12 B @ offset `2`; `is_prefail = (flags & 1) != 0`; `0xD0` checksum mismatch = soft warning only. Wear: `177`/`231`/`232`/`233` ⇒ `100u8.saturating_sub(current.min(100))`; `202` ⇒ `100 - current` when `current > 0 || worst > 0` else `raw.min(100)`. Temps `190`/`194` `raw[0]` sanity-clamped `0..=120 °C`.
  * *`evaluate_health()`:* `Unknown` → `Critical` (`crit_warn != 0`, `spare <= thresh`, `wear >= 100`, `attr.is_prefail && thresh > 0 && current <= thresh`, `temp >= crit_c`, `smartctl passed == false`) → `Caution` (`wear >= 90`, `media_errors > 0`, raw > 0 on `{5, 187, 197, 198}`, `temp >= warn_c`, `spare <= thresh + 5`) → `Good`.

---

## 6. `crates/cli`, Parity & CI/Release

* **CLI (`clap 4.6` + `ctrlc 3`):** Progress/warnings strictly on `stderr`; `--json` stdout is pure JSON. Pass `SmartReadOptions { fast_temp_only: false, avoid_waking_standby: false, allow_smartctl_fallback: true }` by default (add `--no-smartctl` if desired). Exit codes: `0` OK, `1` error, `2` bad args, `3` cancelled (`ctrlc` or `thermal_abort_c`), `4` `PermissionDenied`. Double `ctrlc`: 1st prints *"Cancelling and cleaning up temp file…"*, 2nd prints *"Waiting up to 5 s for kernel I/O drain…"*. Subcommands: `list [--json] [--mask-serial]`, `smart <drive-id> [--json] [--mask-serial]`, `bench <path> [--preset default|nvme|peak|realworld|thermal] [--size 1G] [--passes 3] [--duration-s 5] [--warmup-s 1] [--zero-fill] [--write-through] [--mix 70] [--thermal-abort-c 80] [--json <file|->] [--csv-dir <dir>] [--mask-serial]`.
* **Parity Scripts:** Automated scripts compare `avg_mb_s` vs. `fio --ioengine=io_uring --direct=1` (Linux) and `diskspd.exe -Su -d10 -W1 -L` (Windows) within ±5%, with 10–15 s idle cooldown and alternated run order on writes. CrystalDiskMark comparison for `best_mb_s` is manual and is not automated by these scripts.
* **CI/Release:** `ci.yml` sets least-privilege `permissions: contents: read`; Ubuntu (with `mesa-vulkan-drivers`) and Windows run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and Linux runs `cargo test --workspace --locked` while Windows runs `--lib --bins` plus the bench `engine_smoke` test; macOS runs `cargo check --workspace --locked` (Tier 2 stub). `release.yml` on `v*` tags gates builds on a `verify` fmt/clippy/test job and `cargo audit`; Linux x64 is built natively on `ubuntu-22.04` and Linux ARM64 is cross-compiled on `ubuntu-22.04` with `gcc-aarch64-linux-gnu` (glibc `2.35` floor), Flatpak builds a 25.08 bundle, Windows x64/ARM64 use MSVC (no UPX), macOS ARM64 builds the Tier 2 stub, and artifacts include `SHA256SUMS.txt` plus `actions/attest-build-provenance`.

---

## 9. Execution Playbook (`T0.1` → `T4.1`)

| Task | Scope | Verification Gate |
| --- | --- | --- |
| **T0.1** | Split docs into `docs/architecture.md`, `docs/ui-spec.md`, `AGENTS.md`; create `Cargo.toml`, `.gitignore`, stub crates (`[lints] workspace = true`), `ci.yml` | `cargo check --workspace` green (Linux, Win, macOS) |
| **T0.2** | `crates/core/src/*` + unit tests | `cargo test -p ferrodisc-core` (FS-free `validate`, `SmartReadOptions`, `is_prefail`, `is_warmup`, `Flushing.elapsed_ms`, RAM cap, CSV quoting) |
| **T1.1** | `crates/bench/src/{prng,aligned_buf,buffer_pool,tempfile,histogram,workload,runner}.rs` | `cargo test -p ferrodisc-bench` (`target_dir.is_dir()`, `pid` guard, `>4 GiB` split, `tmpfs` `EINVAL`) |
| **T1.2** | `crates/bench/src/engine/*` | 16 MiB smoke test in `BENCH_TEST_DIR`/`target/` + cancel drain |
| **T1.3** | `crates/cli` (`bench` + double `ctrlc`) + `scripts/parity_*` | `avg_mb_s` within ±5% of `fio`/`diskspd -Su` (CrystalDiskMark `best_mb_s` comparison manual) |
| **T2.1** | `crates/smart/src/{nvme_parse,ata_parse,health,smartctl,orchestrator}.rs` + fixtures | `NvmeLogQuery` offset 8, `read_cstr_at`, `0xD1`, `is_prefail`, wear `177`/`202`/`231`/`232`/`233`, SAT `0x09`, bitmask |
| **T2.2** | `crates/smart/src/{linux,windows,macos.rs}` | `list` `<150 ms`; 4Kn, `mountinfo` `"-"`, multipath, `hwmon`, D-Bus latch, `/dev/pdN`, `RAE`; matches `smartctl` |
| **T2.3** | Wire `list`/`smart` + `SmartReadOptions` + `run_start` + `thermal_abort_c` into `cli` | `cli bench --json` aligned `smart_before`/`after`/`thermal_samples` |
| **T3.1** | `crates/ui/src/{state,worker,theme,fonts,settings,mock,app,main}.rs` | `--mock` launches cleanly; zero UI I/O; atomic settings; font fallbacks |
| **T3.2** | `crates/ui/src/widgets/*` (custom painters, icons, stacked plots, modals, smart help) | Non-blocking close, `is_finite` + decimation, `SmartUpdated` coalesce, AccessKit labels, UAC/`udev` |
| **T3.3** | `crates/ui/tests/ui_snapshots.rs` + AccessKit widget-tree assertions | 7 snapshots green; live widget tree verified |
| **T4.1** | `release.yml`, real UAC test; `Inter`/`JetBrains Mono` (+ OFL) bundled by default via `bundled-fonts` with `default_fonts` fallbacks (and `--no-default-features` fallback) plus procedural app icon | `clippy -D warnings`, dry-run release artifacts, `cargo audit` |
