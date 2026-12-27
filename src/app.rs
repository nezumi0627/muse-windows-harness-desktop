//! Main application view: sidebar (status / serve / YOLO / sessions),
//! chat column, and activity panel. Flat single-colour design with one
//! accent colour, system font, native-style lists.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    ClickEvent, Context, Div, Entity, Focusable, FontWeight, MouseButton, Pixels, Render,
    ScrollHandle, Stateful, Window, div, prelude::*, px, relative, rgb,
};

use crate::api::{
    ActivityEntry, ApiClient, ApiError, ChatMessage, ProbeResult, SessionInfo, Status,
    try_spawn_api, wait_for_api,
};
use crate::call::{CallKind, CallManager, CallPhase};
use crate::eventlog::{EventLog, now_hhmmss};
use crate::state::{AppState, ThemeMode};
use crate::text_input::TextInput;

/// Flat single colour + one accent. `accent_soft` is the tinted accent
/// used for selected rows and Muse bubbles; `hover` is the row hover
/// colour; `on_accent_muted` is secondary text on a filled accent surface.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub panel: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub on_accent_muted: u32,
    pub accent_soft: u32,
    pub hover: u32,
    pub ok: u32,
    pub bad: u32,
    pub warn_bg: u32,
    pub warn_border: u32,
}

const LIGHT_THEME: Theme = Theme {
    bg: 0xffffff,
    panel: 0xf5f5f5,
    border: 0xe3e3e3,
    text: 0x1a1a1a,
    muted: 0x666666,
    accent: 0x2563eb,
    accent_text: 0xffffff,
    on_accent_muted: 0xc7d7fe,
    accent_soft: 0xeef4ff,
    hover: 0xeeeeee,
    ok: 0x1a7f37,
    bad: 0xc0392b,
    warn_bg: 0xfdf3d7,
    warn_border: 0xd9a406,
};

const DARK_THEME: Theme = Theme {
    bg: 0x1e1e1e,
    panel: 0x252526,
    border: 0x333333,
    text: 0xe8e8e8,
    muted: 0x9e9e9e,
    accent: 0x3b82f6,
    accent_text: 0xffffff,
    on_accent_muted: 0xa8c4fa,
    accent_soft: 0x1f2c47,
    hover: 0x2c2c2c,
    ok: 0x3fb950,
    bad: 0xf85149,
    warn_bg: 0x3d2f04,
    warn_border: 0xd9a406,
};

fn theme_colors(mode: ThemeMode) -> Theme {
    match mode {
        ThemeMode::Light => LIGHT_THEME,
        ThemeMode::Dark => DARK_THEME,
    }
}

/// A send that failed, kept so the user can retry it.
#[derive(Debug, Clone)]
pub struct FailedSend {
    pub text: String,
    pub session: String,
}
/// Send `text` to `session` on a worker thread. On success both shared
/// slots are cleared; on failure the error slot is set and the message is
/// kept in the retry slot.
fn spawn_send(
    client: Arc<ApiClient>,
    error_slot: Arc<Mutex<Option<String>>>,
    retry_slot: Arc<Mutex<Option<FailedSend>>>,
    text: String,
    session: String,
) {
    std::thread::spawn(move || match client.send_chat(&text, &session) {
        Ok(_) => {
            if let Ok(mut slot) = error_slot.lock() {
                *slot = None;
            }
            if let Ok(mut slot) = retry_slot.lock() {
                *slot = None;
            }
        }
        Err(e) => {
            if let Ok(mut slot) = error_slot.lock() {
                *slot = Some(format!("送信に失敗しました（{}）: {e}", now_hhmmss()));
            }
            if let Ok(mut slot) = retry_slot.lock() {
                *slot = Some(FailedSend {
                    text: text.clone(),
                    session: session.clone(),
                });
            }
        }
    });
}

/// Merge freshly fetched messages into the list we already show.
///
/// - Diff fetch (`is_diff`): append only messages we have not seen yet
///   (matched by id; empty ids are always treated as new).
/// - Full fetch: replace the list outright.
/// Returns true when at least one unseen message arrived. The server may
/// answer a diff fetch with the full list (e.g. the `since` id is gone
/// after an API restart); de-duplication by id covers that case.
fn merge_messages(
    existing: &mut Vec<ChatMessage>,
    fetched: Vec<ChatMessage>,
    is_diff: bool,
) -> bool {
    if is_diff {
        let mut added = false;
        for msg in fetched {
            let known = !msg.id.is_empty() && existing.iter().any(|m| m.id == msg.id);
            if !known {
                existing.push(msg);
                added = true;
            }
        }
        added
    } else {
        let added = fetched
            .iter()
            .any(|m| !m.id.is_empty() && !existing.iter().any(|e| e.id == m.id))
            || (!fetched.is_empty() && existing.is_empty());
        *existing = fetched;
        added
    }
}

/// True when the chat list is scrolled to (or near) the bottom, so new
/// messages may pull it down without yanking a user who is reading history.
/// `offset` is negative-or-zero (0 at the top, `-max_offset` at the bottom).
fn is_near_bottom(offset: Pixels, max_offset: Pixels) -> bool {
    offset + max_offset < px(24.)
}

/// A session action requested from a sidebar text field (Enter key).
/// Button clicks call `handle_session_request` directly; Enter submits
/// queue the request here and the poll loop drains it (at most ~2 s later).
#[derive(Debug, Clone)]
enum SessionRequest {
    Create(Option<String>),
    Rename(String),
    CheckExists(String),
}

