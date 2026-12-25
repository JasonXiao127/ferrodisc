## 7. UI/UX Design & Engineering Spec (`crates/ui` → split into `docs/ui-spec.md`)

### 7.1 Color System (`theme.rs`) — *Obsidian Hairline*

Tonal elevation replaces bright outlines; hairlines stay subtle, and data accents are strictly distinct from status/thermal colors.

**Data accents (`Read`/`Write`/`Mix`) are strictly distinct from traffic-light colors (`Good`/`Caution`/`Critical`) and the thermal scale.**

| Token | Dark (Default) | Light | Usage |
| --- | --- | --- | --- |
| `bg_canvas` | `#090C11` | `#F5F6F8` | Root workspace background |
| `bg_panel` | `#0D1118` | `#FFFFFF` | Left drive rail, top header |
| `bg_card` | `#121721` | `#FFFFFF` | KPI cards, result/S.M.A.R.T. tables, modal frames |
| `bg_card_hover` | `#171E2B` | `#F1F5F9` | Hovered cards / rows |
| `bg_selected` | `#172235` | `#E0ECFF` | Active drive card / selected result row |
| `inset_track` | `#19202D` | `#EEF1F5` | Inset bar tracks, input wells, provenance pill |
| `active_pill` | `#243044` | `#FFFFFF` | Active segmented control / button fill |
| `border_subtle` | `rgba(255, 255, 255, 15)` | `rgba(15, 23, 42, 20)` | Subtle `1 px` card/control borders |
| `hairline` | `rgba(255, 255, 255, 15)` | `rgba(15, 23, 42, 20)` | `1 px` hairline dividers & strokes |
| `row_divider` | `rgba(255, 255, 255, 10)` | `rgba(15, 23, 42, 10)` | Table header / row hairlines |
| `border_focus` | `#4C8DFF` | `#4C8DFF` | Active selection bar & focus ring |
| `text_primary` | `#F1F5F9` | `#0F172A` | Drive names, big metrics, headers |
| `text_secondary` | `#94A3B8` | `#475569` | Labels, firmware, axis ticks |
| `text_muted` | `#64748B` | `#94A3B8` | Units, empty `—`, inactive icons |
| `accent_read` | `#4C8DFF` | `#4C8DFF` | Read throughput, bars, plot lines |
| `accent_write` | `#A78BFA` | `#A78BFA` | Write throughput, bars, plot lines |
| `accent_mix` | `#2DD4BF` | `#2DD4BF` | Mixed R/W series & pills |
| `status_good` | `#22C55E` | `#16A34A` | Good health, safe temp |
| `status_caution` | `#F59E0B` | `#D97706` | Caution, warm temp (`>= warn_c`), flush band |
| `status_critical` | `#EF4444` | `#DC2626` | Critical, hot temp (`>= crit_c`), Stop / Abort |
| `thermal_low` | `#F59E0B` | `#F59E0B` | Normal/warm thermal plot & temp readout |
| `thermal_mid` | `#F97316` | `#F97316` | Warning thermal plot & temp readout |
| `thermal_high` | `#EF4444` | `#EF4444` | Critical thermal plot & temp readout |
| `delta_good` | `#22C55E` | `#15803D` | Positive benchmark delta |
| `scrim` | `rgba(0, 0, 0, 140)` | `rgba(0, 0, 0, 140)` | Modal backdrop |

