//! Portable, atomic settings persistence and S.M.A.R.T. read-option derivation.
//!
//! All filesystem access happens off the UI thread (worker/settings commands); this module only
//! exposes pure path helpers plus synchronous load/save helpers for the worker.

use crate::state::SpeedUnit;
use crate::theme::ThemeMode;
use ferrodisc_core::SmartReadOptions;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Settings filename used for both portable and config-directory locations.
pub const SETTINGS_FILE_NAME: &str = "settings.json";
/// Prefix for unique PID-scoped temporary files used for atomic write-then-rename persistence.
pub const SETTINGS_TEMP_FILE_NAME: &str = ".settings.tmp";
const SETTINGS_PROBE_FILE_PREFIX: &str = ".settings.probe";
static SETTINGS_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn next_temp_sequence() -> u64 {
    SETTINGS_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

fn settings_temp_file_name() -> String {
    format!(
        "{SETTINGS_TEMP_FILE_NAME}.{}.{}",
        std::process::id(),
        next_temp_sequence()
    )
}

fn settings_probe_file_name() -> String {
    format!(
        "{SETTINGS_PROBE_FILE_PREFIX}.{}.{}",
        std::process::id(),
        next_temp_sequence()
    )
}

pub const MIN_POLL_INTERVAL_MS: u64 = 250;
pub const MAX_POLL_INTERVAL_MS: u64 = 10_000;
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 1_000;

/// Persisted user preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub speed_unit: SpeedUnit,
    pub poll_interval_ms: u64,
    pub avoid_waking_standby: bool,
    pub allow_smartctl_fallback: bool,
    pub mask_serial_default: bool,
    pub theme: ThemeMode,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            speed_unit: SpeedUnit::MbS,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            avoid_waking_standby: true,
            allow_smartctl_fallback: true,
            mask_serial_default: true,
            theme: ThemeMode::Dark,
        }
    }
}

impl UserSettings {
    /// Clamp persisted values into supported ranges.
    pub fn sanitized(mut self) -> Self {
        self.poll_interval_ms = self
            .poll_interval_ms
            .clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);
        self
    }

    /// Full S.M.A.R.T. read options for explicit refreshes and `smart_before`/`smart_after`.
    pub fn smart_read_options(&self) -> SmartReadOptions {
        SmartReadOptions {
            fast_temp_only: false,
            avoid_waking_standby: self.avoid_waking_standby,
            allow_smartctl_fallback: self.allow_smartctl_fallback,
        }
    }

    /// Hot-path thermal polling options: temperature only, never spawning smartctl.
    pub fn thermal_read_options(&self) -> SmartReadOptions {
        SmartReadOptions {
            fast_temp_only: true,
            avoid_waking_standby: self.avoid_waking_standby,
            allow_smartctl_fallback: false,
        }
    }
}

/// Resolved settings file location.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    /// Probe the executable directory for portability, otherwise use the OS config fallback.
    ///
    /// Flatpak sandboxes skip the portable probe and write to the host config path instead.
    pub fn resolve() -> Self {
        Self::resolve_with(crate::sandbox::is_flatpak())
    }

    fn resolve_with(skip_portable: bool) -> Self {
        if !skip_portable && let Some(dir) = portable_settings_dir() {
            return Self {
                path: dir.join(SETTINGS_FILE_NAME),
            };
        }
        Self {
            path: fallback_settings_path(),
        }
    }

    /// Use an explicit path (tests and imports).
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load settings; missing or corrupt JSON yields defaults.
    pub fn load(&self) -> (UserSettings, PathBuf) {
        let settings = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str::<UserSettings>(&text).ok())
            .map(UserSettings::sanitized)
            .unwrap_or_default();
        (settings, self.path.clone())
    }

    /// Atomically write settings via a unique PID-scoped temp file and rename in the same directory.
    pub fn save(&self, settings: &UserSettings) -> Result<PathBuf, String> {
        let settings = settings.clone().sanitized();
        let parent = self
            .path
            .parent()
            .ok_or_else(|| format!("settings path has no parent: {}", self.path.display()))?;
        std::fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create settings directory {}: {err}",
                parent.display()
            )
        })?;
        let temp_path = parent.join(settings_temp_file_name());
        let json = serde_json::to_string_pretty(&settings)
            .map_err(|err| format!("failed to serialize settings: {err}"))?;
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|err| format!("failed to create {}: {err}", temp_path.display()))?;
            file.write_all(json.as_bytes())
                .map_err(|err| format!("failed to write {}: {err}", temp_path.display()))?;
            file.sync_all()
                .map_err(|err| format!("failed to sync {}: {err}", temp_path.display()))?;
        }
        if let Err(err) = std::fs::rename(&temp_path, &self.path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!(
                "failed to rename {} to {}: {err}",
                temp_path.display(),
                self.path.display()
            ));
        }
        Ok(self.path.clone())
    }
}

