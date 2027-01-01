//! Linux sandbox detection helpers.

use std::sync::OnceLock;

static FLATPAK_DETECTED: OnceLock<bool> = OnceLock::new();

/// True when running inside a Flatpak sandbox on Linux.
///
/// Non-Linux targets always return `false`, leaving their behavior untouched.
/// Detection is cached once so UI frames never perform filesystem I/O.
pub fn is_flatpak() -> bool {
    *FLATPAK_DETECTED.get_or_init(detect_flatpak)
}

fn detect_flatpak() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let flatpak_id = std::env::var("FLATPAK_ID").ok();
    let flatpak_info_exists = std::path::Path::new("/.flatpak-info").exists();
    is_flatpak_with(flatpak_id.as_deref(), flatpak_info_exists)
}

/// Pure Flatpak detection helper, parameterized for unit tests.
pub(crate) fn is_flatpak_with(flatpak_id: Option<&str>, flatpak_info_exists: bool) -> bool {
    flatpak_info_exists || flatpak_id.is_some_and(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatpak_detection_helper_handles_id_and_info_file() {
        assert!(!is_flatpak_with(None, false));
        assert!(!is_flatpak_with(Some(""), false));
        assert!(is_flatpak_with(
            Some("io.github.JasonXiao127.FerroDisc"),
            false
        ));
        assert!(is_flatpak_with(None, true));
        assert!(is_flatpak_with(Some(""), true));
        assert!(is_flatpak_with(
            Some("io.github.JasonXiao127.FerroDisc"),
            true
        ));
    }
}
