//! T3.3 frozen `Mock` snapshots plus deterministic AccessKit and layout checks.

use egui::accesskit::Toggled;
use egui::{Pos2, Rect, Role, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ferrodisc_ui::state::{ModalState, Tab};
use ferrodisc_ui::{App, MockScenario, theme};
use std::sync::{Mutex, MutexGuard};

static SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());

const DRIVE_MODELS: [&str; 4] = [
    "Samsung SSD 990 PRO 2TB",
    "WD_BLACK SN850X 2TB",
    "ST4000VN006-3CW104",
    "SanDisk Ultra USB 3.0",
];

struct BenchmarkExpectations<'a> {
    preset: &'a str,
    size_label: &'a str,
    status: &'a str,
    ticks: &'a str,
    highlight: Option<&'a str>,
    rows: usize,
    selected_row: Option<usize>,
}

fn snapshot_lock() -> MutexGuard<'static, ()> {
    match SNAPSHOT_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn viewport_size(scenario: MockScenario) -> Vec2 {
    if matches!(scenario, MockScenario::MinViewport) {
        Vec2::new(theme::MIN_WINDOW_WIDTH, theme::MIN_WINDOW_HEIGHT)
    } else {
        Vec2::new(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT)
    }
}

fn viewport_rect(scenario: MockScenario) -> Rect {
    Rect::from_min_size(Pos2::ZERO, viewport_size(scenario))
}

fn harness_for(scenario: MockScenario) -> Harness<'static, App> {
    let mut harness = Harness::builder()
        .with_size(viewport_size(scenario))
        .build_eframe(move |cc| App::mock(cc, scenario));
    harness.run();
    harness
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    let tolerance = 1.0;
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: expected {expected:.1} (+/-{tolerance}), got {actual:.1}"
    );
}

fn assert_rect_inside(rect: Rect, viewport: Rect, what: &str) {
    let eps = 1.0;
    assert!(
        rect.min.x >= viewport.min.x - eps
            && rect.min.y >= viewport.min.y - eps
            && rect.max.x <= viewport.max.x + eps
            && rect.max.y <= viewport.max.y + eps,
        "{what}: rect {rect:?} is outside viewport {viewport:?}"
    );
}

fn assert_rect_within(rect: Rect, container: Rect, what: &str) {
    let eps = 1.0;
    assert!(
        rect.min.x >= container.min.x - eps
            && rect.min.y >= container.min.y - eps
            && rect.max.x <= container.max.x + eps
            && rect.max.y <= container.max.y + eps,
        "{what}: rect {rect:?} is outside {container:?}"
    );
}

fn assert_vertical_band(rect: Rect, top: f32, bottom: f32, what: &str) {
    let eps = 1.0;
    assert!(
        rect.min.y >= top - eps && rect.max.y <= bottom + eps,
        "{what}: rect {rect:?} is outside vertical band {top}..{bottom}"
    );
}

fn rect_of_role_label<'a>(harness: &'a Harness<'static, App>, role: Role, label: &'a str) -> Rect {
    harness.get_by_role_and_label(role, label).rect()
}

fn rect_inside<'a>(
    harness: &'a Harness<'static, App>,
    role: Role,
    label: &'a str,
    viewport: Rect,
) -> Rect {
    let rect = rect_of_role_label(harness, role, label);
    assert_rect_inside(rect, viewport, label);
    rect
}

fn toggled_of<'a>(
    harness: &'a Harness<'static, App>,
    role: Role,
    label: &'a str,
) -> Option<Toggled> {
    harness
        .get_by_role_and_label(role, label)
        .accesskit_node()
        .toggled()
}

fn assert_toggled<'a>(
    harness: &'a Harness<'static, App>,
    role: Role,
    label: &'a str,
    expected: bool,
) {
    let wanted = if expected {
        Toggled::True
    } else {
        Toggled::False
    };
    assert_eq!(
        toggled_of(harness, role, label),
        Some(wanted),
        "toggled state for {label}"
    );
}

fn label_count<'a>(harness: &'a Harness<'static, App>, label: &'a str) -> usize {
    harness.query_all_by_label(label).count()
}

fn assert_any_label_inside(harness: &Harness<'static, App>, label: &str, viewport: Rect) {
    let mut found = false;
    for node in harness.query_all_by_label(label) {
        found = true;
        assert_rect_inside(node.rect(), viewport, label);
    }
    assert!(found, "label not found: {label}");
}

fn label_contains_count<'a>(harness: &'a Harness<'static, App>, needle: &'a str) -> usize {
    harness.query_all_by_label_contains(needle).count()
}