/// Resolve the fallback path for the host OS using current environment variables.
pub fn fallback_settings_path() -> PathBuf {
    fallback_path_from(std::env::consts::OS, |key| std::env::var(key).ok())
}

/// Pure fallback path resolver, parameterized by OS name and environment lookup.
pub fn fallback_path_from(os: &str, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let get = |key: &str| env(key).filter(|value| !value.is_empty());
    let base = match os {
        "windows" => get("APPDATA").map(PathBuf::from),
        "macos" => get("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
        }),
        _ => get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| get("HOME").map(|home| PathBuf::from(home).join(".config"))),
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("ferrodisc")
        .join(SETTINGS_FILE_NAME)
}

fn portable_settings_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    probe_writable_dir(&dir)
}

fn probe_writable_dir(dir: &Path) -> Option<PathBuf> {
    for _ in 0..8 {
        let probe = dir.join(settings_probe_file_name());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(file) => {
                drop(file);
                let _ = std::fs::remove_file(&probe);
                return Some(dir.to_path_buf());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "ferrodisc-settings-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn fallback_paths_match_platform_layouts() {
        let windows = fallback_path_from("windows", |key| {
            (key == "APPDATA").then(|| r"C:\Users\alice\AppData\Roaming".to_string())
        });
        assert_eq!(
            windows,
            PathBuf::from(r"C:\Users\alice\AppData\Roaming")
                .join("ferrodisc")
                .join("settings.json")
        );

        let macos = fallback_path_from("macos", |key| {
            (key == "HOME").then(|| "/Users/alice".to_string())
        });
        assert_eq!(
            macos,
            PathBuf::from("/Users/alice")
                .join("Library")
                .join("Application Support")
                .join("ferrodisc")
                .join("settings.json")
        );

        let linux_xdg = fallback_path_from("linux", |key| match key {
            "XDG_CONFIG_HOME" => Some("/home/alice/custom-config".to_string()),
            "HOME" => Some("/home/alice".to_string()),
            _ => None,
        });
        assert_eq!(
            linux_xdg,
            PathBuf::from("/home/alice/custom-config")
                .join("ferrodisc")
                .join("settings.json")
        );

        let linux_home = fallback_path_from("linux", |key| {
            (key == "HOME").then(|| "/home/alice".to_string())
        });
        assert_eq!(
            linux_home,
            PathBuf::from("/home/alice")
                .join(".config")
                .join("ferrodisc")
                .join("settings.json")
        );
    }

    #[test]
    fn save_load_roundtrip_is_atomic_and_sanitizes() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("roundtrip");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(SETTINGS_FILE_NAME);
        let store = SettingsStore::with_path(&path);
        let settings = UserSettings {
            speed_unit: SpeedUnit::MiBs,
            poll_interval_ms: 5,
            avoid_waking_standby: false,
            allow_smartctl_fallback: false,
            mask_serial_default: false,
            theme: ThemeMode::Light,
        };
        let saved = store.save(&settings)?;
        assert_eq!(saved, path);
        assert!(path.is_file());
        assert!(!dir.join(SETTINGS_TEMP_FILE_NAME).exists());

        let (loaded, loaded_path) = store.load();
        assert_eq!(loaded_path, path);
        assert_eq!(loaded.poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(loaded.speed_unit, SpeedUnit::MiBs);
        assert_eq!(loaded.theme, ThemeMode::Light);
        assert!(!loaded.avoid_waking_standby);
        assert!(!loaded.allow_smartctl_fallback);
        assert!(!loaded.mask_serial_default);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn corrupt_or_missing_settings_fall_back_to_defaults() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir)?;
        let store = SettingsStore::with_path(dir.join(SETTINGS_FILE_NAME));
        let (missing, _) = store.load();
        assert_eq!(missing, UserSettings::default());

        std::fs::write(store.path(), "{ not valid json")?;
        let (corrupt, _) = store.load();
        assert_eq!(corrupt, UserSettings::default());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn read_options_derive_directly_from_user_settings() {
        let settings = UserSettings {
            avoid_waking_standby: true,
            allow_smartctl_fallback: false,
            ..UserSettings::default()
        };
        let full = settings.smart_read_options();
        assert!(!full.fast_temp_only);
        assert!(full.avoid_waking_standby);
        assert!(!full.allow_smartctl_fallback);

        let hot = settings.thermal_read_options();
        assert!(hot.fast_temp_only);
        assert!(hot.avoid_waking_standby);
        assert!(!hot.allow_smartctl_fallback);

        let defaults = UserSettings::default();
        assert_eq!(defaults.speed_unit, SpeedUnit::MbS);
        assert_eq!(defaults.poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);
        assert!(defaults.avoid_waking_standby);
        assert!(defaults.allow_smartctl_fallback);
        assert!(defaults.mask_serial_default);
        assert_eq!(defaults.theme, ThemeMode::Dark);
    }

    #[test]
    fn flatpak_settings_skip_portable_probe_and_use_fallback() {
        let fallback = fallback_settings_path();
        assert_eq!(SettingsStore::resolve_with(true).path(), fallback.as_path());

        let expected_probe = portable_settings_dir()
            .map(|dir| dir.join(SETTINGS_FILE_NAME))
            .unwrap_or_else(|| fallback.clone());
        assert_eq!(
            SettingsStore::resolve_with(false).path(),
            expected_probe.as_path()
        );

        let resolved = SettingsStore::resolve();
        if crate::sandbox::is_flatpak() {
            assert_eq!(resolved.path(), fallback.as_path());
        } else {
            assert_eq!(resolved.path(), expected_probe.as_path());
        }
    }

    #[test]
    fn temp_and_probe_names_are_unique_and_preserve_other_temp_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("unique-temp");
        std::fs::create_dir_all(&dir)?;
        let fixed_temp = dir.join(SETTINGS_TEMP_FILE_NAME);
        std::fs::write(&fixed_temp, "other writer")?;

        assert_eq!(probe_writable_dir(&dir), Some(dir.clone()));
        assert_eq!(std::fs::read_to_string(&fixed_temp)?, "other writer");
        let probe_leftovers = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(SETTINGS_PROBE_FILE_PREFIX)
            });
        assert!(!probe_leftovers);

        let store = SettingsStore::with_path(dir.join(SETTINGS_FILE_NAME));
        let _ = store.save(&UserSettings::default())?;
        assert_eq!(std::fs::read_to_string(&fixed_temp)?, "other writer");
        let temp_prefix = format!("{SETTINGS_TEMP_FILE_NAME}.");
        let temp_leftovers = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&temp_prefix)
            });
        assert!(!temp_leftovers);

        let first = settings_temp_file_name();
        let second = settings_temp_file_name();
        assert_ne!(first, second);
        assert!(first.starts_with(&temp_prefix));
        assert!(first.contains(&std::process::id().to_string()));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