/// Source badge label for a session row.
fn source_badge(source: &str) -> &'static str {
    match source {
        "main" => "メイン",
        "local" => "ローカル",
        "remote" => "取得済み一覧",
        _ => "その他",
    }
}

/// Display title of a session: the title when set, otherwise the id.
fn session_display_title(info: &SessionInfo) -> String {
    if info.title.trim().is_empty() {
        info.id.clone()
    } else {
        info.title.clone()
    }
}

pub struct AppView {
    client: Arc<ApiClient>,
    input: Entity<TextInput>,
    focus_handle: gpui::FocusHandle,
    status: Option<Status>,
    status_error: Option<String>,
    messages: Vec<ChatMessage>,
    last_message_id: Option<String>,
    chat_scroll: ScrollHandle,
    session: String,
    sessions: Vec<String>,
    /// Sessions reported by `GET /api/sessions` (v0.5.0), refreshed by polling.
    session_infos: Vec<SessionInfo>,
    /// Sessions found by the last probe (`POST /api/sessions/probe`).
    remote_sessions: Vec<SessionInfo>,
    /// Title for a new session (empty = auto-generated).
    new_title_input: Entity<TextInput>,
    /// New title for the current session.
    rename_input: Entity<TextInput>,
    /// Session id to check with `GET /api/sessions/{id}/exists`.
    exists_input: Entity<TextInput>,
    /// Requests queued by Enter in the sidebar fields.
    session_requests: Arc<Mutex<Vec<SessionRequest>>>,
    /// A probe (`POST /api/sessions/probe`) is running.
    probing: bool,
    probe_result: Option<ProbeResult>,
    probe_error: Option<String>,
    /// (checked id, exists) from the last existence check.
    exists_result: Option<(String, bool)>,
    activity: Vec<ActivityEntry>,
    yolo_confirm: bool,
    theme: ThemeMode,
    send_error: Arc<Mutex<Option<String>>>,
    failed_send: Arc<Mutex<Option<FailedSend>>>,
    current_session: Arc<RwLock<String>>,
    call: CallManager,
    log: EventLog,
    /// Consecutive failed polls since the last successful one.
    api_failures: u32,
    /// When the current outage started, if the API is down.
    api_down_since: Option<Instant>,
    /// Last poll error (message, HH:MM:SS) for the error display.
    last_poll_error: Option<(String, String)>,
    /// How many times the auto-start of `muse-win-harness api` was tried.
    api_spawn_attempts: u32,
    /// When the auto-start was last tried (retried at most every 30 s).
    last_api_spawn: Option<Instant>,
    /// HH:MM:SS of the last successful poll.
    api_last_ok: Option<String>,
}

