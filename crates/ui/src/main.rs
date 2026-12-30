//! Desktop GUI entry point for ferroDisc.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod icon;

use ferrodisc_core::{BenchBackend, SmartProvider};
use ferrodisc_ui::mock::{self, Mock};
use ferrodisc_ui::{App, theme};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "Usage: ferrodisc-ui [--mock]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliAction {
    Help,
    Version,
    Run { mock_mode: bool },
}

fn parse_args(args: &[String]) -> Result<CliAction, String> {
    let mut mock_mode = false;
    let mut help = false;
    let mut version = false;
    for arg in args {
        match arg.as_str() {
            "--mock" => {
                if mock_mode {
                    return Err("argument `--mock` was provided more than once".to_string());
                }
                mock_mode = true;
            }
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            other => return Err(format!("unrecognized argument `{other}`")),
        }
    }
    if help && version {
        return Err("arguments `--help` and `--version` cannot be combined".to_string());
    }
    if help {
        return Ok(CliAction::Help);
    }
    if version {
        return Ok(CliAction::Version);
    }
    Ok(CliAction::Run { mock_mode })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(CliAction::Help) => {
            println!(
                "ferroDisc desktop UI\n\n{USAGE}\n\n  --mock   Use deterministic mock drives, S.M.A.R.T., and benchmark data"
            );
            ExitCode::SUCCESS
        }
        Ok(CliAction::Version) => {
            println!("ferrodisc-ui {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}\nTry `ferrodisc-ui --help` for more information.");
            ExitCode::from(2)
        }
        Ok(CliAction::Run { mock_mode }) => {
            let options = eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default()
                    .with_icon(icon::app_icon())
                    .with_title("ferroDisc")
                    .with_inner_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
                    .with_min_inner_size(egui::vec2(
                        theme::MIN_WINDOW_WIDTH,
                        theme::MIN_WINDOW_HEIGHT,
                    )),
                ..Default::default()
            };
            let result = eframe::run_native(
                "ferroDisc",
                options,
                Box::new(move |cc| {
                    let app = if mock_mode {
                        App::new(cc, mock::bench_factory(), Arc::new(Mock::new()))
                    } else {
                        let smart: Arc<dyn SmartProvider> =
                            Arc::new(ferrodisc_smart::SmartOrchestrator::system_default());
                        App::new(
                            cc,
                            || -> Box<dyn BenchBackend> {
                                Box::new(ferrodisc_bench::BenchRunner::system_default())
                            },
                            smart,
                        )
                    };
                    Ok(Box::new(app))
                }),
            );
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: failed to start desktop UI: {error}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_only_documented_cli_arguments() {
        assert_eq!(
            parse_args(&args(&[])),
            Ok(CliAction::Run { mock_mode: false })
        );
        assert_eq!(
            parse_args(&args(&["--mock"])),
            Ok(CliAction::Run { mock_mode: true })
        );
        assert_eq!(parse_args(&args(&["--help"])), Ok(CliAction::Help));
        assert_eq!(parse_args(&args(&["-h"])), Ok(CliAction::Help));
        assert_eq!(parse_args(&args(&["--version"])), Ok(CliAction::Version));
        assert_eq!(parse_args(&args(&["-V"])), Ok(CliAction::Version));
    }

    #[test]
    fn rejects_unknown_or_misspelled_cli_arguments() {
        assert!(parse_args(&args(&["--moc"])).is_err());
        assert!(parse_args(&args(&["--mock", "--bogus"])).is_err());
        assert!(parse_args(&args(&["--help", "--moc"])).is_err());
        assert!(parse_args(&args(&["extra"])).is_err());
        assert!(parse_args(&args(&["--mock", "--mock"])).is_err());
    }
}