### 7.2 `egui 0.38.1` Rules, Threading, Fonts & Settings
* **API Rules:** Implement `eframe::App::ui` (NOT `App::update`) and use non-deprecated `egui::Panel::...show(ui, ...)` (NOT `Panel::show_inside` / `SidePanel::show`). Never call `egui::Id::new(...)`; use `Ui::scope_id().with("...")` (instead of `Ui::id`). Pure widgets (never read `Instant::now()`/`SystemTime::now()` inside `widgets/*`).
* **Non-blocking close:** `pending_close_since: Option<Instant>`. On `close_requested()` while running → `ViewportCommand::CancelClose`, set `cancel = true`, `request_repaint_after(50 ms)`; send `ViewportCommand::Close` once worker exits or `elapsed >= 2 s`.
* **Injection & Events:** `App::new(cc, bench_factory, smart: Arc<dyn SmartProvider>)`. `crossbeam-channel` `UiCommand` → workers (builds `SmartReadOptions` directly from `UserSettings`); `AppEvent` (`DrivesUpdated`, `SmartUpdated` [coalesced per `DriveId`], `BenchProgress(BenchEvent)`, `BenchFinished(Box<BenchReport>)`, `BenchCancelled { thermal_aborted, reason }`, `BenchFailed(DiskError)`). Capture `run_start = Instant::now()` after `smart_before`, share with `smart_poller`, enforce `thermal_abort_c`. Event-driven `request_repaint()`.
* **Fonts & Scale:** `bundled-fonts` is **off by default** and no TTFs are bundled yet (`crates/ui/assets/fonts/` contains only `README.md`; the `fonts.rs` slots are `None`), so default builds use egui `default_fonts`. Optional `Inter` (UI) + `JetBrains Mono` (all numbers/hex/serials) are prepended at index `0` when real assets + OFL licenses are added under `bundled-fonts`, keeping `default_fonts` fallbacks behind them (no CJK/Cyrillic/emoji tofu). Scale: Primary Bench `20 px` bold mono · KPI Hero `22 px` bold mono · Header Title `16 px` bold sans · Section Title `13 px` bold sans · Body/Cell `12.5 px` · Badges/Units `11 px` mono uppercase.
* **Window & Radii:** Default `1220 × 780 px` · Min `960 × 640 px` · Outer margin `12 px` · Card gap `8 px` · Padding `12 × 8 px` · Cards `6 px` · Buttons/Inputs `4 px` · Pills `999 px` · Overlay `6 px` scrollbars · Modal/popover shadow offset `[0, 8]`, blur `24`, black `@ 45%`. Use `painter.round_to_pixel(...)`.
* **Portable Atomic Settings (`settings.rs`):** Probe exe dir writability; fallback `%APPDATA%\ferrodisc\settings.json` (Win), `$HOME/Library/Application Support/ferrodisc/settings.json` (macOS), `$XDG_CONFIG_HOME/ferrodisc/settings.json` / `$HOME/.config/ferrodisc/settings.json` (Linux). Write `.settings.tmp` → rename; default on corrupt JSON.

### 7.3 Custom-Painted Widgets & Layout
* **`widgets/icons.rs`:** `14 × 14 px` vector primitives via `egui::Painter` (Play, Stop, Refresh, Eye/Eye-Off, Copy, Export, Sun/Moon, Gear, Shield/Alert, Thermometer) — **never Unicode symbols/emoji**.
* **`widgets/drive_card.rs` (`232 × 72 px`):** `3 px` left selection bar (`border_focus`), protocol capsule (`NVME`/`SATA`/`USB`) + ellipsized model, capacity + mount + health % + temp capsule, `36 × 14 px` inline temp sparkline, `2 px` life-remaining bar on bottom edge. Disconnected: 55% opacity + `OFFLINE` pill.
* **`widgets/bench_bar_cell.rs` (`44 px` row):** Inset proportional bar (`accent_*` 12% alpha at rest [31/255], 20% hover [51/255], `2 px` leading cap 90% [230/255]), right-aligned `18 px` bold mono value (shrinks to `10 px` min) + baseline `10.5 px` unit, centered `—` when pending, optional `9.5 px` delta pill vs. in-memory `baseline_report: Option<BenchReport>`.
* **`widgets/segmented.rs`:** Capsule control for `Benchmark | S.M.A.R.T.`, `Best | Avg`, `Random | 0-Fill`, `Hex | Dec`, `All | Issues Only | Pre-Fail`, `MB/s | MiB/s | IOPS`.
* **Zones:** Left Rail (`256 px`: `36 px` header + cards + `32 px` footer) · Top Header (`56 px`: model/interface/firmware/masked serial [ON by default]/block size, mount dropdown w/ CoW/virtual badge, mode switcher, Copy Summary, Export dropdown) · Conditional Banner (`36 px`: Windows UAC `ShellExecuteW("runas")` w/ `SW_SHOWNORMAL`, `GetDriveTypeW == 4` warning, exit only if `> 32`; Linux **no `pkexec`** — copyable `udev` rule + `sudo ferrodisc smart`; USB `smartctl` note; Thermal abort notice).
* **Benchmark Tab Budget:** Control Strip (`36 px`: `Run All`/`Stop`, Preset [`Custom…` modal], Size, `Random | 0-Fill`, `Best | Avg`, `MB/s | MiB/s | IOPS`, `Max Temp`; secondary toggles collapse into `Options` below `1080 px`) → Results Grid (height clamped to `96 px..max(45% viewport height, 96 px)` while reserving telemetry minimum, vertical `ScrollArea`; `20 px` header + `44 px` rows) → **Stacked Plots** (`>= 220 px`, **65% Throughput / 35% Temp**, `6 px` gap):
  * **Merged results rows:** phases are grouped by profile (`short_label`, e.g. Default preset = 4 rows: `SEQ1M Q8T1`, `SEQ1M Q1T1`, `RND4K Q32T1`, `RND4K Q1T1`), with each profile's Read and Write phases merged into one row (`Read` + `Write` bar cells, `IOPS R/W`, `Latency p50/p99`); explicit columns: `Run 32`, `Profile 128`, `Read/Write flex` (min `70` each), `IOPS 92`, `Latency 112`, `8 px` gaps; row click spotlights window on plots.
  * `24 px` pinned monospace crosshair HUD (`partition_point` on `elapsed_ms`).
  * Separate `Line` segments keyed by `(phase_idx, pass_idx, is_warmup)`: timed solid `2.0 px` (+ 10% fill), warmup `1.2 px` at 35% opacity, `Flushing` amber `Polygon` bands (`8%` alpha), phase `VLine`s.
  * Temp floor: `y_min = (min_temp.min(30.0) - 5.0).max(0.0)`, `y_max = max_temp.max(warn_c).max(50.0) + 8.0`. Dashed `Warn`/`Crit`/`Abort` `HLine`s.
  * Synced via `Plot::link_axis` & `Plot::link_cursor` (`ui.scope_id().with("telemetry_x_link")`). Filter `x.is_finite() && y.is_finite()`; min/max decimate > ~2,000 points.