impl AppView {
    pub fn new(
        cx: &mut Context<Self>,
        client: Arc<ApiClient>,
        send_error: Arc<Mutex<Option<String>>>,
        failed_send: Arc<Mutex<Option<FailedSend>>>,
        current_session: Arc<RwLock<String>>,
    ) -> Self {
        // Restore the previous run's sessions / current session / theme.
        let saved = AppState::load();
        let theme = saved.theme;
        let sessions = saved.sessions;
        let session = saved.current_session.clone();
        if let Ok(mut current) = current_session.write() {
            *current = session.clone();
        }

        let submit_client = client.clone();
        let submit_session = current_session.clone();
        let submit_error = send_error.clone();
        let submit_retry = failed_send.clone();
        let on_submit: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text: String| {
            let session = submit_session
                .read()
                .map(|s| s.clone())
                .unwrap_or_else(|_| "main".into());
            spawn_send(
                submit_client.clone(),
                submit_error.clone(),
                submit_retry.clone(),
                text,
                session,
            );
        });
        let input = cx.new(|cx| TextInput::new(cx, "Muse にメッセージを送る…", Some(on_submit)));
        let colors = theme_colors(theme);
        input.update(cx, |input, _| {
            input.set_colors(colors.bg, colors.accent, colors.muted)
        });
        // Sidebar fields. Enter queues a request; the poll loop drains the
        // queue (buttons call the same handlers directly).
        let session_requests: Arc<Mutex<Vec<SessionRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let mk_request_input = |cx: &mut Context<Self>,
                                placeholder: &str,
                                make: fn(String) -> SessionRequest,
                                queue: Arc<Mutex<Vec<SessionRequest>>>|
         -> Entity<TextInput> {
            let on_submit: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text: String| {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                if let Ok(mut q) = queue.lock() {
                    q.push(make(text));
                }
            });
            let entity = cx.new(|cx| TextInput::new(cx, placeholder, Some(on_submit)));
            let colors = theme_colors(theme);
            entity.update(cx, |input, _| {
                input.set_colors(colors.bg, colors.accent, colors.muted)
            });
            entity
        };
        let new_title_input = mk_request_input(
            cx,
            "新しいチャットのタイトル",
            |t| SessionRequest::Create(Some(t)),
            session_requests.clone(),
        );
        let rename_input = mk_request_input(
            cx,
            "新しい名前",
            SessionRequest::Rename,
            session_requests.clone(),
        );
        let exists_input = mk_request_input(
            cx,
            "チャットUUIDなどを貼り付け",
            SessionRequest::CheckExists,
            session_requests.clone(),
        );
        let log = EventLog::new();
        let call = CallManager::new(log.clone());
        let mut view = Self {
            client,
            input,
            focus_handle: cx.focus_handle(),
            status: None,
            status_error: None,
            messages: Vec::new(),
            last_message_id: None,
            chat_scroll: ScrollHandle::new(),
            session,
            sessions,
            session_infos: Vec::new(),
            remote_sessions: Vec::new(),
            new_title_input,
            rename_input,
            exists_input,
            session_requests,
            probing: false,
            probe_result: None,
            probe_error: None,
            exists_result: None,
            activity: Vec::new(),
            yolo_confirm: false,
            theme,
            send_error,
            failed_send,
            current_session,
            call,
            log,
            api_failures: 0,
            api_down_since: None,
            last_poll_error: None,
            api_spawn_attempts: 0,
            last_api_spawn: None,
            api_last_ok: None,
        };
        view.start_polling(cx);
        view
    }

    /// Focus handle of the chat input, so `main` can focus it on open.
    pub fn input_focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    fn theme(&self) -> Theme {
        theme_colors(self.theme)
    }

    /// Persist sessions / current session / theme for the next run.
    fn save_state(&self) {
        AppState {
            theme: self.theme,
            sessions: self.sessions.clone(),
            current_session: self.session.clone(),
        }
        .save();
    }

    fn is_chat_at_bottom(&self) -> bool {
        is_near_bottom(self.chat_scroll.offset().y, self.chat_scroll.max_offset().y)
    }

    /// Poll /api/status, /api/messages and /api/activity every 2 seconds.
    /// Messages are fetched incrementally: after the first full fetch, only
    /// messages after the last seen message id are requested (`since`).
    /// If the API is not running, try to start `muse-win-harness api`,
    /// and keep retrying that (at most every 30 s) until it answers, so a
    /// later API restart is picked up without relaunching the app.
    /// Outages are counted and timestamped in the sidebar and the log, so
    /// the user can tell how long the API has been down and what failed.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |view, cx| {
            loop {
                // Read the session and the diff cursor from the view first.
                let Ok((session, since)) =
                    view.update(cx, |view, _| (view.session.clone(), view.last_message_id.clone()))
                else {
                    break;
                };
                let (status, messages, activity, session_infos) = {
                    let client = client.clone();
                    let session = session.clone();
                    let since = since.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let status = client.status();
                            let messages = client.messages(&session, since.as_deref());
                            let activity = client.activity();
                            let session_infos = client.list_sessions();
                            (status, messages, activity, session_infos)
                        })
                        .await
                };
                let _ = view.update(cx, |view, cx| {
                    // Requests queued by Enter in the sidebar fields.
                    let queued = view
                        .session_requests
                        .lock()
                        .ok()
                        .map(|mut q| std::mem::take(&mut *q))
                        .unwrap_or_default();
                    for req in queued {
                        view.handle_session_request(req, cx);
                    }
                    if let Ok(infos) = session_infos {
                        view.session_infos = infos;
                    }
                    match status {
                        Ok(status) => {
                            if view.api_failures > 0 {
                                view.log.push(format!(
                                    "APIに再接続しました（{}回失敗のあと）",
                                    view.api_failures
                                ));
                            }
                            view.status = Some(status);
                            view.status_error = None;
                            view.api_failures = 0;
                            view.api_down_since = None;
                            view.last_poll_error = None;
                            view.api_spawn_attempts = 0;
                            view.api_last_ok = Some(now_hhmmss());
                        }
                        Err(e) => {
                            view.status = None;
                            view.api_failures += 1;
                            let now = now_hhmmss();
                            if view.api_down_since.is_none() {
                                view.api_down_since = Some(Instant::now());
                                view.log.push(format!("APIへの接続が切れました: {e}"));
                            }
                            view.last_poll_error = Some((e.to_string(), now.clone()));
                            view.status_error = Some(match &e {
                                ApiError::Unreachable(_) => format!(
                                    "APIに接続できません（{}回目・最終確認 {}）。`muse-win-harness api` が起動していません。自動起動を試みています。",
                                    view.api_failures, now
                                ),
                                ApiError::Unauthorized => format!(
                                    "APIトークンが無効です（最終確認 {}）。トークンファイルを確認してください。",
                                    now
                                ),
                                other => format!("APIエラー（最終確認 {}）: {}", now, other),
                            });
                            if matches!(e, ApiError::Unreachable(_)) {
                                let retry_due = view
                                    .last_api_spawn
                                    .map(|t| t.elapsed() > Duration::from_secs(30))
                                    .unwrap_or(true);
                                if retry_due {
                                    view.last_api_spawn = Some(Instant::now());
                                    view.api_spawn_attempts += 1;
                                    let attempt = view.api_spawn_attempts;
                                    view.log.push(format!(
                                        "APIの自動起動を試みます（{attempt}回目）"
                                    ));
                                    let client = view.client.clone();
                                    let log = view.log.clone();
                                    std::thread::spawn(move || {
                                        match try_spawn_api() {
                                            Ok(_) => {
                                                if wait_for_api(&client, Duration::from_secs(10)) {
                                                    client.refresh_token();
                                                    log.push("APIの自動起動に成功しました");
                                                } else {
                                                    log.push(
                                                        "APIの自動起動に失敗しました: 10秒以内に応答がありませんでした",
                                                    );
                                                }
                                            }
                                            Err(err) => log.push(format!(
                                                "APIの自動起動に失敗しました: {err}"
                                            )),
                                        }
                                    });
                                }
                            }
                        }
                    }
                    if let Ok(fetched) = messages {
                        // Drop the result if the user switched sessions mid-flight.
                        if session == view.session {
                            let was_at_bottom = view.is_chat_at_bottom();
                            let had_messages = !view.messages.is_empty();
                            let added =
                                merge_messages(&mut view.messages, fetched, since.is_some());
                            view.last_message_id =
                                view.messages.last().map(|m| m.id.clone());
                            if added && (was_at_bottom || !had_messages) {
                                view.chat_scroll.scroll_to_bottom();
                            }
                        }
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

    fn on_theme_toggle(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.theme = match self.theme {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        };
        let colors = self.theme();
        self.input.update(cx, |input, _| {
            input.set_colors(colors.bg, colors.accent, colors.muted)
        });
        self.new_title_input.update(cx, |input, _| {
            input.set_colors(colors.bg, colors.accent, colors.muted)
        });
        self.rename_input.update(cx, |input, _| {
            input.set_colors(colors.bg, colors.accent, colors.muted)
        });
        self.exists_input.update(cx, |input, _| {
            input.set_colors(colors.bg, colors.accent, colors.muted)
        });
        self.save_state();
        cx.notify();
    }

    fn on_call_start(&mut self, kind: CallKind, cx: &mut Context<Self>) {
        if let Err(e) = self.call.start(kind) {
            self.status_error = Some(e.clone());
            self.log.push(format!("通話の開始に失敗しました: {e}"));
        }
        cx.notify();
    }

    fn on_call_start_voice(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.on_call_start(CallKind::Voice, cx);
    }

    fn on_call_start_video(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.on_call_start(CallKind::Video, cx);
    }

    fn on_call_end(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.call.end();
        cx.notify();
    }

    fn on_call_dismiss(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.call.dismiss_error();
        cx.notify();
    }

    fn on_retry_send(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(failed) = self
            .failed_send
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            return;
        };
        spawn_send(
            self.client.clone(),
            self.send_error.clone(),
            self.failed_send.clone(),
            failed.text,
            failed.session,
        );
        cx.notify();
    }

    /// Create a session from the title field (empty title = auto-generated
    /// by the harness) and switch to it. Falls back to a local id when the
    /// harness has no `/api/sessions` endpoint yet (pre-v0.5.0).
    fn on_new_session(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.new_title_input.read(cx).text();
        self.new_title_input
            .update(cx, |input, cx| input.clear(window, cx));
        let title = title.trim().to_string();
        self.handle_session_request(
            SessionRequest::Create(if title.is_empty() { None } else { Some(title) }),
            cx,
        );
    }

    /// Rename the current session to the text in the rename field.
    fn on_rename_session(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.rename_input.read(cx).text();
        self.rename_input
            .update(cx, |input, cx| input.clear(window, cx));
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        self.handle_session_request(SessionRequest::Rename(title), cx);
    }

    /// Check whether the id in the exists field is a known session.
    fn on_check_exists(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.exists_input.read(cx).text();
        let id = id.trim().to_string();
        if id.is_empty() {
            return;
        }
        self.handle_session_request(SessionRequest::CheckExists(id), cx);
    }

    /// Run a session probe (`POST /api/sessions/probe`) and show the result.
    /// While probing the button is disabled (guarded here and dimmed in
    /// the render).
    fn on_probe_sessions(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.probing {
            return;
        }
        self.probing = true;
        self.probe_error = None;
        self.probe_result = None;
        let client = self.client.clone();
        let session = self.session.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.probe_sessions(Some(&session)) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.probing = false;
                match result {
                    Ok(result) => {
                        view.remote_sessions = result.remote_sessions.clone().unwrap_or_default();
                        let found = view.remote_sessions.len();
                        if found > 0 {
                            view.log
                                .push(format!("一覧取得で {found}件のセッションが見つかりました"));
                        } else {
                            view.log
                                .push("一覧取得: 一覧APIは見つかりませんでした".to_string());
                        }
                        view.probe_result = Some(result);
                    }
                    Err(e) => {
                        view.probe_error = Some(e.to_string());
                        view.log.push(format!("一覧取得に失敗しました: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Execute a session request on a worker thread and apply the outcome
    /// on the UI thread. Used by the sidebar buttons directly and by the
    /// poll loop for requests queued with Enter.
    fn handle_session_request(&mut self, req: SessionRequest, cx: &mut Context<Self>) {
        match req {
            SessionRequest::Create(title) => {
                let client = self.client.clone();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let created = client.create_session(title.as_deref())?;
                            let list = client.list_sessions().unwrap_or_default();
                            Ok::<_, ApiError>((created, list))
                        })
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        match result {
                            Ok((created, list)) => {
                                view.session_infos = list;
                                let title = session_display_title(&created);
                                view.log.push(format!("セッションを作成しました: {title}"));
                                view.switch_session(&created.id, cx);
                            }
                            Err(e) => {
                                // Old harness without the endpoint: keep the
                                // previous local-only behaviour.
                                let secs = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                let id = format!("chat-{secs}");
                                view.sessions.push(id.clone());
                                view.log.push(format!(
                                    "APIでの作成に失敗したためローカルで作成しました: {e}"
                                ));
                                view.switch_session(&id, cx);
                            }
                        }
                    });
                })
                .detach();
            }
            SessionRequest::Rename(title) => {
                let id = self.session.clone();
                let client = self.client.clone();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let renamed = client.rename_session(&id, &title)?;
                            let list = client.list_sessions().unwrap_or_default();
                            Ok::<_, ApiError>((renamed, list))
                        })
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        match result {
                            Ok((renamed, list)) => {
                                view.session_infos = list;
                                view.log.push(format!(
                                    "名前を変更しました: {}",
                                    session_display_title(&renamed)
                                ));
                            }
                            Err(e) => {
                                view.status_error = Some(format!("名前の変更に失敗しました: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            SessionRequest::CheckExists(id) => {
                let client = self.client.clone();
                let id_for_result = id.clone();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { client.session_exists(&id) })
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        match result {
                            Ok(exists) => {
                                view.exists_result = Some((id_for_result, exists));
                                view.status_error = None;
                            }
                            Err(e) => {
                                view.exists_result = None;
                                view.status_error = Some(format!("存在確認に失敗しました: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn switch_session(&mut self, id: &str, cx: &mut Context<Self>) {
        self.session = id.to_string();
        self.messages.clear();
        self.last_message_id = None;
        if !self.sessions.contains(&id.to_string()) {
            self.sessions.push(id.to_string());
        }
        if let Ok(mut current) = self.current_session.write() {
            *current = id.to_string();
        }
        self.save_state();
        cx.notify();
    }

    fn status_row(theme: &Theme, label: &str, value: &str, good: Option<bool>) -> gpui::Div {
        let color = match good {
            Some(true) => rgb(theme.ok),
            Some(false) => rgb(theme.bad),
            None => rgb(theme.muted),
        };
        div()
            .flex()
            .flex_row()
            .justify_between()
            .child(div().text_color(rgb(theme.muted)).child(label.to_string()))
            .child(div().text_color(color).child(value.to_string()))
    }

    /// One session row: title, message count and source (except main).
    /// The selected row is a tinted accent; other rows are flat with a
    /// hover colour. `element_id` must be unique across the list.
    fn session_row(
        &self,
        cx: &mut Context<Self>,
        element_id: String,
        id: &str,
        title: &str,
        message_count: u64,
        source: &str,
    ) -> Stateful<Div> {
        let t = self.theme();
        let active = id == self.session;
        let id_clone = id.to_string();
        let mut row = div()
            .id(element_id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                view.switch_session(&id_clone, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { rgb(t.accent) } else { rgb(t.text) })
                    .child(title.to_string()),
            );
        if message_count > 0 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(rgb(t.muted))
                    .child(message_count.to_string()),
            );
        }
        if source != "main" {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(rgb(t.muted))
                    .child(source_badge(source).to_string()),
            );
        }
        if active {
            row.bg(rgb(t.accent_soft))
        } else {
            row.hover(|style| style.bg(rgb(t.hover)))
        }
    }
}

/// Small section heading for the sidebar and the activity panel.
fn section_label(theme: &Theme, text: &str) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.muted))
        .child(text.to_string())
}

/// Filled accent button: the one primary action of a column.
fn primary_button(d: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    d.flex()
        .justify_center()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(theme.accent))
        .text_color(rgb(theme.accent_text))
        .cursor_pointer()
        .hover(|style| style.opacity(0.9))
}

