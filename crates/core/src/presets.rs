//! Built-in benchmark presets.

use crate::types::{AccessPattern, BenchConfig, BenchPhaseSpec, DurabilityMode, FillMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 1 GiB default test file size.
pub const DEFAULT_TEST_FILE_SIZE_BYTES: u64 = 1024 * 1024 * 1024;
/// 16 GiB test file size for thermal stress runs.
pub const THERMAL_TEST_FILE_SIZE_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const DEFAULT_WARMUP_MS: u64 = 1_000;
pub const DEFAULT_DURATION_MS: u64 = 5_000;
pub const DEFAULT_PASSES: u32 = 3;
pub const DEFAULT_ALIGNMENT_BYTES: u32 = 4_096;
pub const DEFAULT_TICK_INTERVAL_MS: u64 = 100;

/// Canonical benchmark presets from `docs/architecture.md` Section 3.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BenchPreset {
    #[default]
    Default,
    NvmeSsd,
    Peak,
    RealWorld,
    ThermalStress,
    Custom,
}

/// Short alias for [`BenchPreset`].
pub type Preset = BenchPreset;

type Row = (AccessPattern, u32, u32, u32);

const DEFAULT_ROWS: [Row; 4] = [
    (AccessPattern::Sequential, 1_048_576, 8, 1),
    (AccessPattern::Sequential, 1_048_576, 1, 1),
    (AccessPattern::Random, 4_096, 32, 1),
    (AccessPattern::Random, 4_096, 1, 1),
];

const NVME_ROWS: [Row; 4] = [
    (AccessPattern::Sequential, 1_048_576, 8, 1),
    (AccessPattern::Sequential, 131_072, 32, 1),
    (AccessPattern::Random, 4_096, 32, 16),
    (AccessPattern::Random, 4_096, 1, 1),
];

const PEAK_ROWS: [Row; 2] = [
    (AccessPattern::Sequential, 1_048_576, 8, 1),
    (AccessPattern::Random, 4_096, 32, 16),
];

const REAL_WORLD_ROWS: [Row; 2] = [
    (AccessPattern::Sequential, 1_048_576, 1, 1),
    (AccessPattern::Random, 4_096, 1, 1),
];

impl BenchPreset {
    pub const ALL: [BenchPreset; 6] = [
        BenchPreset::Default,
        BenchPreset::NvmeSsd,
        BenchPreset::Peak,
        BenchPreset::RealWorld,
        BenchPreset::ThermalStress,
        BenchPreset::Custom,
    ];

    pub fn cli_name(self) -> &'static str {
        match self {
            BenchPreset::Default => "default",
            BenchPreset::NvmeSsd => "nvme",
            BenchPreset::Peak => "peak",
            BenchPreset::RealWorld => "realworld",
            BenchPreset::ThermalStress => "thermal",
            BenchPreset::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BenchPreset::Default => "Default",
            BenchPreset::NvmeSsd => "NVMe SSD",
            BenchPreset::Peak => "Peak",
            BenchPreset::RealWorld => "Real World",
            BenchPreset::ThermalStress => "Thermal Stress",
            BenchPreset::Custom => "Custom",
        }
    }

    pub fn from_cli_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "default" => Some(BenchPreset::Default),
            "nvme" | "nvme-ssd" | "nvme_ssd" | "nvmessd" => Some(BenchPreset::NvmeSsd),
            "peak" => Some(BenchPreset::Peak),
            "realworld" | "real-world" | "real_world" => Some(BenchPreset::RealWorld),
            "thermal" | "thermal-stress" | "thermal_stress" | "thermalstress" => {
                Some(BenchPreset::ThermalStress)
            }
            "custom" => Some(BenchPreset::Custom),
            _ => None,
        }
    }

    /// Build phase specs for this preset. Standard presets emit Read and Write phases per row;
    /// `mix_read_percent` appends a third mixed phase per row when present.
    /// `ThermalStress` is always a single write-only phase and `Custom` has no built-in phases.
    pub fn build_phases(self, mix_read_percent: Option<u8>) -> Vec<BenchPhaseSpec> {
        match self {
            BenchPreset::Custom => Vec::new(),
            BenchPreset::ThermalStress => vec![BenchPhaseSpec {
                pattern: AccessPattern::Sequential,
                block_size_bytes: 1_048_576,
                queue_depth: 8,
                threads: 1,
                read_percent: 0,
                warmup_ms: 0,
                duration_ms: 120_000,
                passes: 1,
            }],
            _ => {
                let rows: &[Row] = match self {
                    BenchPreset::Default => &DEFAULT_ROWS,
                    BenchPreset::NvmeSsd => &NVME_ROWS,
                    BenchPreset::Peak => &PEAK_ROWS,
                    BenchPreset::RealWorld => &REAL_WORLD_ROWS,
                    BenchPreset::ThermalStress | BenchPreset::Custom => &[],
                };
                let mut phases = Vec::with_capacity(rows.len() * 3);
                for &(pattern, block_size_bytes, queue_depth, threads) in rows {
                    push_rw_row(
                        &mut phases,
                        pattern,
                        block_size_bytes,
                        queue_depth,
                        threads,
                        mix_read_percent,
                    );
                }
                phases
            }
        }
    }

    pub fn build_config(self, target_dir: impl Into<PathBuf>) -> BenchConfig {
        self.build_config_with_mix(target_dir, None)
    }

    pub fn build_config_with_mix(
        self,
        target_dir: impl Into<PathBuf>,
        mix_read_percent: Option<u8>,
    ) -> BenchConfig {
        let test_file_size_bytes = match self {
            BenchPreset::ThermalStress => THERMAL_TEST_FILE_SIZE_BYTES,
            _ => DEFAULT_TEST_FILE_SIZE_BYTES,
        };
        BenchConfig {
            target_dir: target_dir.into(),
            test_file_size_bytes,
            fill_mode: FillMode::Random,
            durability: DurabilityMode::Unbuffered,
            alignment_bytes: DEFAULT_ALIGNMENT_BYTES,
            tick_interval_ms: DEFAULT_TICK_INTERVAL_MS,
            thermal_abort_c: None,
            phases: self.build_phases(mix_read_percent),
        }
    }
}