* **S.M.A.R.T. Tab:** 5 KPI hero cards (`88 px`: `HEALTH`, `TEMP`, `WRITTEN / READ`, `POWER-ON TIME`, `ISSUES / ERRORS`; `22 px` mono values) → `Temperature history` sparkline card (`68 px`, warn/crit thresholds) → Filter bar (search `220 px`, `All | Issues Only | Pre-Fail`, right-side `Refresh`, `Copy Diagnostics`, `Hex | Dec`, provenance pill) → sticky `20 px` header + `ScrollArea::show_rows` virtualized table (`36 px` rows, `row_divider`, caution/critical row wash, `PRE-FAIL` outline tag from `attr.is_prefail`, range mini-track, status pill, 1-sentence tooltips from `widgets/smart_help.rs`; columns: `ID 64`, `Attribute flex` min `90`, `Range 80`, `Raw 150`, `Status 96`, `Pre-Fail 80`, `12 px` gaps).

### 7.4 States, Modals, Shortcuts, AccessKit & Snapshots
* **States:** Scanning placeholders · Empty/no mount (`Run All` disabled) · Allocating % (`Stop` active) · Warmup pill + faded curve · `Flushing controller cache…` amber pill · Non-blocking close · Inline dismissible `DiskError` card · `OFFLINE` card.
* **Modals:** Custom Preset (`448 px` content width + `16 px` frame margin; phase-list scroll `max-height 250 px`; live `X / 512 MiB` RAM cap + `core::validate_config` banner) · Settings (`408 px` content width + `16 px` frame margin; units, poll interval, `avoid_waking_standby`, `allow_smartctl_fallback`, `mask_serial_default`, portable path copy).
* **Toasts (2.5 s) & Shortcuts:** `Ctrl+Enter` Run/Stop · `Ctrl+R` Refresh · `Ctrl+1/2` Tabs · `Ctrl+Shift+C` Copy Summary · `Ctrl+E` Export JSON · `Esc` Close modal (never cancels active bench).
* **AccessKit (`egui_mcp`):** Every custom interactive widget attaches `response.widget_info(...)` with deterministic labels (verify exact `0.38` signature on first compile) + `2 px` `border_focus` ring when `has_focus()`.
* **`egui_kittest 0.38` Snapshots (`crates/ui/tests/ui_snapshots.rs`, frozen `Mock`):** `01_bench_idle_dark` (`1220×780`), `02_bench_running_throttle` (`1220×780`), `03_bench_completed_light` (`1220×780`), `04_smart_tab_caution` (`1220×780`), `05_elevation_and_abort_banners` (`1220×780`), `06_custom_modal_validation` (`1220×780`), `07_min_viewport_960x640` (`960×640`).