/// Filled red button for destructive actions (stop serve, confirm YOLO).
fn danger_button(d: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    d.flex()
        .justify_center()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(theme.bad))
        .text_color(rgb(theme.accent_text))
        .cursor_pointer()
        .hover(|style| style.opacity(0.9))
}

/// Bordered secondary button, same size as the primary one.
fn secondary_button(d: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    d.flex()
        .justify_center()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.bg))
        .text_color(rgb(theme.text))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme.hover)))
}

impl gpui::Focusable for AppView {
    fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

/// One chat message. Muse messages sit on the left in a tinted bubble;
/// the user's messages sit on the right in a filled accent bubble.
/// No borders; the label and timestamp share one header line.
fn message_bubble(msg: &ChatMessage, theme: &Theme) -> gpui::Div {
    let is_muse = msg.role == "muse";
    let label = if is_muse { "Muse" } else { "あなた" };
    let label_color = if is_muse {
        rgb(theme.accent)
    } else {
        rgb(theme.accent_text)
    };
    let time_color = if is_muse {
        rgb(theme.muted)
    } else {
        rgb(theme.on_accent_muted)
    };
    let body_color = if is_muse {
        rgb(theme.text)
    } else {
        rgb(theme.accent_text)
    };
    let mut bubble = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .max_w(relative(0.8))
        .bg(if is_muse {
            rgb(theme.accent_soft)
        } else {
            rgb(theme.accent)
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(label_color)
                        .child(label.to_string()),
                )
                .child(div().text_xs().text_color(time_color).child(msg.ts.clone())),
        );
    for line in msg.text.lines() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(body_color)
                .child(line.to_string()),
        );
    }
    if msg.text.is_empty() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(time_color)
                .child("(空のメッセージ)"),
        );
    }
    let mut row = div().flex().flex_row();
    if is_muse {
        row = row.justify_start();
    } else {
        row = row.justify_end();
    }
    row.child(bubble)
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme();
        let status = self.status.clone();
        let serve_running = status.as_ref().map(|s| s.serve_running).unwrap_or(false);
        let yolo = status.as_ref().map(|s| s.yolo).unwrap_or(false);
        let call_state = self.call.state();

        // ---- sidebar ----
        let (api_value, api_good): (String, Option<bool>) = if self.api_failures == 0 {
            match &self.api_last_ok {
                Some(_) => ("正常".to_string(), Some(true)),
                None => ("確認中".to_string(), None),
            }
        } else {
            (format!("未接続（{}回目）", self.api_failures), Some(false))
        };
        let mut sidebar = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(px(272.))
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(t.panel))
            .border_r_1()
            .border_color(rgb(t.border))
            .p_4()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.text))
                            .child("Muse Harness".to_string()),
                    )
                    .child(
                        div()
                            .id("theme-toggle")
                            .text_sm()
                            .text_color(rgb(t.muted))
                            .cursor_pointer()
                            .hover(|style| style.text_color(rgb(t.text)))
                            .on_click(cx.listener(Self::on_theme_toggle))
                            .child(match self.theme {
                                ThemeMode::Light => "ダーク",
                                ThemeMode::Dark => "ライト",
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(section_label(&t, "接続"))
                    .child(Self::status_row(&t, "API", &api_value, api_good))
                    .child(match &status {
                        Some(s) => div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Self::status_row(
                                &t,
                                "ペアリング",
                                if s.paired { "済み" } else { "未完了" },
                                Some(s.paired),
                            ))
                            .child(Self::status_row(
                                &t,
                                "VM接続",
                                if s.vm_connected {
                                    "接続中"
                                } else {
                                    "未接続"
                                },
                                Some(s.vm_connected),
                            ))
                            .child(Self::status_row(
                                &t,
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
                            .text_color(rgb(t.muted))
                            .child("状態を取得できません"),
                    }),
            );

        // serve start/stop button (the sidebar's primary action)
        let serve_button = if serve_running {
            danger_button(div().id("serve-toggle"), &t)
        } else {
            primary_button(div().id("serve-toggle"), &t)
        };
        sidebar = sidebar.child(
            serve_button
                .on_click(cx.listener(Self::on_serve_toggle))
                .child(if serve_running {
                    "serve を停止"
                } else {
                    "serve を開始"
                }),
        );

        // YOLO toggle + warning
        let yolo_button = secondary_button(div().id("yolo-toggle"), &t)
            .border_color(if yolo {
                rgb(t.warn_border)
            } else {
                rgb(t.border)
            })
            .bg(if yolo { rgb(t.warn_bg) } else { rgb(t.bg) });
        sidebar = sidebar.child(
            yolo_button
                .on_click(cx.listener(Self::on_yolo_toggle))
                .child(format!("YOLO: {}", if yolo { "有効" } else { "無効" })),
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
                    .border_color(rgb(t.warn_border))
                    .bg(rgb(t.warn_bg))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(t.text))
                            .child("YOLOを有効にすると、Museが確認なしでコマンドを実行します。取り消しできない操作が実行される可能性があります。"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                danger_button(div().id("yolo-confirm"), &t)
                                    .on_click(cx.listener(Self::on_yolo_confirm))
                                    .child("有効にする"),
                            )
                            .child(
                                secondary_button(div().id("yolo-cancel"), &t)
                                    .on_click(cx.listener(Self::on_yolo_cancel))
                                    .child("キャンセル"),
                            ),
                    ),
            );
        }

        // ---- call section ----
        let mut call_block = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_label(&t, "通話"));
        match call_state.phase {
            CallPhase::Active => {
                let kind_label = match call_state.kind {
                    Some(CallKind::Video) => "ビデオ通話",
                    _ => "音声通話",
                };
                let elapsed = call_state
                    .elapsed_label()
                    .map(|e| format!("（{e}）"))
                    .unwrap_or_default();
                call_block = call_block
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(t.accent))
                            .text_color(rgb(t.accent_text))
                            .child(format!("通話中: {kind_label}{elapsed}")),
                    )
                    .child(
                        danger_button(div().id("call-end"), &t)
                            .on_click(cx.listener(Self::on_call_end))
                            .child("通話を終了"),
                    );
            }
            CallPhase::Ending => {
                call_block = call_block.child(
                    div()
                        .text_sm()
                        .text_color(rgb(t.muted))
                        .child("通話を終了しています…"),
                );
            }
            CallPhase::Failed => {
                let err = call_state
                    .error
                    .clone()
                    .unwrap_or_else(|| "通話が失敗しました".to_string());
                call_block = call_block
                    .child(div().text_sm().text_color(rgb(t.bad)).child(err))
                    .child(
                        secondary_button(div().id("call-dismiss"), &t)
                            .on_click(cx.listener(Self::on_call_dismiss))
                            .child("閉じる"),
                    );
            }
            CallPhase::Idle => {
                call_block = call_block
                    .child(
                        secondary_button(div().id("call-start-voice"), &t)
                            .on_click(cx.listener(Self::on_call_start_voice))
                            .child("音声通話を開始"),
                    )
                    .child(
                        secondary_button(div().id("call-start-video"), &t)
                            .on_click(cx.listener(Self::on_call_start_video))
                            .child("ビデオ通話を開始"),
                    );
                if let Some(note) = &call_state.note {
                    call_block = call_block
                        .child(div().text_sm().text_color(rgb(t.muted)).child(note.clone()));
                }
            }
        }
        sidebar = sidebar.child(call_block);

        // sessions: API list (with source badge) + local-only ids +
        // sessions found by the probe.
        let mut session_list = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_label(&t, "チャット"));
        // Rows from GET /api/sessions.
        for info in self.session_infos.clone() {
            let title = session_display_title(&info);
            session_list = session_list.child(self.session_row(
                cx,
                format!("session-api-{}", info.id),
                &info.id,
                &title,
                info.message_count,
                &info.source,
            ));
        }
        // Local ids that the API list does not know (e.g. created while the
        // harness had no /api/sessions endpoint yet).
        let api_ids: Vec<String> = self
            .session_infos
            .iter()
            .map(|info| info.id.clone())
            .collect();
        for id in self.sessions.clone() {
            if api_ids.contains(&id) {
                continue;
            }
            session_list = session_list.child(self.session_row(
                cx,
                format!("session-local-{id}"),
                &id,
                &id,
                0,
                "local",
            ));
        }
        // Sessions found by the probe.
        for info in self.remote_sessions.clone() {
            let title = session_display_title(&info);
            session_list = session_list.child(self.session_row(
                cx,
                format!("session-remote-{}", info.id),
                &info.id,
                &title,
                info.message_count,
                "remote",
            ));
        }
        // New session: title field + button.
        session_list = session_list.child(
            div()
                .mt_2()
                .border_1()
                .border_color(rgb(t.border))
                .rounded_md()
                .child(self.new_title_input.clone()),
        );
        session_list = session_list.child(
            secondary_button(div().id("new-session"), &t)
                .on_click(cx.listener(Self::on_new_session))
                .child("＋ 新規チャット"),
        );
        // Rename the current session.
        session_list = session_list.child(
            div()
                .mt_2()
                .border_1()
                .border_color(rgb(t.border))
                .rounded_md()
                .child(self.rename_input.clone()),
        );
        session_list = session_list.child(
            secondary_button(div().id("rename-session"), &t)
                .on_click(cx.listener(Self::on_rename_session))
                .child("選択中の名前を変更"),
        );
        // Fetch the session list (probe).
        let probe_button = secondary_button(div().id("probe-sessions"), &t);
        let probe_button = if self.probing {
            probe_button.bg(rgb(t.panel)).text_color(rgb(t.muted))
        } else {
            probe_button
        };
        session_list = session_list.child(
            probe_button
                .on_click(cx.listener(Self::on_probe_sessions))
                .child(if self.probing {
                    "一覧を取得中…"
                } else {
                    "一覧を取得"
                }),
        );
        if let Some(err) = &self.probe_error {
            session_list =
                session_list.child(div().text_sm().text_color(rgb(t.bad)).child(err.clone()));
        }
        if let Some(result) = &self.probe_result {
            if !result
                .remote_sessions
                .as_ref()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                let mut probe_block = div().flex().flex_col().gap_1().child(
                    div()
                        .text_sm()
                        .text_color(rgb(t.text))
                        .child("一覧APIは見つからなかった".to_string()),
                );
                for probe in &result.probes {
                    let line = format!("{} {} → {}", probe.method, probe.path, probe.status);
                    let line = if probe.summary.is_empty() {
                        line
                    } else {
                        format!("{line}（{}）", probe.summary)
                    };
                    probe_block =
                        probe_block.child(div().text_sm().text_color(rgb(t.muted)).child(line));
                }
                session_list = session_list.child(probe_block);
            } else {
                let found = result
                    .remote_sessions
                    .as_ref()
                    .map(|s| s.len())
                    .unwrap_or(0);
                session_list = session_list.child(
                    div()
                        .text_sm()
                        .text_color(rgb(t.ok))
                        .child(format!("一覧APIで {found}件見つかりました")),
                );
            }
        }
        // Existence check: paste an id and open it when it exists.
        session_list = session_list
            .child(div().mt_2().child(section_label(&t, "IDで存在確認")))
            .child(
                div()
                    .border_1()
                    .border_color(rgb(t.border))
                    .rounded_md()
                    .child(self.exists_input.clone()),
            )
            .child(
                secondary_button(div().id("check-exists"), &t)
                    .on_click(cx.listener(Self::on_check_exists))
                    .child("存在確認"),
            );
        if let Some((id, exists)) = &self.exists_result {
            if *exists {
                let open_id = id.clone();
                session_list = session_list
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(t.ok))
                            .child("存在する".to_string()),
                    )
                    .child(
                        secondary_button(div().id("exists-open"), &t)
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.switch_session(&open_id, cx);
                            }))
                            .child("このセッションを開く"),
                    );
            } else {
                session_list = session_list.child(
                    div()
                        .text_sm()
                        .text_color(rgb(t.bad))
                        .child("存在しない（そのIDでは開けない）".to_string()),
                );
            }
        }
        sidebar = sidebar.child(session_list);

        // error / status message at the bottom of the sidebar
        let error_text = self
            .status_error
            .clone()
            .or_else(|| self.send_error.lock().ok().and_then(|g| g.clone()));
        if let Some(err) = error_text {
            sidebar = sidebar.child(div().text_sm().text_color(rgb(t.bad)).child(err));
        }
        // retry button for a failed send
        if let Some(failed) = self.failed_send.lock().ok().and_then(|g| g.clone()) {
            let preview: String = failed.text.chars().take(60).collect();
            sidebar = sidebar.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(t.warn_border))
                    .bg(rgb(t.warn_bg))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(t.text))
                            .child(format!("送信できなかったメッセージ: {preview}")),
                    )
                    .child(
                        primary_button(div().id("retry-send"), &t)
                            .on_click(cx.listener(Self::on_retry_send))
                            .child("再送する"),
                    ),
            );
        }

        // ---- chat column ----
        let mut chat = div().flex().flex_col().flex_1().h_full().bg(rgb(t.bg));
        let mut list = div()
            .id("chat-list")
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.chat_scroll)
            .p_4()
            .gap_3();
        if self.messages.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(t.muted))
                    .child("まだメッセージがありません"),
            );
        } else {
            for msg in &self.messages {
                list = list.child(message_bubble(msg, &t));
            }
        }
        chat = chat.child(list);
        chat = chat.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(rgb(t.border))
                .child(
                    div()
                        .flex_1()
                        .border_1()
                        .border_color(rgb(t.border))
                        .rounded_lg()
                        .child(self.input.clone()),
                )
                .child(
                    primary_button(div().id("send-button"), &t)
                        .px_4()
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
                                let session = view
                                    .current_session
                                    .read()
                                    .map(|s| s.clone())
                                    .unwrap_or_else(|_| "main".into());
                                spawn_send(
                                    view.client.clone(),
                                    view.send_error.clone(),
                                    view.failed_send.clone(),
                                    text,
                                    session,
                                );
                            }),
                        )
                        .child("送信"),
                ),
        );

        // ---- activity panel ----
        let mut activity_panel = div()
            .flex()
            .flex_col()
            .w(px(300.))
            .h_full()
            .bg(rgb(t.panel))
            .border_l_1()
            .border_color(rgb(t.border))
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(t.text))
                    .child("アクティビティ".to_string()),
            );
        if self.activity.is_empty() {
            activity_panel = activity_panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(t.muted))
                    .child("まだアクティビティがありません。"),
            );
        } else {
            let mut list = div()
                .id("activity-list")
                .flex()
                .flex_col()
                .max_h(px(320.))
                .overflow_y_scroll();
            for entry in self.activity.iter().rev() {
                let result: String = entry.result.chars().take(120).collect();
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(t.border))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_sm()
                                        .text_color(rgb(t.text))
                                        .child(entry.command.clone()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(if entry.ok { rgb(t.ok) } else { rgb(t.bad) })
                                        .child(if entry.ok { "成功" } else { "失敗" }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(t.muted))
                                        .child(entry.ts.clone()),
                                ),
                        )
                        .child(div().text_sm().text_color(rgb(t.muted)).child(result)),
                );
            }
            activity_panel = activity_panel.child(list);
        }

        // ---- event log (newest first, last 30) ----
        let entries = self.log.snapshot();
        let mut log_list = div()
            .id("event-log")
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .gap_1();
        if entries.is_empty() {
            log_list = log_list.child(
                div()
                    .text_sm()
                    .text_color(rgb(t.muted))
                    .child("まだログがありません。"),
            );
        } else {
            for entry in entries.iter().rev().take(30) {
                log_list = log_list.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(t.muted))
                                .child(entry.ts.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .text_color(rgb(t.text))
                                .child(entry.text.clone()),
                        ),
                );
            }
        }
        activity_panel = activity_panel
            .child(
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(t.text))
                    .child("ログ".to_string()),
            )
            .child(log_list);

        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(t.bg))
            .text_color(rgb(t.text))
            .child(sidebar)
            .child(chat)
            .child(activity_panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            role: "user".to_string(),
            text: text.to_string(),
            ts: "2026-12-27T03:00:00+09:00".to_string(),
        }
    }

    #[test]
    fn diff_merge_appends_only_new_messages() {
        let mut existing = vec![msg("m1", "hello")];
        let added = merge_messages(
            &mut existing,
            vec![msg("m1", "hello"), msg("m2", "hi")],
            true,
        );
        assert!(added);
        assert_eq!(existing.len(), 2);
        assert_eq!(existing[1].id, "m2");
    }

    #[test]
    fn diff_merge_with_no_new_messages_is_noop() {
        let mut existing = vec![msg("m1", "hello")];
        let added = merge_messages(&mut existing, vec![msg("m1", "hello")], true);
        assert!(!added);
        assert_eq!(existing.len(), 1);
    }

    #[test]
    fn diff_merge_survives_full_list_answer() {
        // The server answers a diff fetch with the whole list when the
        // `since` id is gone (e.g. after an API restart).
        let mut existing = vec![msg("m1", "hello"), msg("m2", "hi")];
        let added = merge_messages(
            &mut existing,
            vec![msg("m1", "hello"), msg("m2", "hi"), msg("m3", "yo")],
            true,
        );
        assert!(added);
        assert_eq!(existing.len(), 3);
    }

    #[test]
    fn full_merge_replaces_and_reports_newcomers() {
        let mut existing = vec![msg("m1", "hello")];
        let added = merge_messages(
            &mut existing,
            vec![msg("m1", "hello"), msg("m2", "hi")],
            false,
        );
        assert!(added);
        assert_eq!(existing.len(), 2);

        let mut existing = vec![msg("m1", "hello")];
        let added = merge_messages(&mut existing, vec![msg("m1", "hello")], false);
        assert!(!added);
    }

    #[test]
    fn full_merge_into_empty_list_reports_added() {
        let mut existing = vec![];
        let added = merge_messages(&mut existing, vec![msg("m1", "hello")], false);
        assert!(added);
    }

    #[test]
    fn source_badges() {
        assert_eq!(source_badge("main"), "メイン");
        assert_eq!(source_badge("local"), "ローカル");
        assert_eq!(source_badge("remote"), "取得済み一覧");
        assert_eq!(source_badge("other"), "その他");
    }

    #[test]
    fn display_title_falls_back_to_id() {
        let titled = SessionInfo {
            id: "chat-1".to_string(),
            title: "テスト".to_string(),
            ..Default::default()
        };
        assert_eq!(session_display_title(&titled), "テスト");
        let untitled = SessionInfo {
            id: "chat-2".to_string(),
            title: String::new(),
            ..Default::default()
        };
        assert_eq!(session_display_title(&untitled), "chat-2");
    }

    #[test]
    fn near_bottom_detection() {
        // offset 0 at the top, -max_offset at the bottom.
        assert!(is_near_bottom(px(0.), px(0.)));
        assert!(is_near_bottom(px(-500.), px(500.)));
        assert!(is_near_bottom(px(-490.), px(500.)));
        assert!(!is_near_bottom(px(0.), px(500.)));
        assert!(!is_near_bottom(px(-100.), px(500.)));
    }
}