fn selected_drive_index(scenario: MockScenario) -> usize {
    if matches!(scenario, MockScenario::SmartCaution) {
        2
    } else {
        0
    }
}

fn assert_chrome(harness: &Harness<'static, App>, scenario: MockScenario) {
    let viewport = viewport_rect(scenario);
    let content = harness.ctx.content_rect();
    assert_close(content.width(), viewport.width(), "content width");
    assert_close(content.height(), viewport.height(), "content height");

    let state = harness.state().state();
    assert_eq!(state.theme, scenario.theme());
    assert!(
        harness.unnamed_widgets().is_empty(),
        "unnamed interactive widgets in {scenario:?}"
    );

    let footer_text = format!("4 drives · {}", scenario.theme().label());
    let footer = rect_of_role_label(harness, Role::Label, &footer_text);
    assert_rect_inside(footer, viewport, "rail footer");
    assert!(
        footer.center().y >= viewport.height() - theme::RAIL_FOOTER_HEIGHT - theme::CARD_PADDING_Y,
        "rail footer must stay in the footer band"
    );

    let removable = rect_of_role_label(harness, Role::Label, "REMOVABLE");
    assert_rect_inside(removable, viewport, "REMOVABLE divider");
    let sata_rect = rect_of_role_label(harness, Role::Button, "Drive ST4000VN006-3CW104");
    let usb_rect = rect_of_role_label(harness, Role::Button, "Drive SanDisk Ultra USB 3.0");
    assert!(removable.min.y >= sata_rect.max.y - 2.0);
    assert!(usb_rect.min.y >= removable.max.y - 1.0);

    let selected_index = selected_drive_index(scenario);
    for (index, model) in DRIVE_MODELS.iter().enumerate() {
        let label = format!("Drive {model}");
        let node = harness.get_by_role_and_label(Role::Button, &label);
        let rect = node.rect();
        assert_close(rect.width(), 232.0, &format!("{label} width"));
        assert_close(
            rect.height(),
            theme::DRIVE_CARD_HEIGHT,
            &format!("{label} height"),
        );
        assert_close(rect.min.x, 12.0, &format!("{label} x"));
        assert!(
            rect.max.x <= theme::RAIL_WIDTH + 1.0,
            "{label} must stay inside the drive rail"
        );
        assert_rect_inside(rect, viewport, &label);
        let expected_toggled = if index == selected_index {
            Toggled::True
        } else {
            Toggled::False
        };
        assert_eq!(
            node.accesskit_node().toggled(),
            Some(expected_toggled),
            "drive selection for {label}"
        );
    }

    let (title, subtitle) = if matches!(scenario, MockScenario::SmartCaution) {
        (
            "ST4000VN006-3CW104",
            "SATA 6.0 Gb/s | FW SC60 | SN ****3456 | 512 B",
        )
    } else {
        (
            "Samsung SSD 990 PRO 2TB",
            "NVMe PCIe 4.0 x4 | FW 4B2QJXD7 | SN **********3456 | 512 B",
        )
    };
    let mount_rect = rect_of_role_label(harness, Role::ComboBox, "Mount point");
    let title_rect = rect_of_role_label(harness, Role::Label, title);
    assert!(title_rect.min.x >= theme::RAIL_WIDTH);
    assert!(title_rect.max.y <= theme::HEADER_HEIGHT);
    assert!(
        title_rect.max.x <= mount_rect.min.x + 1.0,
        "header title overlaps right controls: {title_rect:?} vs {mount_rect:?}"
    );
    assert_rect_inside(title_rect, viewport, "header title");
    let subtitle_rect = rect_of_role_label(harness, Role::Label, subtitle);
    assert!(subtitle_rect.min.x >= theme::RAIL_WIDTH);
    assert!(subtitle_rect.max.y <= theme::HEADER_HEIGHT);
    assert!(
        subtitle_rect.max.x <= mount_rect.min.x + 1.0,
        "header subtitle overlaps right controls: {subtitle_rect:?} vs {mount_rect:?}"
    );
    assert_rect_inside(subtitle_rect, viewport, "header subtitle");

    let mut previous_x = f32::INFINITY;
    for label in [
        "Settings",
        "Toggle theme",
        "Show serial",
        "Export JSON",
        "Copy summary",
    ] {
        let node = harness.get_by_role_and_label(Role::Button, label);
        let rect = node.rect();
        assert_close(rect.width(), 28.0, &format!("{label} width"));
        assert_close(rect.height(), 24.0, &format!("{label} height"));
        assert!(rect.max.y <= theme::HEADER_HEIGHT + 1.0);
        assert!(
            rect.min.x < previous_x,
            "header icon buttons must be ordered right-to-left at {label}"
        );
        previous_x = rect.min.x;
        assert_rect_inside(rect, viewport, label);
        assert!(!node.accesskit_node().is_disabled());
    }

    let benchmark_active = matches!(state.active_tab, Tab::Benchmark);
    let expected_benchmark = if benchmark_active {
        Toggled::True
    } else {
        Toggled::False
    };
    let expected_smart = if benchmark_active {
        Toggled::False
    } else {
        Toggled::True
    };
    let bench_node = harness.get_by_role_and_label(Role::RadioButton, "Mode: Benchmark");
    let smart_node = harness.get_by_role_and_label(Role::RadioButton, "Mode: S.M.A.R.T.");
    assert_eq!(
        bench_node.accesskit_node().toggled(),
        Some(expected_benchmark)
    );
    assert_eq!(smart_node.accesskit_node().toggled(), Some(expected_smart));
    let bench_rect = bench_node.rect();
    let smart_rect = smart_node.rect();
    assert!(bench_rect.min.x < smart_rect.min.x);
    assert!(bench_rect.max.y <= theme::HEADER_HEIGHT + 1.0);
    assert!(smart_rect.max.y <= theme::HEADER_HEIGHT + 1.0);
    assert_rect_inside(bench_rect, viewport, "Mode: Benchmark");
    assert_rect_inside(smart_rect, viewport, "Mode: S.M.A.R.T.");

    let (expected_mount, expected_selected_id) = if matches!(scenario, MockScenario::SmartCaution) {
        ("/mnt/archive", "linux:/dev/sda")
    } else {
        ("/", "linux:/dev/nvme0n1")
    };
    let mount_node = harness.get_by_role_and_label(Role::ComboBox, "Mount point");
    assert_eq!(mount_node.value().as_deref(), Some(expected_mount));
    assert_close(mount_rect.width(), 140.0, "Mount point width");
    assert_close(mount_rect.height(), 24.0, "Mount point height");
    assert!(mount_rect.max.y <= theme::HEADER_HEIGHT + 1.0);
    assert_rect_inside(mount_rect, viewport, "Mount point");
    assert_eq!(state.selected_drive.as_deref(), Some(expected_selected_id));

    let free_space = harness
        .query_all_by_label_contains("Mount free space")
        .next();
    assert!(free_space.is_some(), "missing mount free-space bar");
    if let Some(node) = free_space {
        let rect = node.rect();
        assert_close(rect.width(), 32.0, "free-space bar width");
        assert_rect_inside(rect, viewport, "free-space bar");
    }
}

