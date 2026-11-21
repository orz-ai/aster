use gpui::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};
use gpui_platform::application;

use crate::{dashboard::Dashboard, theme::WINDOW_SIZE};

/// Starts the Harness desktop application.
pub fn run() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Dashboard::default()),
        )
        .expect("open Harness window");
        cx.activate(true);
    });
}