fn push_rw_row(
    phases: &mut Vec<BenchPhaseSpec>,
    pattern: AccessPattern,
    block_size_bytes: u32,
    queue_depth: u32,
    threads: u32,
    mix_read_percent: Option<u8>,
) {
    let template = BenchPhaseSpec {
        pattern,
        block_size_bytes,
        queue_depth,
        threads,
        read_percent: 100,
        warmup_ms: DEFAULT_WARMUP_MS,
        duration_ms: DEFAULT_DURATION_MS,
        passes: DEFAULT_PASSES,
    };
    phases.push(template);
    phases.push(BenchPhaseSpec {
        read_percent: 0,
        ..template
    });
    if let Some(mix_read_percent) = mix_read_percent {
        phases.push(BenchPhaseSpec {
            read_percent: mix_read_percent,
            ..template
        });
    }
}

/// Convenience wrapper around [`BenchPreset::build_config`].
pub fn build_preset_config(preset: BenchPreset, target_dir: impl Into<PathBuf>) -> BenchConfig {
    preset.build_config(target_dir)
}

/// Convenience wrapper around [`BenchPreset::build_config_with_mix`].
pub fn build_preset_config_with_mix(
    preset: BenchPreset,
    target_dir: impl Into<PathBuf>,
    mix_read_percent: Option<u8>,
) -> BenchConfig {
    preset.build_config_with_mix(target_dir, mix_read_percent)
}