fn assert_benchmark_tab(
    harness: &Harness<'static, App>,
    scenario: MockScenario,
    expected: &BenchmarkExpectations<'_>,
) {
    let viewport = viewport_rect(scenario);
    let state = harness.state().state();
    assert_eq!(state.active_tab, Tab::Benchmark);

    let active = state.is_bench_active();
    let run_label = if active { "Stop" } else { "Run All" };
    let other_label = if active { "Run All" } else { "Stop" };
    let run_node = harness.get_by_role_and_label(Role::Button, run_label);
    assert!(
        !run_node.accesskit_node().is_disabled(),
        "{run_label} should be enabled"
    );
    let run_rect = run_node.rect();
    assert_close(run_rect.height(), 32.0, "run button height");
    assert_rect_inside(run_rect, viewport, run_label);
    assert!(
        harness
            .query_by_role_and_label(Role::Button, other_label)
            .is_none(),
        "unexpected {other_label} button in {scenario:?}"
    );

    let preset_node = harness.get_by_role_and_label(Role::ComboBox, "Benchmark preset");
    assert_eq!(preset_node.value().as_deref(), Some(expected.preset));
    let preset_rect = preset_node.rect();
    assert_close(preset_rect.height(), 24.0, "preset height");
    assert_rect_inside(preset_rect, viewport, "Benchmark preset");
    assert_rect_within(
        preset_rect,
        Rect::from_min_max(
            Pos2::new(theme::RAIL_WIDTH, theme::HEADER_HEIGHT - 1.0),
            Pos2::new(viewport.right(), viewport.bottom()),
        ),
        "preset control strip band",
    );

    let size_node = harness.get_by_role_and_label(Role::ComboBox, "Benchmark size");
    assert_eq!(size_node.value().as_deref(), Some(expected.size_label));
    let size_rect = size_node.rect();
    assert_rect_inside(size_rect, viewport, "Benchmark size");

    let compact = viewport.width() < 1080.0;
    if compact {
        assert!(
            harness
                .query_by_role_and_label(Role::RadioButton, "Fill mode: Random")
                .is_none(),
            "secondary toggles should collapse into Options at min viewport"
        );
        let options = harness.get_by_role_and_label(Role::Button, "Options");
        let options_rect = options.rect();
        assert_rect_inside(options_rect, viewport, "Options");
        assert_close(
            options_rect.center().y,
            run_rect.center().y,
            "Options row alignment",
        );
    } else {
        for (role, label) in [
            (Role::RadioButton, "Fill mode: Random"),
            (Role::RadioButton, "Fill mode: 0-Fill"),
            (Role::RadioButton, "Aggregate mode: Best"),
            (Role::RadioButton, "Aggregate mode: Avg"),
            (Role::RadioButton, "Speed unit: MB/s"),
            (Role::RadioButton, "Speed unit: MiB/s"),
            (Role::RadioButton, "Speed unit: IOPS"),
        ] {
            let rect = rect_inside(harness, role, label, viewport);
            assert!(rect.width() > 0.0 && rect.height() > 0.0);
            assert_close(
                rect.center().y,
                run_rect.center().y,
                &format!("row alignment {label}"),
            );
        }
        assert_toggled(harness, Role::RadioButton, "Fill mode: Random", true);
        assert_toggled(harness, Role::RadioButton, "Fill mode: 0-Fill", false);
        assert_toggled(harness, Role::RadioButton, "Aggregate mode: Best", true);
        assert_toggled(harness, Role::RadioButton, "Aggregate mode: Avg", false);
        assert_toggled(harness, Role::RadioButton, "Speed unit: MB/s", true);
        assert_toggled(harness, Role::RadioButton, "Speed unit: MiB/s", false);
        assert_toggled(harness, Role::RadioButton, "Speed unit: IOPS", false);
    }

    let max_temp = harness.get_by_role_and_label(Role::CheckBox, "Max Temp");
    let max_temp_rect = max_temp.rect();
    assert_rect_inside(max_temp_rect, viewport, "Max Temp");
    assert_close(
        max_temp_rect.center().y,
        run_rect.center().y,
        "abort chip row alignment",
    );
    assert_eq!(
        max_temp.accesskit_node().toggled(),
        Some(Toggled::True),
        "Max Temp enabled"
    );
    let spin = harness.get_by_role_and_label(Role::SpinButton, "Max temperature threshold Celsius");
    let spin_value = spin.value().unwrap_or_default();
    assert!(
        spin_value.contains("80"),
        "abort threshold value: {spin_value}"
    );
    assert_rect_inside(spin.rect(), viewport, "abort threshold");

    let status_rect = rect_inside(harness, Role::Label, expected.status, viewport);
    let ticks_rect = rect_inside(harness, Role::Label, expected.ticks, viewport);
    assert!(status_rect.min.y > run_rect.max.y);
    assert!(status_rect.min.y <= ticks_rect.max.y && ticks_rect.min.y <= status_rect.max.y);

    match expected.highlight {
        Some(label) => {
            let rect = rect_inside(harness, Role::Label, label, viewport);
            assert!(rect.min.y > status_rect.max.y);
        }
        None => {
            assert_eq!(label_contains_count(harness, "Phase 0 focused"), 0);
            assert_eq!(label_contains_count(harness, "Highlighting"), 0);
        }
    }

    for label in [
        "Run",
        "Profile",
        "Read",
        "Write",
        "IOPS R/W",
        "Latency p50/p99",
    ] {
        let rect = rect_inside(harness, Role::Label, label, viewport);
        assert!(rect.min.y >= status_rect.max.y - 1.0);
    }
    if state.bench_report.is_some() && !state.is_bench_active() {
        assert!(
            label_contains_count(harness, "Peak Read") >= 1,
            "missing completed summary strip in {scenario:?}"
        );
        assert!(label_contains_count(harness, "Peak Write") >= 1);
    } else if !state.is_bench_active() {
        assert_eq!(label_contains_count(harness, "Peak Read"), 0);
    }

    let rows: Vec<_> = harness
        .query_all_by_label_contains("Benchmark result row")
        .collect();
    assert_eq!(
        rows.len(),
        expected.rows,
        "result row count in {scenario:?}"
    );
    let header_rect = rect_of_role_label(harness, Role::Label, "Profile");
    if expected.rows == 0 {
        let empty_rect = rect_inside(
            harness,
            Role::Label,
            "No benchmark phases configured",
            viewport,
        );
        assert!(empty_rect.min.y > header_rect.max.y);
    } else {
        let mut previous_min_y = header_rect.max.y;
        for (index, node) in rows.iter().enumerate() {
            let row_number = index + 1;
            let label = format!("Benchmark result row {row_number}");
            assert_eq!(
                node.accesskit_node().label().as_deref(),
                Some(label.as_str())
            );
            let rect = node.rect();
            assert_close(rect.height(), 44.0, &format!("{label} height"));
            assert!(
                rect.min.x >= theme::RAIL_WIDTH && rect.max.x <= viewport.width() + 1.0,
                "{label} horizontal bounds: {rect:?}"
            );
            assert!(
                rect.min.y > previous_min_y - 1.0,
                "{label} overlaps previous row: {rect:?}"
            );
            assert_rect_inside(rect, viewport, &label);
            previous_min_y = rect.min.y;
            let expected_selected = expected.selected_row == Some(index);
            let expected_toggled = if expected_selected {
                Toggled::True
            } else {
                Toggled::False
            };
            assert_eq!(
                node.accesskit_node().toggled(),
                Some(expected_toggled),
                "row selection for {label}"
            );
            if index > 0 {
                let previous = rows[index - 1].rect();
                assert_close(rect.min.y - previous.min.y, 44.0, "benchmark row pitch");
            }
        }
        let last_row = rows.last().map(|node| node.rect()).unwrap_or(Rect::NOTHING);
        assert!(
            last_row.max.y < viewport.height(),
            "last result row clips viewport bottom: {last_row:?}"
        );
    }

    let plot_title_rect = rect_inside(harness, Role::Label, "Throughput and Temperature", viewport);
    assert!(plot_title_rect.min.y > status_rect.max.y);
    let throughput = harness
        .get_by_role_and_label(Role::Canvas, "Throughput plot")
        .rect();
    let temperature = harness
        .get_by_role_and_label(Role::Canvas, "Temperature plot")
        .rect();
    assert_rect_inside(throughput, viewport, "Throughput plot");
    assert_rect_inside(temperature, viewport, "Temperature plot");
    assert!(
        throughput.min.x >= theme::RAIL_WIDTH && throughput.max.x <= viewport.width() + 1.0,
        "throughput plot horizontal bounds: {throughput:?}"
    );
    assert!(
        temperature.min.x >= theme::RAIL_WIDTH && temperature.max.x <= viewport.width() + 1.0,
        "temperature plot horizontal bounds: {temperature:?}"
    );
    assert!(throughput.min.y > plot_title_rect.max.y);
    assert!(temperature.min.y > throughput.max.y);
    assert!(
        temperature.max.y <= viewport.height(),
        "temperature plot clipped"
    );
}

