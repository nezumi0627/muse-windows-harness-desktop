//! Main application view: sidebar (status / serve / YOLO / sessions),
//! chat column, and activity panel. Flat single-colour design with one
//! accent colour, system font, native-style lists.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    ClickEvent, Context, Entity, Focusable, MouseButton, Render, Window, div, prelude::*, px, rgb,
};

use crate::api::{
    ActivityEntry, ApiClient, ApiError, ChatMessage, Status, try_spawn_api, wait_for_api,
};
use crate::text_input::TextInput;

// ---- palette: flat single colour + one accent ----
const BG: u32 = 0xffffff;
const PANEL: u32 = 0xf5f5f5;
const BORDER: u32 = 0xd9d9d9;
const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x666666;
const ACCENT: u32 = 0x2563eb;
const ACCENT_TEXT: u32 = 0xffffff;
const OK: u32 = 0x1a7f37;
const BAD: u32 = 0xc0392b;
const WARN_BG: u32 = 0xfdf3d7;
const WARN_BORDER: u32 = 0xd9a406;
const MUSE_BG: u32 = 0xeef4ff;

pub struct AppView {
    client: Arc<ApiClient>,
    input: Entity<TextInput>,
    focus_handle: gpui::FocusHandle,
    status: Option<Status>,
    status_error: Option<String>,
    messages: Vec<ChatMessage>,
    session: String,
    sessions: Vec<String>,
    activity: Vec<ActivityEntry>,
    yolo_confirm: bool,
    send_error: Arc<Mutex<Option<String>>>,
    current_session: Arc<RwLock<String>>,
}

impl AppView {
    pub fn new(
        cx: &mut Context<Self>,
        client: Arc<ApiClient>,
        send_error: Arc<Mutex<Option<String>>>,
        current_session: Arc<RwLock<String>>,
    ) -> Self {
        let submit_client = client.clone();
        let submit_session = current_session.clone();
        let submit_error = send_error.clone();
        let on_submit: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text: String| {
            let client = submit_client.clone();
            let session = submit_session.clone();
            let error_slot = submit_error.clone();
            std::thread::spawn(move || {
                let session = session
                    .read()
                    .map(|s| s.clone())
                    .unwrap_or_else(|_| "main".into());
                match client.send_chat(&text, &session) {
                    Ok(_) => {
                        if let Ok(mut slot) = error_slot.lock() {
                            *slot = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut slot) = error_slot.lock() {
                            *slot = Some(format!("送信に失敗しました: {e}"));
                        }
                    }
                }
            });
        });
        let input = cx.new(|cx| TextInput::new(cx, "Muse にメッセージを送る…", Some(on_submit)));
        let mut view = Self {
            client,
            input,
            focus_handle: cx.focus_handle(),
            status: None,
            status_error: None,
            messages: Vec::new(),
            session: "main".to_string(),
            sessions: vec!["main".to_string()],
            activity: Vec::new(),
            yolo_confirm: false,
            send_error,
            current_session,
        };
        view.start_polling(cx);
        view
    }

    /// Focus handle of the chat input, so `main` can focus it on open.
    pub fn input_focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    /// Poll /api/status, /api/messages and /api/activity every 2 seconds.
    /// If the API is not running, try once to start `muse-win-harness api`.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let current_session = self.current_session.clone();
        cx.spawn(async move |view, cx| {
            let mut spawn_attempted = false;
            loop {
                let (status, messages, activity) = {
                    let client = client.clone();
                    let current_session = current_session.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let status = client.status();
                            let session = current_session
                                .read()
                                .map(|s| s.clone())
                                .unwrap_or_else(|_| "main".into());
                            let messages = client.messages(&session, None);
                            let activity = client.activity();
                            (status, messages, activity)
                        })
                        .await
                };
                let _ = view.update(cx, |view, cx| {
                    match status {
                        Ok(status) => {
                            view.status = Some(status);
                            view.status_error = None;
                        }
                        Err(e) => {
                            view.status = None;
                            view.status_error = Some(match &e {
                                ApiError::Unreachable(_) => {
                                    "APIに接続できません。`muse-win-harness api` が起動していません。"
                                        .to_string()
                                }
                                other => other.to_string(),
                            });
                            if matches!(e, ApiError::Unreachable(_)) && !spawn_attempted {
                                spawn_attempted = true;
                                let client = view.client.clone();
                                std::thread::spawn(move || {
                                    if try_spawn_api().is_ok() {
                                        if wait_for_api(&client, Duration::from_secs(10)) {
                                            client.refresh_token();
                                        }
                                    }
                                });
                            }
                        }
                    }
                    if let Ok(messages) = messages {
                        view.messages = messages;
                    }
                    if let Ok(activity) = activity {
                        view.activity = activity;
                    }
                    cx.notify();
                });
                cx.background_executor()
                    .timer(Duration::from_secs(2))
                    .await;
            }
        })
        .detach();
    }

    fn on_serve_toggle(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let want_start = !self
            .status
            .as_ref()
            .map(|s| s.serve_running)
            .unwrap_or(false);
        let yolo = self.status.as_ref().map(|s| s.yolo).unwrap_or(false);
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if want_start {
                        client.serve_start(yolo).map(|(running, _)| running)
                    } else {
                        client.serve_stop()
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(running) => {
                        if let Some(status) = &mut view.status {
                            status.serve_running = running;
                        }
                        view.status_error = None;
                    }
                    Err(e) => view.status_error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_yolo_toggle(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.status.as_ref().map(|s| s.yolo).unwrap_or(false);
        if !enabled {
            // Ask for confirmation before enabling YOLO.
            self.yolo_confirm = true;
            cx.notify();
            return;
        }
        self.set_yolo(false, cx);
    }

    fn on_yolo_confirm(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.yolo_confirm = false;
        self.set_yolo(true, cx);
    }

    fn on_yolo_cancel(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.yolo_confirm = false;
        cx.notify();
    }

    fn set_yolo(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.set_yolo(enabled) })
                .await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(yolo) => {
                        if let Some(status) = &mut view.status {
                            status.yolo = yolo;
                        }
                        view.status_error = None;
                    }
                    Err(e) => view.status_error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_new_session(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let id = format!("chat-{secs}");
        self.sessions.push(id.clone());
        self.switch_session(&id, cx);
    }

    fn switch_session(&mut self, id: &str, cx: &mut Context<Self>) {
        self.session = id.to_string();
        self.messages.clear();
        if let Ok(mut current) = self.current_session.write() {
            *current = id.to_string();
        }
        cx.notify();
    }

    fn status_row(label: &str, value: &str, good: Option<bool>) -> gpui::Div {
        let color = match good {
            Some(true) => rgb(OK),
            Some(false) => rgb(BAD),
            None => rgb(MUTED),
        };
        div()
            .flex()
            .flex_row()
            .justify_between()
            .child(div().text_color(rgb(MUTED)).child(label.to_string()))
            .child(div().text_color(color).child(value.to_string()))
    }
}

