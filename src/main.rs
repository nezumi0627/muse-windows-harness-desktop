//! Muse Windows Harness — desktop app (pure Rust + GPUI).
//!
//! Talks to the local `muse-win-harness api` HTTP server
//! (http://127.0.0.1:8765, token auth). If the API is not running, the app
//! tries to start `muse-win-harness api` as a child process.

use std::sync::{Arc, Mutex, RwLock};

use gpui::{App, AppContext, Bounds, KeyBinding, QuitMode, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;

use muse_windows_harness_desktop::api::ApiClient;
use muse_windows_harness_desktop::app::{AppView, FocusChatInput};
use muse_windows_harness_desktop::text_input::{self, text_input_bindings};

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys(text_input_bindings());
            cx.bind_keys([KeyBinding::new("cmd-q", text_input::Quit, None)]);
            cx.on_action(|_: &text_input::Quit, cx| cx.quit());
            // Ctrl+K focuses the chat input from anywhere in the window;
            // the action itself is handled by the app view.
            cx.bind_keys([KeyBinding::new("ctrl-k", FocusChatInput, None)]);

            let bounds = Bounds::centered(None, size(px(1160.0), px(700.0)), cx);
            let opening = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Muse Harness".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| {
                    let client = Arc::new(ApiClient::new());
                    let send_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                    let failed_send: Arc<
                        Mutex<Option<muse_windows_harness_desktop::app::FailedSend>>,
                    > = Arc::new(Mutex::new(None));
                    let current_session: Arc<RwLock<String>> =
                        Arc::new(RwLock::new("main".to_string()));
                    cx.new(|cx| AppView::new(cx, client, send_error, failed_send, current_session))
                },
            );
            cx.spawn(async move |cx| {
                if let Ok(window) = opening.await {
                    cx.update(|cx| {
                        let _ = window.update(cx, |view, window, cx| {
                            window.focus(&view.input_focus_handle(cx), cx);
                            cx.activate(true);
                        });
                    });
                }
            })
            .detach();
            cx.activate(true);
        });
}