fn assert_smart_tab(harness: &Harness<'static, App>) {
    let scenario = MockScenario::SmartCaution;
    let viewport = viewport_rect(scenario);
    let state = harness.state().state();
    assert_eq!(state.active_tab, Tab::Smart);
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Run All")
            .is_none()
    );
    assert!(
        harness
            .query_by_role_and_label(Role::Canvas, "Throughput plot")
            .is_none()
    );

    let mut first_title_y = None;
    let mut previous_x = f32::NEG_INFINITY;
    for title in [
        "HEALTH",
        "TEMP",
        "WRITTEN / READ",
        "POWER-ON TIME",
        "ISSUES / ERRORS",
    ] {
        let rect = rect_inside(harness, Role::Label, title, viewport);
        assert!(
            rect.min.x > previous_x,
            "KPI titles must be ordered left-to-right at {title}"
        );
        previous_x = rect.min.x;
        assert!(rect.min.y > theme::HEADER_HEIGHT);
        match first_title_y {
            Some(y) => assert_close(rect.min.y, y, "KPI title baseline"),
            None => first_title_y = Some(rect.min.y),
        }
    }

    let caution = "CAUTION";
    assert!(
        !harness
            .query_all_by_label(caution)
            .collect::<Vec<_>>()
            .is_empty()
    );
    for label in [
        "47 °C",
        "Warn 45 °C / Crit 55 °C",
        "24.6 TB",
        "Read 31.4 TB",
        "21,456 h",
        "2.4 yrs · 418 cycles",
        "7 issues",
        "2 realloc · 4 unsafe · 1 throttle",
    ] {
        assert_any_label_inside(harness, label, viewport);
    }

    let sparkline = harness
        .get_by_role_and_label(Role::Canvas, "Temperature history")
        .rect();
    assert_rect_inside(sparkline, viewport, "temperature sparkline");
    assert!(sparkline.height() >= 40.0 && sparkline.height() <= 68.0);

    let search = harness.get_by_role_and_label(Role::TextInput, "Filter attributes");
    let search_rect = search.rect();
    assert_rect_inside(search_rect, viewport, "Filter attributes input");
    assert_eq!(search.value().as_deref(), Some(""));
    assert_any_label_inside(harness, "Direct IOCTL", viewport);
    assert_eq!(label_count(harness, "Direct IOCTL"), 2);
    let copy_diagnostics = rect_inside(harness, Role::Button, "Copy Diagnostics", viewport);
    let refresh = rect_inside(harness, Role::Button, "Refresh", viewport);
    let raw_hex = rect_inside(harness, Role::RadioButton, "Raw value radix: Hex", viewport);
    let raw_dec = rect_inside(harness, Role::RadioButton, "Raw value radix: Dec", viewport);
    assert!(raw_hex.max.x <= raw_dec.min.x + 1.0);
    assert_toggled(harness, Role::RadioButton, "Raw value radix: Hex", true);
    assert_toggled(harness, Role::RadioButton, "Raw value radix: Dec", false);
    let mut filter_rects = Vec::new();
    for (label, expected) in [
        ("Attribute filter: All", true),
        ("Attribute filter: Issues Only", false),
        ("Attribute filter: Pre-Fail", false),
    ] {
        let rect = rect_inside(harness, Role::RadioButton, label, viewport);
        assert!(rect.width() > 0.0 && rect.height() > 0.0);
        assert_toggled(harness, Role::RadioButton, label, expected);
        filter_rects.push(rect);
    }
    assert!(filter_rects[0].min.x >= search_rect.max.x - 1.0);
    assert!(filter_rects[1].min.x >= filter_rects[0].max.x - 1.0);
    assert!(filter_rects[2].min.x >= filter_rects[1].max.x - 1.0);
    let provenance_rect = harness
        .query_all_by_label("Direct IOCTL")
        .map(|node| node.rect())
        .find(|rect| rect.min.y <= filter_rects[2].max.y && rect.max.y >= filter_rects[2].min.y);
    assert!(provenance_rect.is_some(), "missing filter provenance pill");
    if let Some(provenance_rect) = provenance_rect {
        assert!(
            filter_rects[2].max.x <= provenance_rect.min.x + 1.0,
            "attribute filter overlaps right-side controls: {:?} vs {:?}",
            filter_rects[2],
            provenance_rect
        );
    }
    for rect in [copy_diagnostics, refresh, raw_hex, raw_dec] {
        assert_rect_inside(rect, viewport, "right-side filter control");
    }

    let filter_bottom = search_rect.max.y.max(filter_rects[2].max.y);
    let header = rect_inside(harness, Role::Label, "ID (HEX)", viewport);
    assert!(header.min.y > filter_bottom);
    for label in [
        "ID (HEX)",
        "Attribute",
        "Range",
        "Raw",
        "Status",
        "Pre-Fail",
    ] {
        let rect = rect_inside(harness, Role::Label, label, viewport);
        assert_close(rect.min.y, header.min.y, "SMART header baseline");
    }

    let raw_read = rect_inside(harness, Role::Label, "Raw Read Error Rate", viewport);
    assert!(raw_read.min.y > header.max.y);
    let reallocated = rect_inside(harness, Role::Label, "Reallocated Sectors", viewport);
    assert_close(reallocated.min.y - raw_read.min.y, 36.0, "SMART row pitch");
    for label in [
        "05",
        "C2",
        "F1",
        "Power-On Hours",
        "Temperature",
        "Raw Read Error Rate",
        "Reallocated Sectors",
        "UDMA CRC Error Count",
        "Total LBAs Written",
        "21,456 h",
        "2.4 yrs",
        "47 °C",
    ] {
        assert_any_label_inside(harness, label, viewport);
    }
    assert_eq!(label_count(harness, "PRE-FAIL"), 3);
    assert_eq!(label_contains_count(harness, "0x0005"), 0);
    assert!(label_contains_count(harness, "48,000,000,000") >= 1);
}

