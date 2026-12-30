# ferroDisc Flatpak

Flatpak manifest and metadata for `io.github.JasonXiao127.FerroDisc`, targeting Bazzite and other Flatpak-based Linux distributions.

## Files

| File | Purpose |
| --- | --- |
| `io.github.JasonXiao127.FerroDisc.yml` | Flatpak manifest (`org.freedesktop.Platform` / `Sdk` 25.08, `rust-stable` SDK extension) |
| `io.github.JasonXiao127.FerroDisc.desktop` | XDG desktop entry |
| `io.github.JasonXiao127.FerroDisc.metainfo.xml` | AppStream metainfo |
| `icons/io.github.JasonXiao127.FerroDisc.svg` | 64x64 scalable app icon (procedural design from `crates/ui/src/icon.rs`) |
| `cargo-sources.json` | **Generated** offline Cargo dependency sources (not committed; see below) |

## What works in the sandbox

- Desktop GUI (`ferrodisc-ui`) and CLI (`ferrodisc`).
- Direct-I/O benchmarking on directories allowed by `finish-args` (`--filesystem=host` by default), writing a temporary file in the chosen target directory.
- `hwmon` temperature telemetry and cached UDisks2 disk properties via `--system-talk-name=org.freedesktop.UDisks2`.
- Settings stored under `$XDG_CONFIG_HOME/ferrodisc` (`~/.var/app/io.github.JasonXiao127.FerroDisc/config/ferrodisc`); the portable executable-adjacent probe is skipped inside Flatpak.

## Sandbox limits

- Direct NVMe/SATA pass-through (raw `/dev` ioctls) and invoking `smartctl` are unavailable inside the Flatpak sandbox.
- Telemetry is therefore limited to `hwmon` sensors and cached UDisks2 properties; the GUI shows a Flatpak sandbox banner when S.M.A.R.T. telemetry is degraded.

## Permissions rationale

- `--filesystem=host`: required for direct `O_DIRECT` benchmarking on real mount paths, including `/run/media/$USER/...` and `/var/mnt/...` on Bazzite.
- A stricter alternative is `--filesystem=home` (benchmarking restricted to files under `$HOME`); add explicit `--filesystem=/run/media/$USER` or `--filesystem=/var/mnt` entries if you need those mounts.
- No network access is requested.

## Runtime pinning

The manifest pins `runtime-version: '25.08'` (with `org.freedesktop.Sdk.Extension.rust-stable` on the same branch). Freedesktop SDK 25.08.12+ provides Rust 1.95.0+ (the workspace MSRV); bump `runtime-version` if a newer Freedesktop branch is needed. If your installed runtime/SDK differs, update `runtime-version` in the manifest or install the matching branches.

```sh
flatpak install --user flathub \
  org.freedesktop.Platform//25.08 \
  org.freedesktop.Sdk//25.08 \
  org.freedesktop.Sdk.Extension.rust-stable//25.08
```

## Generate `cargo-sources.json`

The manifest consumes `flatpak/cargo-sources.json` (generated from `Cargo.lock` by `flatpak-cargo-generator`) for offline dependency builds. It is intentionally not committed here because the generator was not available in the authoring environment; generate it from the repository root before building:

Using the host script `flatpak-cargo-generator.py` from [flatpak-builder-tools](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo), checked out at `flatpak/flatpak-builder-tools/cargo` (Python 3.9+ with `aiohttp`, `PyYAML`, `tomlkit`):

```sh
python3 flatpak-cargo-generator.py Cargo.lock -o flatpak/cargo-sources.json
```

The generated file is referenced as `cargo-sources.json` relative to the manifest directory; commit it alongside the manifest for reproducible builds.

In CI, `.github/workflows/release.yml` generates `flatpak/cargo-sources.json` from `Cargo.lock` and builds `ferrodisc-linux-x86_64.flatpak` automatically during release runs.

## Build and install locally on Bazzite

Build with the `org.flatpak.Builder` Flatpak from Flathub; do **not** layer build tools with `rpm-ostree`.

```sh
flatpak remote-add --if-not-exists --user flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user -y flathub org.flatpak.Builder

# From the repository root, after generating flatpak/cargo-sources.json
flatpak run --command=flatpak-builder org.flatpak.Builder --user --install --force-clean build-dir flatpak/io.github.JasonXiao127.FerroDisc.yml
```

The manifest's local source uses `type: dir` with `path: ..`, which flatpak-builder resolves relative to the manifest directory (`flatpak/`), i.e. the repository root. Build artifacts (`builddir`, `repo`, `dist`, `flatpak-repo`, `target`, etc.) are skipped by the manifest.

## Run GUI and CLI

```sh
# Desktop GUI (or launch from your app menu)
flatpak run io.github.JasonXiao127.FerroDisc

# Headless CLI
flatpak run --command=ferrodisc io.github.JasonXiao127.FerroDisc list --json
flatpak run --command=ferrodisc io.github.JasonXiao127.FerroDisc bench ~/bench --preset default --size 1G --json -
```

## Validate metadata (optional)

Run if the tools are installed on your system:

```sh
desktop-file-validate flatpak/io.github.JasonXiao127.FerroDisc.desktop
appstreamcli validate --no-net flatpak/io.github.JasonXiao127.FerroDisc.metainfo.xml
python3 -c 'import xml.etree.ElementTree as ET; ET.parse("flatpak/io.github.JasonXiao127.FerroDisc.metainfo.xml"); ET.parse("flatpak/icons/io.github.JasonXiao127.FerroDisc.svg")'
```
