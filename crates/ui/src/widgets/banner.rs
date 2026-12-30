//! Conditional 36 px banners for elevation guidance, errors, and notices.

use crate::state::{BannerState, ElevationBanner, ElevationBannerKind};
use crate::theme::{self, ThemeColors};
use egui::{Align, Color32, FontId, Frame, Layout, Margin, RichText, Ui};

/// Exact height of every conditional banner row in logical pixels.
pub const BANNER_HEIGHT: f32 = crate::theme::BANNER_HEIGHT;

/// Windows `GetDriveTypeW` result for a remote network drive.
pub const DRIVE_REMOTE: u32 = 4;

/// Result flags reported by [`show_banners`] for the current frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BannerOutcome {
    pub any_shown: bool,
    pub relaunch_requested: bool,
    pub elevation_dismissed: bool,
}

/// Render all active conditional 36 px banners at the top of `ui`,
/// applying dismissals and copy actions directly to `banners`.
pub fn show_banners(
    ui: &mut egui::Ui,
    banners: &mut BannerState,
    c: &ThemeColors,
) -> BannerOutcome {
    let mut outcome = BannerOutcome::default();

    if let Some(elevation) = banners.elevation.take() {
        outcome.any_shown = true;
        let mut dismiss = false;
        show_elevation(ui, &elevation, c, &mut outcome, &mut dismiss);
        if dismiss {
            outcome.elevation_dismissed = true;
        } else {
            banners.elevation = Some(elevation);
        }
    }

    if let Some(abort) = banners.thermal_abort.take() {
        outcome.any_shown = true;
        let mut dismiss = false;
        let message = abort.message();
        show_text_banner(
            ui,
            "banner_thermal_abort",
            c,
            &message,
            c.status_critical,
            true,
            &mut dismiss,
        );
        if !dismiss {
            banners.thermal_abort = Some(abort);
        }
    }

    if let Some(error) = banners.disk_error.take() {
        outcome.any_shown = true;
        let mut dismiss = false;
        let message = error.to_string();
        show_text_banner(
            ui,
            "banner_disk_error",
            c,
            &message,
            c.status_critical,
            false,
            &mut dismiss,
        );
        if !dismiss {
            banners.disk_error = Some(error);
        }
    }

    if let Some(warning) = banners.warning.take() {
        outcome.any_shown = true;
        let mut dismiss = false;
        show_text_banner(
            ui,
            "banner_warning",
            c,
            &warning,
            c.status_caution,
            false,
            &mut dismiss,
        );
        if !dismiss {
            banners.warning = Some(warning);
        }
    }

    if let Some(notice) = banners.notice.take() {
        outcome.any_shown = true;
        let mut dismiss = false;
        show_text_banner(
            ui,
            "banner_notice",
            c,
            &notice,
            c.text_secondary,
            false,
            &mut dismiss,
        );
        if !dismiss {
            banners.notice = Some(notice);
        }
    }

    outcome
}

fn show_text_banner(
    ui: &mut Ui,
    id: &'static str,
    c: &ThemeColors,
    message: &str,
    color: Color32,
    strong: bool,
    dismiss: &mut bool,
) {
    banner_panel(ui, id, c, |ui| {
        if ui.small_button("Dismiss").clicked() {
            *dismiss = true;
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            banner_text_row(ui, message, color, strong, None, c);
        });
    });
}

fn show_elevation(
    ui: &mut Ui,
    elevation: &ElevationBanner,
    c: &ThemeColors,
    outcome: &mut BannerOutcome,
    dismiss: &mut bool,
) {
    match elevation.kind {
        ElevationBannerKind::WindowsUac => {
            banner_panel(ui, "banner_elevation", c, |ui| {
                if ui.small_button("Dismiss").clicked() {
                    *dismiss = true;
                }
                if ui.small_button("Run as administrator").clicked() && relaunch_elevated() {
                    outcome.relaunch_requested = true;
                }
                let command = elevation.command.as_deref();
                let copy_clicked = ui.small_button("Copy").clicked();
                if copy_clicked && let Some(command) = command {
                    ui.ctx().copy_text(command.to_string());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    banner_text_row(ui, &elevation.message, c.status_caution, false, command, c);
                });
            });
        }
        ElevationBannerKind::LinuxUdev => {
            const SUDO_COMMAND: &str = "sudo ferrodisc smart";
            banner_panel(ui, "banner_elevation", c, |ui| {
                if ui.small_button("Dismiss").clicked() {
                    *dismiss = true;
                }
                if ui
                    .small_button("Copy sudo")
                    .on_hover_text(SUDO_COMMAND)
                    .clicked()
                {
                    ui.ctx().copy_text(SUDO_COMMAND.to_string());
                }
                let rule = elevation.command.as_deref();
                let rule_clicked = ui.small_button("Copy rule").clicked();
                if rule_clicked && let Some(rule) = rule {
                    ui.ctx().copy_text(rule.to_string());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    banner_text_row(ui, &elevation.message, c.status_caution, false, rule, c);
                });
            });
        }
        ElevationBannerKind::UsbBridgeSmartctl => {
            banner_panel(ui, "banner_elevation", c, |ui| {
                if ui.small_button("Dismiss").clicked() {
                    *dismiss = true;
                }
                let command = elevation.command.as_deref();
                let copy_clicked = ui.small_button("Copy command").clicked();
                if copy_clicked && let Some(command) = command {
                    ui.ctx().copy_text(command.to_string());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    banner_text_row(ui, &elevation.message, c.status_caution, false, command, c);
                });
            });
        }
        ElevationBannerKind::FlatpakSandbox => {
            banner_panel(ui, "banner_elevation", c, |ui| {
                if ui.small_button("Dismiss").clicked() {
                    *dismiss = true;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    banner_text_row(ui, &elevation.message, c.text_secondary, false, None, c);
                });
            });
        }
    }
}