fn assert_banners(harness: &Harness<'static, App>) {
    let scenario = MockScenario::ElevationAbortBanners;
    let viewport = viewport_rect(scenario);
    let band_one_top = theme::HEADER_HEIGHT;
    let band_one_bottom = band_one_top + theme::BANNER_HEIGHT;
    let band_two_top = band_one_bottom;
    let band_two_bottom = band_two_top + theme::BANNER_HEIGHT;

    let udev_message = rect_inside(
        harness,
        Role::Label,
        "S.M.A.R.T. needs read access; add a udev rule or run:",
        viewport,
    );
    let udev_rule = rect_inside(
        harness,
        Role::Label,
        "SUBSYSTEM==\"block\", KERNEL==\"sd?\", GROUP=\"disk\", MODE=\"0660\"",
        viewport,
    );
    let abort_message = rect_inside(
        harness,
        Role::Label,
        "Thermal abort: 82 °C reached threshold 80 °C at 42.3 s",
        viewport,
    );
    assert_vertical_band(udev_message, band_one_top, band_one_bottom, "udev message");
    assert_vertical_band(udev_rule, band_one_top, band_one_bottom, "udev rule");
    assert_vertical_band(
        abort_message,
        band_two_top,
        band_two_bottom,
        "abort message",
    );
    assert_eq!(label_contains_count(harness, "chmod"), 0);
    assert_eq!(label_contains_count(harness, "42300 ms"), 0);

    let copy_sudo = rect_inside(harness, Role::Button, "Copy sudo", viewport);
    let copy_rule = rect_inside(harness, Role::Button, "Copy rule", viewport);
    assert_vertical_band(copy_sudo, band_one_top, band_one_bottom, "Copy sudo");
    assert_vertical_band(copy_rule, band_one_top, band_one_bottom, "Copy rule");

    let dismiss_rects: Vec<Rect> = harness
        .query_all_by_role_and_label(Role::Button, "Dismiss")
        .map(|node| node.rect())
        .collect();
    assert_eq!(dismiss_rects.len(), 2);
    assert_vertical_band(dismiss_rects[0], band_one_top, band_one_bottom, "Dismiss 1");
    assert_vertical_band(dismiss_rects[1], band_two_top, band_two_bottom, "Dismiss 2");
    for rect in &dismiss_rects {
        assert_rect_inside(*rect, viewport, "Dismiss");
    }
    assert_close(
        dismiss_rects[1].center().y - dismiss_rects[0].center().y,
        theme::BANNER_HEIGHT,
        "banner height",
    );

    let run_all = rect_of_role_label(harness, Role::Button, "Run All");
    assert!(
        run_all.min.y >= theme::HEADER_HEIGHT + 2.0 * theme::BANNER_HEIGHT,
        "control strip must sit below both banners"
    );
    assert!(
        harness
            .state()
            .state()
            .drives
            .iter()
            .any(|status| status.drive.id == "linux:/dev/sdb" && status.offline)
    );
}

