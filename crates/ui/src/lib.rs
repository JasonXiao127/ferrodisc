//! ferroDisc desktop UI library.

pub mod app;
pub mod fonts;
pub mod mock;
pub mod sandbox;
pub mod settings;
pub mod state;
pub mod theme;
pub mod ui_fmt;
pub mod widgets;
pub mod worker;

pub use app::App;
pub use mock::{Mock, MockBench, MockScenario};
pub use theme::ThemeMode;
pub use worker::{AppEvent, BenchFactory, ExportKind, UiCommand, Worker};
