//! Desktop application scaffold.

mod app;
mod theme;

pub use app::run;

pub fn app_name() -> &'static str {
    theme::APP_NAME
}