fn assert_custom_modal(harness: &Harness<'static, App>) {
    let scenario = MockScenario::CustomModalValidation;
    let viewport = viewport_rect(scenario);
    let state = harness.state().state();
    match &state.modal {
        ModalState::CustomPreset(draft) => {
            assert!(!draft.is_valid());
            assert_eq!(draft.ram_cap_label(), "1.0 GiB / 512 MiB");
        }
        other => panic!("expected custom preset modal, got {other:?}"),
    }

    let heading = rect_of_role_label(harness, Role::Label, "Custom Preset");
    assert_rect_inside(heading, viewport, "Custom Preset heading");
    assert!(heading.min.y > 0.0 && heading.max.y < viewport.height());
    for label in [
        "RAM cap: 1.0 GiB / 512 MiB",
        "File size: 1.0 GiB",
        "Phase 1 - SEQ2M Q64T8 Read",
        "1.0 GiB exceeds 512 MiB limit",
    ] {
        let rect = rect_inside(harness, Role::Label, label, viewport);
        assert_rect_inside(rect, viewport, label);
    }

    let add_phase = rect_inside(harness, Role::Button, "+ Add Phase", viewport);
    assert!(add_phase.min.y > heading.max.y);
    let delete_one = rect_inside(harness, Role::Button, "Delete phase 1", viewport);
    assert_rect_inside(delete_one, viewport, "Delete phase 1");

    for (label, value) in [
        ("Phase 1 block size", "BS 2048 KiB"),
        ("Phase 1 queue depth", "Q 64"),
        ("Phase 1 threads", "T 8"),
        ("Phase 1 warmup milliseconds", "Warmup 1000"),
        ("Phase 1 duration milliseconds", "Dur 5000"),
        ("Phase 1 passes", "Passes 3"),
        ("Phase 1 read percent", "Read 100"),
    ] {
        let node = harness.get_by_role_and_label(Role::SpinButton, label);
        assert_eq!(node.value().as_deref(), Some(value), "value for {label}");
        assert_rect_inside(node.rect(), viewport, label);
    }
    let last_phase_block = harness.get_by_role_and_label(Role::SpinButton, "Phase 8 block size");
    assert_eq!(last_phase_block.value().as_deref(), Some("BS 4 KiB"));
    assert_close(last_phase_block.rect().height(), 24.0, "spin height");

    let apply = harness.get_by_role_and_label(Role::Button, "Apply");
    assert!(apply.accesskit_node().is_disabled());
    assert_rect_inside(apply.rect(), viewport, "Apply");
    let cancel = harness.get_by_role_and_label(Role::Button, "Cancel");
    assert!(!cancel.accesskit_node().is_disabled());
    assert_rect_inside(cancel.rect(), viewport, "Cancel");
    assert!(cancel.rect().max.x <= apply.rect().min.x + 1.0);
}

