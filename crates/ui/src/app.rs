use gpui::{
    div, prelude::*, px, size, App, AppContext, Bounds, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use gpui_platform::application;

use crate::theme::{APP_NAME, WINDOW_SIZE};

/// Starts the empty aster desktop window.
pub fn run() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| EmptyWindow),
        )
        .expect("open aster window");
        cx.activate(true);
    });
}

struct EmptyWindow;

impl gpui::Render for EmptyWindow {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
