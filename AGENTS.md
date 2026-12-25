# ferroDisc (`ferrodisc`) — Agent Rules

* Naming: display/title/README `ferroDisc`; repo, package prefix, and config folder `ferrodisc` (`~/.config/ferrodisc`, `%APPDATA%\ferrodisc`, `~/Library/Application Support/ferrodisc`).
* Read `docs/architecture.md` for `T0.1`–`T2.3` & `T4.1`; read `docs/ui-spec.md` for `T3.1`–`T3.3`.
* Edition 2024, resolver 3, MSRV 1.95.0. Every member `crates/*/Cargo.toml` sets `[lints] workspace = true`.
* Strict DAG: `core` <- `bench`, `smart` <- `cli`, `ui`. `crates/core` has zero OS/FS/UI/channel deps.
* NEVER add `zvariant`, `zbus_names`, `rand`, `rand_xoshiro`, `egui_mcp`, `egui_extras`, or UPX.
* Keep `panic = "unwind"` in release. Every `unsafe` block needs `// SAFETY:`. Avoid `unwrap()`/`expect()` on I/O or SMART bytes.
* Respect all P0 invariants: DMA drain (`mem::forget` >5 s), IOCP `lpOverlapped != null` drain + 64-bit `OffsetHigh`, `NvmeLogQuery` offset 8, `read_cstr_at` bounds, `pid > 0 && pid <= i32::MAX` guard, `size * 512` on Linux, `block_size * Q * T <= 512 MiB`.
* UI rules: `eframe::App::ui`, `Panel::show(ui, ...)`, use `Ui::scope_id().with(...)` (no `Id::new`), non-blocking `pending_close_since`, zero Unicode icons, AccessKit labels on custom widgets, no `pkexec` on Linux.
* Gates after every task: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
* Execute strictly one task ID at a time (`T0.1` → `T4.1`).