fn banner_panel(
    ui: &mut Ui,
    id: &'static str,
    c: &ThemeColors,
    add_contents: impl FnOnce(&mut Ui),
) {
    let frame = Frame::new()
        .fill(c.bg_card)
        .inner_margin(Margin::symmetric(8, 4));
    egui::Panel::top(id)
        .resizable(false)
        .exact_size(BANNER_HEIGHT)
        .frame(frame)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.with_layout(Layout::right_to_left(Align::Center), add_contents);
        });
}

fn measured_text_width(ui: &Ui, text: &str, font_id: FontId, color: Color32) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_string(), font_id, color)
        .size()
        .x
}

fn banner_text_row(
    ui: &mut Ui,
    message: &str,
    message_color: Color32,
    strong: bool,
    command: Option<&str>,
    c: &ThemeColors,
) {
    let gap = 8.0;
    ui.spacing_mut().item_spacing.x = gap;
    let available = ui.available_width().max(1.0);
    let (message_width, command_width) = match command {
        Some(command) => {
            let usable = (available - gap).max(2.0);
            let message_font = FontId::proportional(theme::FONT_BODY_PX);
            let command_font = FontId::monospace(theme::FONT_UNIT_PX);
            let natural_message = measured_text_width(ui, message, message_font, message_color);
            let natural_command = measured_text_width(ui, command, command_font, c.text_secondary);
            let natural_total = natural_message + gap + natural_command;
            if natural_total <= available {
                let slack = (available - natural_total).max(0.0);
                let command_width = (natural_command + slack.min(0.5)).min(usable);
                let message_width = (available - gap - command_width).max(1.0);
                (message_width, command_width)
            } else {
                // Both texts cannot fit at natural width: keep the monospace command
                // readable at ~60-64% of the row while the message takes the rest.
                let floor = usable * 0.60;
                let ceiling = usable * 0.64;
                let command_width = (natural_command + 1.0).clamp(floor, ceiling);
                let message_width = (usable - command_width).max(1.0);
                (message_width, command_width)
            }
        }
        None => (available, 0.0),
    };
    let mut message_rich = RichText::new(message)
        .size(theme::FONT_BODY_PX)
        .color(message_color);
    if strong {
        message_rich = message_rich.strong();
    }
    ui.allocate_ui_with_layout(
        egui::vec2(message_width, 24.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(egui::Label::new(message_rich).truncate());
        },
    );
    if let Some(command) = command {
        let command_rich = RichText::new(command)
            .size(theme::FONT_UNIT_PX)
            .monospace()
            .color(c.text_secondary);
        ui.allocate_ui_with_layout(
            egui::vec2(command_width, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(command_rich).truncate());
            },
        );
    }
}

/// True when a `ShellExecuteW` HINSTANCE result indicates success (> 32).
pub fn shell_execute_succeeded(result: isize) -> bool {
    result > 32
}

/// True when a `GetDriveTypeW` result equals `DRIVE_REMOTE`.
pub fn is_remote_drive_type(drive_type: u32) -> bool {
    drive_type == DRIVE_REMOTE
}

/// Human-readable warning for remote/network drives.
pub fn remote_drive_warning() -> &'static str {
    "Network drive detected; results reflect network speed instead of local disk performance."
}

