# Bundled UI Fonts

`ferroDisc` ships with egui's `default_fonts` fallbacks enabled by default. The optional
`bundled-fonts` Cargo feature instead prepends real `Inter` (proportional UI) and
`JetBrains Mono` (numbers, hex, serials) fonts at index `0` of their respective font families,
leaving the default fallbacks behind them for broad Unicode coverage.

The font binaries are **not committed** to this repository. Do not add placeholder or dummy
`.ttf` files. Obtain the real fonts, add them to this directory, and keep each project's
`OFL.txt` license beside them **before** enabling `--features bundled-fonts`.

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

## Enabling

Keep `bundled-fonts` off for normal builds. After placing the real font files and their
`OFL.txt` licenses here, the feature can be enabled explicitly:

```sh
cargo run -p ferrodisc-ui --features bundled-fonts
```

If the bundled font asset slots in `crates/ui/src/fonts.rs` are still `None`, the app falls
back cleanly to egui's `default_fonts`; never replace the real assets with fake or truncated
TTF data.
