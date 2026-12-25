//! Font installation for the desktop UI.
//!
//! `bundled-fonts` is intentionally off by default. Optional `Inter` and `JetBrains Mono` assets
//! are documented in `crates/ui/assets/fonts/README.md`; until real TTFs are bundled, egui's
//! `default_fonts` fallbacks remain active.

use egui::{FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

/// Name of the proportional UI font inserted when bundled assets are present.
pub const UI_FONT_NAME: &str = "Inter";
/// Exact asset filename expected for [`UI_FONT_NAME`] under `crates/ui/assets/fonts/`.
pub const UI_FONT_FILE: &str = "Inter-Regular.ttf";
/// Name of the monospace numeric font inserted when bundled assets are present.
pub const MONO_FONT_NAME: &str = "JetBrains Mono";
/// Exact asset filename expected for [`MONO_FONT_NAME`] under `crates/ui/assets/fonts/`.
pub const MONO_FONT_FILE: &str = "JetBrainsMono-Regular.ttf";

/// Bundled font asset slots used under `bundled-fonts`.
#[cfg(feature = "bundled-fonts")]
mod bundled {
    /// Real `Inter` TTF bytes (`Inter-Regular.ttf`), or `None` until assets are bundled.
    pub const INTER: Option<&'static [u8]> = None;
    /// Real `JetBrains Mono` TTF bytes (`JetBrainsMono-Regular.ttf`), or `None` until assets are
    /// bundled.
    pub const JETBRAINS_MONO: Option<&'static [u8]> = None;
}

/// Install the configured font definitions on an egui context.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(build_font_definitions());
}

/// Build font definitions: default fallbacks, optionally preceded by bundled Inter / JetBrains Mono.
pub fn build_font_definitions() -> FontDefinitions {
    #[cfg(feature = "bundled-fonts")]
    {
        build_font_definitions_with(bundled::INTER, bundled::JETBRAINS_MONO)
    }
    #[cfg(not(feature = "bundled-fonts"))]
    {
        FontDefinitions::default()
    }
}

/// Insert optional bundled fonts at index `0`, keeping all default fallbacks behind them.
pub fn build_font_definitions_with(
    inter: Option<&'static [u8]>,
    jetbrains_mono: Option<&'static [u8]>,
) -> FontDefinitions {
    let mut definitions = FontDefinitions::default();

    if let Some(bytes) = inter {
        definitions.font_data.insert(
            UI_FONT_NAME.to_string(),
            Arc::new(FontData::from_static(bytes)),
        );
        match definitions.families.get_mut(&FontFamily::Proportional) {
            Some(family) => family.insert(0, UI_FONT_NAME.to_string()),
            None => {
                definitions
                    .families
                    .insert(FontFamily::Proportional, vec![UI_FONT_NAME.to_string()]);
            }
        }
    }

    if let Some(bytes) = jetbrains_mono {
        definitions.font_data.insert(
            MONO_FONT_NAME.to_string(),
            Arc::new(FontData::from_static(bytes)),
        );
        match definitions.families.get_mut(&FontFamily::Monospace) {
            Some(family) => family.insert(0, MONO_FONT_NAME.to_string()),
            None => {
                definitions
                    .families
                    .insert(FontFamily::Monospace, vec![MONO_FONT_NAME.to_string()]);
            }
        }
    }

    definitions
}

/// Proportional font id at the given logical size.
pub fn ui_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Monospace font id at the given logical size.
pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_definitions_keep_egui_fallbacks() {
        let definitions = build_font_definitions_with(None, None);
        assert!(definitions.font_data.contains_key("Hack"));
        assert!(definitions.font_data.contains_key("Ubuntu-Light"));
        assert!(
            definitions
                .families
                .get(&FontFamily::Proportional)
                .is_some_and(|family| !family.is_empty())
        );
        assert!(
            definitions
                .families
                .get(&FontFamily::Monospace)
                .is_some_and(|family| !family.is_empty())
        );
        assert!(!definitions.font_data.contains_key(UI_FONT_NAME));
        assert!(!definitions.font_data.contains_key(MONO_FONT_NAME));
    }

    #[test]
    fn bundled_fonts_are_inserted_at_index_zero_with_fallbacks_preserved() {
        let baseline = FontDefinitions::default();
        let default_prop = baseline
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let default_mono = baseline
            .families
            .get(&FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();

        let definitions = build_font_definitions_with(Some(b"inter-bytes"), Some(b"mono-bytes"));
        assert!(definitions.font_data.contains_key(UI_FONT_NAME));
        assert!(definitions.font_data.contains_key(MONO_FONT_NAME));

        let props = definitions
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        assert_eq!(props.first().map(String::as_str), Some(UI_FONT_NAME));
        assert_eq!(&props[1..], default_prop.as_slice());

        let mono = definitions
            .families
            .get(&FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();
        assert_eq!(mono.first().map(String::as_str), Some(MONO_FONT_NAME));
        assert_eq!(&mono[1..], default_mono.as_slice());
    }

    #[test]
    fn font_ids_use_expected_families() {
        assert_eq!(ui_font(12.5).size, 12.5);
        assert_eq!(ui_font(12.5).family, FontFamily::Proportional);
        assert_eq!(mono_font(11.0).family, FontFamily::Monospace);
    }
}