/// Relaunch ferroDisc elevated via ShellExecuteW("runas", ..., SW_SHOWNORMAL).
/// Returns true only when ShellExecuteW returns > 32. Non-Windows returns false.
#[cfg(windows)]
pub fn relaunch_elevated() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let Ok(exe_path) = std::env::current_exe() else {
        return false;
    };
    let wide_operation: Vec<u16> = "runas\0".encode_utf16().collect();
    let mut wide_exe: Vec<u16> = exe_path.as_os_str().encode_wide().collect();
    wide_exe.push(0);

    // SAFETY: Both UTF-16 buffers are NUL-terminated and outlive the call, null pointers are
    // passed for the unused parameters and directory, and ShellExecuteW does not retain them.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(wide_operation.as_ptr()),
            PCWSTR(wide_exe.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    shell_execute_succeeded(result.0 as isize)
}

/// Relaunch ferroDisc elevated via ShellExecuteW("runas", ..., SW_SHOWNORMAL).
/// Returns true only when ShellExecuteW returns > 32. Non-Windows returns false.
#[cfg(not(windows))]
pub fn relaunch_elevated() -> bool {
    false
}

/// True when `path` is on a Windows remote drive (GetDriveTypeW == DRIVE_REMOTE).
/// Non-Windows returns false.
#[cfg(windows)]
pub fn path_is_remote(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Component;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::PCWSTR;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let mut root: Vec<u16> = prefix.as_os_str().encode_wide().collect();
    if root.last().copied() != Some(u16::from(b'\\')) {
        root.push(u16::from(b'\\'));
    }
    root.push(0);

    // SAFETY: `root` is a NUL-terminated UTF-16 buffer that stays alive for the duration of
    // the GetDriveTypeW call.
    let drive_type = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
    is_remote_drive_type(drive_type)
}

/// True when `path` is on a Windows remote drive (GetDriveTypeW == DRIVE_REMOTE).
/// Non-Windows returns false.
#[cfg(not(windows))]
pub fn path_is_remote(path: &std::path::Path) -> bool {
    let _ = path;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_execute_success_threshold_is_above_32() {
        assert!(!shell_execute_succeeded(0));
        assert!(!shell_execute_succeeded(32));
        assert!(shell_execute_succeeded(33));
        assert!(shell_execute_succeeded(42));
    }

    #[test]
    fn remote_drive_type_matches_drive_remote() {
        assert_eq!(DRIVE_REMOTE, 4);
        assert!(is_remote_drive_type(DRIVE_REMOTE));
        assert!(!is_remote_drive_type(0));
        assert!(!is_remote_drive_type(2));
        assert!(!is_remote_drive_type(3));
        assert!(!is_remote_drive_type(5));
    }

    #[test]
    fn remote_drive_warning_is_non_empty_ascii() {
        let warning = remote_drive_warning();
        assert!(!warning.trim().is_empty());
        assert!(warning.is_ascii());
    }

    #[test]
    fn banner_height_matches_theme() {
        assert_eq!(BANNER_HEIGHT, 36.0);
    }

    #[test]
    fn banner_outcome_defaults_to_inactive() {
        let outcome = BannerOutcome::default();
        assert!(!outcome.any_shown);
        assert!(!outcome.relaunch_requested);
        assert!(!outcome.elevation_dismissed);
    }

    #[test]
    fn linux_udev_banner_uses_safe_rule_copy() {
        let banner = ElevationBanner::linux_udev();
        let command = banner.command.as_deref().unwrap_or("");
        assert!(!command.contains("chmod"));
        assert!(command.contains("GROUP=\"disk\""));
        assert!(command.contains("MODE=\"0660\""));
        assert!(!banner.message.contains("chmod"));
        assert!(banner.message.is_ascii());
        assert!(command.is_ascii());
        assert_eq!(
            banner.message,
            "S.M.A.R.T. needs read access; add a udev rule or run:"
        );
    }

    #[test]
    fn flatpak_sandbox_banner_is_informational_without_command() {
        let banner = ElevationBanner::flatpak_sandbox();
        assert_eq!(banner.kind, ElevationBannerKind::FlatpakSandbox);
        assert!(banner.command.is_none());
        assert!(banner.message.contains("Flatpak sandbox"));
        assert!(banner.message.contains("hwmon"));
        assert!(banner.message.contains("UDisks2"));
        assert!(banner.message.is_ascii());
        assert!(!banner.message.contains("sudo"));
    }

    #[test]
    fn thermal_abort_banner_formats_elapsed_time_in_seconds() {
        let notice = crate::state::ThermalAbortNotice {
            temp_celsius: 82.0,
            threshold_celsius: 80.0,
            elapsed_ms: 42_300,
        };
        let message = notice.message();
        assert_eq!(
            message,
            "Thermal abort: 82 °C reached threshold 80 °C at 42.3 s"
        );
        assert!(!message.contains("ms"));
        assert!(message.contains("°C"));
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_path_is_remote_is_false() {
        assert!(!path_is_remote(std::path::Path::new("C:\\")));
        assert!(!path_is_remote(std::path::Path::new("/mnt/data")));
    }
}