/// Parse a preset by CLI name.
pub fn parse_preset(name: &str) -> Option<BenchPreset> {
    BenchPreset::from_cli_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DiskError;
    use crate::validate::validate_config;

    #[test]
    fn default_preset_has_four_rw_rows_with_expected_timing() {
        let cfg = BenchPreset::Default.build_config("/tmp/bench");
        assert_eq!(cfg.target_dir, PathBuf::from("/tmp/bench"));
        assert_eq!(cfg.test_file_size_bytes, DEFAULT_TEST_FILE_SIZE_BYTES);
        assert_eq!(cfg.fill_mode, FillMode::Random);
        assert_eq!(cfg.durability, DurabilityMode::Unbuffered);
        assert_eq!(cfg.alignment_bytes, 4_096);
        assert_eq!(cfg.tick_interval_ms, 100);
        assert_eq!(cfg.thermal_abort_c, None);
        assert_eq!(cfg.phases.len(), 8);
        assert!(validate_config(&cfg).is_ok());

        let expected_labels = [
            "SEQ1M Q8T1",
            "SEQ1M Q8T1",
            "SEQ1M Q1T1",
            "SEQ1M Q1T1",
            "RND4K Q32T1",
            "RND4K Q32T1",
            "RND4K Q1T1",
            "RND4K Q1T1",
        ];
        let expected_directions = [
            "Read", "Write", "Read", "Write", "Read", "Write", "Read", "Write",
        ];
        for (idx, phase) in cfg.phases.iter().enumerate() {
            assert_eq!(phase.short_label(), expected_labels[idx]);
            assert_eq!(phase.direction_label(), expected_directions[idx]);
            assert_eq!(phase.warmup_ms, 1_000);
            assert_eq!(phase.duration_ms, 5_000);
            assert_eq!(phase.passes, 3);
        }
        assert_eq!(cfg.phases[4].block_size_bytes, 4_096);
        assert_eq!(cfg.phases[4].queue_depth, 32);
        assert_eq!(cfg.phases[4].threads, 1);
    }

    #[test]
    fn mix_appends_third_phase_per_row() {
        let cfg = BenchPreset::Default.build_config_with_mix("/tmp/bench", Some(70));
        assert_eq!(cfg.phases.len(), 12);
        assert!(validate_config(&cfg).is_ok());
        for row in 0..4 {
            let base = row * 3;
            assert_eq!(cfg.phases[base].read_percent, 100);
            assert_eq!(cfg.phases[base + 1].read_percent, 0);
            assert_eq!(cfg.phases[base + 2].read_percent, 70);
            assert_eq!(cfg.phases[base + 2].direction_label(), "Mix 70/30");
            assert_eq!(
                cfg.phases[base + 2].short_label(),
                cfg.phases[base].short_label()
            );
        }
    }

    #[test]
    fn nvme_preset_specs_and_validation() {
        let cfg = BenchPreset::NvmeSsd.build_config("/tmp/bench");
        assert_eq!(cfg.phases.len(), 8);
        assert!(validate_config(&cfg).is_ok());
        let labels: Vec<String> = cfg.phases.iter().map(BenchPhaseSpec::short_label).collect();
        assert_eq!(
            labels,
            vec![
                "SEQ1M Q8T1",
                "SEQ1M Q8T1",
                "SEQ128K Q32T1",
                "SEQ128K Q32T1",
                "RND4K Q32T16",
                "RND4K Q32T16",
                "RND4K Q1T1",
                "RND4K Q1T1",
            ]
        );
        assert_eq!(cfg.phases[2].block_size_bytes, 131_072);
        assert_eq!(cfg.phases[4].threads, 16);
        assert_eq!(cfg.phases[4].queue_depth, 32);

        let with_mix = BenchPreset::NvmeSsd.build_config_with_mix("/tmp/bench", Some(50));
        assert_eq!(with_mix.phases.len(), 12);
        assert!(validate_config(&with_mix).is_ok());
    }

    #[test]
    fn peak_and_realworld_presets() {
        let peak = BenchPreset::Peak.build_config("/tmp/bench");
        assert_eq!(peak.phases.len(), 4);
        assert!(validate_config(&peak).is_ok());
        assert_eq!(peak.phases[0].short_label(), "SEQ1M Q8T1");
        assert_eq!(peak.phases[2].short_label(), "RND4K Q32T16");

        let real = BenchPreset::RealWorld.build_config("/tmp/bench");
        assert_eq!(real.phases.len(), 4);
        assert!(validate_config(&real).is_ok());
        assert_eq!(real.phases[0].short_label(), "SEQ1M Q1T1");
        assert_eq!(real.phases[2].short_label(), "RND4K Q1T1");
    }

    #[test]
    fn thermal_stress_is_16_gib_single_write_phase() {
        let cfg = BenchPreset::ThermalStress.build_config("/tmp/bench");
        assert_eq!(cfg.test_file_size_bytes, 16 * 1024 * 1024 * 1024);
        assert_eq!(cfg.phases.len(), 1);
        let phase = cfg.phases[0];
        assert_eq!(phase.short_label(), "SEQ1M Q8T1");
        assert_eq!(phase.direction_label(), "Write");
        assert_eq!(phase.read_percent, 0);
        assert_eq!(phase.warmup_ms, 0);
        assert_eq!(phase.duration_ms, 120_000);
        assert_eq!(phase.passes, 1);
        assert!(validate_config(&cfg).is_ok());

        let with_mix = BenchPreset::ThermalStress.build_config_with_mix("/tmp/bench", Some(70));
        assert_eq!(with_mix.phases.len(), 1);
        assert_eq!(with_mix.phases[0].read_percent, 0);
    }

    #[test]
    fn custom_preset_has_no_builtin_phases_and_fails_validation() {
        let cfg = BenchPreset::Custom.build_config("/tmp/bench");
        assert!(cfg.phases.is_empty());
        match validate_config(&cfg) {
            Err(DiskError::InvalidConfig(_)) => {}
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
        let with_mix = BenchPreset::Custom.build_config_with_mix("/tmp/bench", Some(70));
        assert!(with_mix.phases.is_empty());
    }

    #[test]
    fn names_labels_and_parsing_roundtrip() {
        assert_eq!(BenchPreset::default(), BenchPreset::Default);
        for preset in BenchPreset::ALL {
            assert_eq!(BenchPreset::from_cli_name(preset.cli_name()), Some(preset));
            assert!(!preset.label().is_empty());
            assert!(!preset.cli_name().is_empty());
        }
        assert_eq!(parse_preset("NVME"), Some(BenchPreset::NvmeSsd));
        assert_eq!(parse_preset("real-world"), Some(BenchPreset::RealWorld));
        assert_eq!(
            parse_preset("thermal_stress"),
            Some(BenchPreset::ThermalStress)
        );
        assert_eq!(parse_preset("nope"), None);
    }

    #[test]
    fn preset_alias_and_free_functions_work() {
        let preset: Preset = BenchPreset::RealWorld;
        let cfg = build_preset_config(preset, "/tmp/bench");
        assert_eq!(cfg.phases.len(), 4);
        let cfg = build_preset_config_with_mix(preset, "/tmp/bench", Some(30));
        assert_eq!(cfg.phases.len(), 6);
    }
}
