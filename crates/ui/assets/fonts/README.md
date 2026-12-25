# Bundled UI Fonts

`ferroDisc` ships with egui's `default_fonts` fallbacks enabled as well. The
`bundled-fonts` Cargo feature (on by default) prepends real `Inter` (proportional UI) and
`JetBrains Mono` (numbers, hex, serials) fonts at index `0` of their respective font families,
leaving the default fallbacks behind them for broad Unicode coverage.

The font binaries and their `Inter-OFL.txt` / `JetBrainsMono-OFL.txt` licenses are committed in
this directory. Build with `--no-default-features` to disable `bundled-fonts` and use egui's
`default_fonts` alone; never replace the real assets with placeholder or truncated TTF data.

## Expected Filenames

`crates/ui/src/fonts.rs` defines the expected asset filenames verbatim:

| Font | `fonts.rs` constant | Exact filename in this directory |
| --- | --- | --- |
| Inter (UI) | `UI_FONT_FILE` (`"Inter-Regular.ttf"`) | `Inter-Regular.ttf` |
| JetBrains Mono (mono) | `MONO_FONT_FILE` (`"JetBrainsMono-Regular.ttf"`) | `JetBrainsMono-Regular.ttf` |

## Where to Download

- **Inter** (SIL Open Font License 1.1):
  - Releases: <https://github.com/rsms/inter/releases> (use `Inter-Regular.ttf`, located
    under `extras/ttf/` in the release archive)
  - Project site: <https://rsms.me/inter/>
- **JetBrains Mono** (SIL Open Font License 1.1):
  - Releases: <https://github.com/JetBrains/JetBrainsMono/releases> (use
    `JetBrainsMono-Regular.ttf`, located under `fonts/ttf/` in the release archive)
  - Project site: <https://www.jetbrains.com/lp/mono/>

## Required Layout and Licenses

Before enabling `--features bundled-fonts`, this directory must contain both fonts together with
their `OFL.txt` license files from the respective upstream projects (renamed copies may be used
so the two licenses do not collide):

```text
crates/ui/assets/fonts/
├── README.md
├── Inter-Regular.ttf
├── Inter-OFL.txt            # copy of Inter's OFL.txt
├── JetBrainsMono-Regular.ttf
└── JetBrainsMono-OFL.txt    # copy of JetBrains Mono's OFL.txt
```

## Enabling and Disabling

Bundled fonts are enabled by default for normal builds:

```sh
cargo run -p ferrodisc-ui
```

To opt out and fall back to egui's `default_fonts` alone:

```sh
cargo run -p ferrodisc-ui --no-default-features
```

If the bundled font asset slots in `crates/ui/src/fonts.rs` are built without the feature, the
app falls back cleanly to egui's `default_fonts`; never replace the real assets with fake or
truncated TTF data.