#[test]
fn snapshot_01_bench_idle_dark() {
    let scenario = MockScenario::IdleDark;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "Default",
            size_label: "1 GiB",
            status: "Idle",
            ticks: "0 ticks | 0 thermal",
            highlight: None,
            rows: 4,
            selected_row: None,
        },
    );
    assert!(
        harness
            .query_all_by_label_contains("SEQ1M Q8T1 Read")
            .next()
            .is_some()
    );
    assert!(
        harness
            .query_all_by_label_contains("SEQ1M Q8T1 Write")
            .next()
            .is_some()
    );
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_02_bench_running_throttle() {
    let scenario = MockScenario::RunningThrottle;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "NVMe SSD",
            size_label: "2 GiB",
            status: "Running - Phase 3 pass 3 (21s)",
            ticks: "36 ticks | 36 thermal",
            highlight: Some("Highlighting SEQ128K Q32T1 · Click to clear"),
            rows: 4,
            selected_row: Some(1),
        },
    );
    let state = harness.state().state();
    assert_eq!(state.ticks.len(), 36);
    assert!(
        state
            .thermal_samples
            .iter()
            .filter_map(|sample| sample.temp_celsius)
            .any(|temp| temp >= 65.0)
    );
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_03_bench_completed_light() {
    let scenario = MockScenario::CompletedLight;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "Default",
            size_label: "1 GiB",
            status: "Completed",
            ticks: "56 ticks | 56 thermal",
            highlight: None,
            rows: 4,
            selected_row: None,
        },
    );
    assert!(
        harness
            .query_all_by_label_contains("SEQ1M Q8T1 Read 5,478.8 MB/s")
            .next()
            .is_some()
    );
    assert!(
        harness
            .query_all_by_label_contains("SEQ1M Q8T1 Write")
            .next()
            .is_some()
    );
    let state = harness.state().state();
    assert!(state.bench_report.is_some());
    assert!(state.baseline_report.is_some());
    let mut deltas = std::collections::BTreeSet::new();
    for drive in &harness.state().state().drives {
        if let Some(smart) = &drive.smart
            && let Some(temp) = smart.temp_celsius
        {
            assert!(temp.is_finite());
            assert!(
                !drive.temp_history().is_empty(),
                "mock idle sparkline history should be populated"
            );
        }
    }
    if let Some(report) = &state.bench_report {
        for phase in &report.phases {
            if let Some(baseline) = &state.baseline_report
                && let Some(base) = baseline
                    .phases
                    .iter()
                    .find(|item| item.phase_idx == phase.phase_idx)
                && base.best_mb_s > 0.0
            {
                let delta = (phase.best_mb_s - base.best_mb_s) / base.best_mb_s;
                deltas.insert((delta * 10_000.0).round() as i64);
            }
        }
    }
    assert!(
        deltas.len() > 2,
        "baseline deltas should be varied: {deltas:?}"
    );
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_04_smart_tab_caution() {
    let scenario = MockScenario::SmartCaution;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_smart_tab(&harness);
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_05_elevation_and_abort_banners() {
    let scenario = MockScenario::ElevationAbortBanners;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "Default",
            size_label: "1 GiB",
            status: "Idle",
            ticks: "0 ticks | 0 thermal",
            highlight: None,
            rows: 4,
            selected_row: None,
        },
    );
    assert_banners(&harness);
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_06_custom_modal_validation() {
    let scenario = MockScenario::CustomModalValidation;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "Custom",
            size_label: "1 GiB",
            status: "Idle",
            ticks: "0 ticks | 0 thermal",
            highlight: None,
            rows: 0,
            selected_row: None,
        },
    );
    assert_custom_modal(&harness);
    harness.snapshot(scenario.snapshot_name());
}

#[test]
fn snapshot_07_min_viewport_960x640() {
    let scenario = MockScenario::MinViewport;
    let _guard = snapshot_lock();
    let mut harness = harness_for(scenario);
    assert_chrome(&harness, scenario);
    assert_benchmark_tab(
        &harness,
        scenario,
        &BenchmarkExpectations {
            preset: "Default",
            size_label: "1 GiB",
            status: "Completed",
            ticks: "56 ticks | 56 thermal",
            highlight: None,
            rows: 4,
            selected_row: None,
        },
    );
    let temperature = harness
        .get_by_role_and_label(Role::Canvas, "Temperature plot")
        .rect();
    assert!(
        temperature.max.y <= theme::MIN_WINDOW_HEIGHT,
        "min viewport plots must not clip bottom: {temperature:?}"
    );
    harness.snapshot(scenario.snapshot_name());
}
