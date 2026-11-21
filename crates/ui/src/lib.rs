//! GPUI presentation layer for Harness.

mod app;
mod components;
mod dashboard;
mod events;
mod theme;

pub use app::run;

pub fn app_name() -> &'static str {
    theme::APP_NAME
}