impl gpui::Focusable for AppView {
    fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

fn message_bubble(msg: &ChatMessage) -> gpui::Div {
    let is_muse = msg.role == "muse";
    let label = if is_muse { "Muse" } else { "あなた" };
    let mut bubble = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER));
    if is_muse {
        bubble = bubble.bg(rgb(MUSE_BG));
    } else {
        bubble = bubble.bg(rgb(BG));
    }
    bubble = bubble.child(
        div()
            .flex()
            .flex_row()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .text_color(if is_muse { rgb(ACCENT) } else { rgb(MUTED) })
                    .child(label.to_string()),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(msg.ts.clone())),
    );
    for line in msg.text.lines() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(rgb(TEXT))
                .child(line.to_string()),
        );
    }
    if msg.text.is_empty() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(rgb(MUTED))
                .child("(空のメッセージ)"),
        );
    }
    bubble
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status.clone();
        let serve_running = status.as_ref().map(|s| s.serve_running).unwrap_or(false);
        let yolo = status.as_ref().map(|s| s.yolo).unwrap_or(false);

        // ---- sidebar ----
        let mut sidebar = div()
            .flex()
            .flex_col()
            .w(px(220.))
            .h_full()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(BORDER))
            .p_3()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(TEXT))
                    .child("Muse Harness".to_string()),
            )
            .child(
                div().flex().flex_col().gap_1().child(match &status {
                    Some(s) => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Self::status_row(
                            "ペアリング",
                            if s.paired { "済み" } else { "未完了" },
                            Some(s.paired),
                        ))
                        .child(Self::status_row(
                            "VM接続",
                            if s.vm_connected {
                                "接続中"
                            } else {
                                "未接続"
                            },
                            Some(s.vm_connected),
                        ))
                        .child(Self::status_row(
                            "serve",
                            if s.serve_running {
                                "実行中"
                            } else {
                                "停止中"
                            },
                            None,
                        ))
                        .child(Self::status_row(
                            "YOLO",
                            if s.yolo { "有効" } else { "無効" },
                            if s.yolo { Some(false) } else { Some(true) },
                        ))
                        .child(Self::status_row(
                            "バージョン",
                            if s.version.is_empty() {
                                "-"
                            } else {
                                &s.version
                            },
                            None,
                        )),
                    None => div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("状態を取得できません"),
                }),
            );

        // serve start/stop button
        sidebar = sidebar.child(
            div()
                .id("serve-toggle")
                .px_3()
                .py_2()
                .rounded_md()
                .bg(if serve_running { rgb(BAD) } else { rgb(ACCENT) })
                .text_color(rgb(ACCENT_TEXT))
                .cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(Self::on_serve_toggle))
                .child(if serve_running {
                    "serve を停止"
                } else {
                    "serve を開始"
                }),
        );

        // YOLO toggle + warning
        sidebar = sidebar.child(
            div()
                .id("yolo-toggle")
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(if yolo { rgb(BAD) } else { rgb(BORDER) })
                .bg(if yolo { rgb(WARN_BG) } else { rgb(BG) })
                .text_color(rgb(TEXT))
                .cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(Self::on_yolo_toggle))
                .child(format!(
                    "YOLO: {}",
                    if yolo {
                        "有効（クリックで無効化）"
                    } else {
                        "無効"
                    }
                )),
        );
        if self.yolo_confirm {
            sidebar = sidebar.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(WARN_BORDER))
                    .bg(rgb(WARN_BG))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child("YOLOを有効にすると、Museが確認なしでコマンドを実行します。取り消しできない操作が実行される可能性があります。"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                div()
                                    .id("yolo-confirm")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(BAD))
                                    .text_color(rgb(ACCENT_TEXT))
                                    .cursor_pointer()
                                    .on_click(cx.listener(Self::on_yolo_confirm))
                                    .child("有効にする"),
                            )
                            .child(
                                div()
                                    .id("yolo-cancel")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(BORDER))
                                    .bg(rgb(BG))
                                    .cursor_pointer()
                                    .on_click(cx.listener(Self::on_yolo_cancel))
                                    .child("キャンセル"),
                            ),
                    ),
            );
        }

        // sessions
        let mut session_list = div().flex().flex_col().gap_1().child(
            div()
                .text_sm()
                .text_color(rgb(MUTED))
                .child("チャット".to_string()),
        );
        for id in self.sessions.clone() {
            let active = id == self.session;
            let id_clone = id.clone();
            session_list = session_list.child(
                div()
                    .id(format!("session-{id}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(if active { rgb(ACCENT) } else { rgb(PANEL) })
                    .text_color(if active { rgb(ACCENT_TEXT) } else { rgb(TEXT) })
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        view.switch_session(&id_clone, cx);
                    }))
                    .child(id.clone()),
            );
        }
        session_list = session_list.child(
            div()
                .id("new-session")
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(BG))
                .cursor_pointer()
                .on_click(cx.listener(Self::on_new_session))
                .child("＋ 新規チャット"),
        );
        sidebar = sidebar.child(session_list);

        // error / status message at the bottom of the sidebar
        let error_text = self
            .status_error
            .clone()
            .or_else(|| self.send_error.lock().ok().and_then(|g| g.clone()));
        if let Some(err) = error_text {
            sidebar = sidebar.child(div().text_sm().text_color(rgb(BAD)).child(err));
        }

        // ---- chat column ----
        let mut chat = div().flex().flex_col().flex_1().h_full().bg(rgb(BG));
        let mut list = div()
            .id("chat-list")
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .p_3()
            .gap_2();
        if self.messages.is_empty() {
            list = list.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("まだメッセージがありません。Muse に話しかけてください。"),
            );
        } else {
            for msg in &self.messages {
                list = list.child(message_bubble(msg));
            }
        }
        chat = chat.child(list);
        chat = chat.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex_1()
                        .border_1()
                        .border_color(rgb(BORDER))
                        .rounded_md()
                        .child(self.input.clone()),
                )
                .child(
                    div()
                        .id("send-button")
                        .px_4()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(ACCENT))
                        .text_color(rgb(ACCENT_TEXT))
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.85))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                let text = view.input.read(cx).text();
                                if text.trim().is_empty() {
                                    return;
                                }
                                view.input.update(cx, |input, cx| {
                                    input.clear(window, cx);
                                });
                                // Reuse the same submit path as Enter.
                                let client = view.client.clone();
                                let session = view.current_session.clone();
                                let error_slot = view.send_error.clone();
                                std::thread::spawn(move || {
                                    let session = session
                                        .read()
                                        .map(|s| s.clone())
                                        .unwrap_or_else(|_| "main".into());
                                    match client.send_chat(&text, &session) {
                                        Ok(_) => {
                                            if let Ok(mut slot) = error_slot.lock() {
                                                *slot = None;
                                            }
                                        }
                                        Err(e) => {
                                            if let Ok(mut slot) = error_slot.lock() {
                                                *slot = Some(format!("送信に失敗しました: {e}"));
                                            }
                                        }
                                    }
                                });
                            }),
                        )
                        .child("送信"),
                ),
        );

        // ---- activity panel ----
        let mut activity_panel = div()
            .flex()
            .flex_col()
            .w(px(280.))
            .h_full()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(BORDER))
            .p_3()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(TEXT))
                    .child("アクティビティ".to_string()),
            );
        if self.activity.is_empty() {
            activity_panel = activity_panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("まだアクティビティがありません。"),
            );
        } else {
            let mut list = div()
                .id("activity-list")
                .flex()
                .flex_col()
                .flex_1()
                .overflow_y_scroll()
                .gap_2();
            for entry in self.activity.iter().rev() {
                let result: String = entry.result.chars().take(120).collect();
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(BG))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .child(entry.command.clone()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(if entry.ok { rgb(OK) } else { rgb(BAD) })
                                        .child(if entry.ok { "成功" } else { "失敗" }),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(entry.ts.clone()),
                        )
                        .child(div().text_sm().text_color(rgb(TEXT)).child(result)),
                );
            }
            activity_panel = activity_panel.child(list);
        }

        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(sidebar)
            .child(chat)
            .child(activity_panel)
    }
}
