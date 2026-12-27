//! Main application view: sidebar (status / serve / YOLO / sessions),
//! chat column, and activity panel. Flat single-colour design with one
//! accent colour, system font, native-style lists. Design B (chosen
//! 2026-12-27): muted left/right chat bubbles — Muse light grey, own
//! messages white with a border, no blue-filled bubbles. Clean
//! subtraction (2026-12-27, research-backed): one status line instead
//! of six status rows, serve is outline while running, diagnostics
//! behind a 「詳細」 disclosure, no per-message timestamps, two-line
//! activity entries, collapsible log. Sidebar refinement (2026-12-27):
//! 8 px inside a group, 16 px between groups; YOLO is a quiet
//! label/value setting row instead of a second button-shaped box;
//! session rows are one line (title + source, count removed);
//! the field buttons share one fixed width so the fields line up.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    ClickEvent, Context, Entity, Focusable, FontWeight, MouseButton, Pixels, Render, ScrollHandle,
    Stateful, Window, actions, div, prelude::*, px, relative, rgb,
};

actions!(app, [FocusChatInput]);

use crate::api::{
    ActivityEntry, ApiClient, ApiError, ChatMessage, ProbeResult, SessionInfo, Status,
    try_spawn_api, wait_for_api,
};
use crate::call::{CallKind, CallManager, CallPhase};
use crate::eventlog::{EventLog, now_hhmmss};
use crate::state::{AppState, ThemeMode};
use crate::text_input::TextInput;

// ---- palette: flat single colour + one accent (design B + clean) ----
// `bubble_muse` is the Muse bubble's light-grey fill; own messages are
// white with a border, never a blue fill. `selected_bg` is the selected
// session row; nothing is tinted with the accent colour. `ok` (green)
// is the status dot only — routine text never uses it; red (`bad`) is
// failure/warning text only.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub panel: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub ok: u32,
    pub bad: u32,
    pub warn_bg: u32,
    pub warn_border: u32,
    pub bubble_muse: u32,
    pub selected_bg: u32,
}

const LIGHT_THEME: Theme = Theme {
    bg: 0xffffff,
    panel: 0xffffff,
    border: 0xe3e3e3,
    text: 0x1a1a1a,
    muted: 0x666666,
    accent: 0x2563eb,
    accent_text: 0xffffff,
    ok: 0x1a7f37,
    bad: 0xc0392b,
    warn_bg: 0xfdf3d7,
    warn_border: 0xd9a406,
    bubble_muse: 0xf5f5f5,
    selected_bg: 0xf0f0f0,
};

const DARK_THEME: Theme = Theme {
    bg: 0x1e1e1e,
    panel: 0x252526,
    border: 0x333333,
    text: 0xe8e8e8,
    muted: 0x9e9e9e,
    accent: 0x3b82f6,
    accent_text: 0xffffff,
    ok: 0x3fb950,
    bad: 0xf85149,
    warn_bg: 0x3d2f04,
    warn_border: 0xd9a406,
    bubble_muse: 0x2a2a2a,
    selected_bg: 0x2a2a2a,
};

fn theme_colors(mode: ThemeMode) -> Theme {
    match mode {
        ThemeMode::Light => LIGHT_THEME,
        ThemeMode::Dark => DARK_THEME,
    }
}

/// A send that failed, kept so the user can retry it.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedSend {
    pub text: String,
    pub session: String,
}

/// Keep only the VM-history messages that belong to `session`.
///
/// The daemon answers `GET /chat/history` with `channel: "all"`, so the
/// window may hold every chat's events. When events carry a
/// `session_id`, only that chat's messages are kept; untagged events
/// are kept for the main chat only (the main chat's real id is not
/// known to the desktop, so untagged is the only signal it has).
/// When no event carries a session id at all, the window is taken as
/// the current chat's history and everything is kept.
fn filter_vm_history(messages: Vec<ChatMessage>, session: &str) -> Vec<ChatMessage> {
    let tagged = messages.iter().any(|m| m.session_id.is_some());
    if !tagged {
        return messages;
    }
    messages
        .into_iter()
        .filter(|m| match &m.session_id {
            Some(id) => id == session,
            None => session == MAIN_SESSION_ID,
        })
        .collect()
}

/// Merge VM history into the messages already shown, oldest first.
///
/// The VM window comes first (it is the past); local messages this API
/// saw but the window does not hold follow in their order. A message
/// present in both keeps the VM copy. `ts` may be empty for VM
/// messages; ordering is by position, never by timestamp.
fn merge_vm_history(existing: Vec<ChatMessage>, vm: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut merged = vm;
    for message in existing {
        if !merged.iter().any(|m| m.id == message.id) {
            merged.push(message);
        }
    }
    merged
}

/// The local alias for the main chat. The VM takes no `session_id` for
/// it, and the desktop's local history keys it as "main".
const MAIN_SESSION_ID: &str = "main";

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
    /// The 「詳細」 disclosure (probe + exists check) is open.
    /// Memory-only: diagnostics are hidden by default.
    details_open: bool,
    /// The event-log disclosure is open. Memory-only.
    log_open: bool,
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
    /// Session whose VM history is already merged into `messages`.
    vm_history_for: Option<String>,
    /// The VM history for the current session (filtered), kept so the
    /// poll's full-list replace cannot wipe it: it is merged back in
    /// after every poll fetch.
    vm_history: Vec<ChatMessage>,
    /// A VM-history fetch is in flight.
    vm_history_loading: bool,
    /// The failed send last written to state.json (avoids rewriting it
    /// on every poll tick when nothing changed).
    saved_failed_send: Option<FailedSend>,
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
            "タイトル",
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
            "IDを貼り付け",
            SessionRequest::CheckExists,
            session_requests.clone(),
        );
        let log = EventLog::new();
        let call = CallManager::new(log.clone());
        // A failed send from the previous run survives in state.json;
        // restore it so "再送する" is still offered after a restart.
        let saved_failed_send = saved.failed_send.clone().map(|f| FailedSend {
            text: f.text,
            session: f.session,
        });
        if let Some(failed) = saved_failed_send.clone()
            && let Ok(mut slot) = failed_send.lock()
        {
            *slot = Some(failed);
        }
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
            details_open: false,
            log_open: false,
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
            vm_history_for: None,
            vm_history: Vec::new(),
            vm_history_loading: false,
            saved_failed_send,
        };
        view.start_polling(cx);
        view.refresh_vm_history(cx);
        view
    }

    /// Focus handle of the chat input, so `main` can focus it on open.
    pub fn input_focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    fn theme(&self) -> Theme {
        theme_colors(self.theme)
    }

    /// Persist sessions / current session / theme / failed send for the
    /// next run.
    fn save_state(&self) {
        let failed_send = self
            .failed_send
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map(|f| crate::state::FailedSendState {
                text: f.text,
                session: f.session,
            });
        AppState {
            theme: self.theme,
            sessions: self.sessions.clone(),
            current_session: self.session.clone(),
            failed_send,
        }
        .save();
    }

    /// Fetch the VM's own history once for the current session and merge
    /// it into the messages shown. Best-effort: a failure only lands in
    /// the log and the local history stays as-is. Called on open and on
    /// every session switch; the poll loop retries it while the API is
    /// up and it has not loaded yet.
    fn refresh_vm_history(&mut self, cx: &mut Context<Self>) {
        if self.vm_history_loading || self.vm_history_for.as_deref() == Some(&self.session) {
            return;
        }
        self.vm_history_loading = true;
        let client = self.client.clone();
        let session = self.session.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.vm_history(20) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.vm_history_loading = false;
                match result {
                    Ok(history) => {
                        // Drop the result if the user switched sessions
                        // mid-flight.
                        if session != view.session {
                            return;
                        }
                        let was_at_bottom = view.is_chat_at_bottom();
                        let had_messages = !view.messages.is_empty();
                        let kept = filter_vm_history(history.messages, &session);
                        let before = view.messages.len();
                        let merged =
                            merge_vm_history(std::mem::take(&mut view.messages), kept.clone());
                        view.vm_history = kept;
                        let added = merged.len() - before;
                        view.messages = merged;
                        view.last_message_id = view.messages.last().map(|m| m.id.clone());
                        view.vm_history_for = Some(session);
                        if added > 0 && (was_at_bottom || !had_messages) {
                            view.chat_scroll.scroll_to_bottom();
                        }
                    }
                    Err(e) => {
                        view.log.push(format!("VM履歴を取得できませんでした: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Focus the chat input (Ctrl+K).
    fn on_focus_chat_input(
        &mut self,
        _: &FocusChatInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.input_focus_handle(cx), cx);
        cx.notify();
    }

    fn is_chat_at_bottom(&self) -> bool {
        is_near_bottom(self.chat_scroll.offset().y, self.chat_scroll.max_offset().y)
    }

    /// Poll the API: a fast tick (500 ms) drains sidebar requests queued
    /// with Enter, so they no longer wait up to a full poll; every 4th
    /// tick (2 s) also fetches /api/status, /api/messages and
    /// /api/activity. Messages are fetched incrementally: after the
    /// first full fetch, only messages after the last seen message id
    /// are requested (`since`). If the API is not running, try to start
    /// `muse-win-harness api`, and keep retrying that (at most every
    /// 30 s) until it answers, so a later API restart is picked up
    /// without relaunching the app. Outages are counted and timestamped
    /// in the sidebar and the log, so the user can tell how long the
    /// API has been down and what failed.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |view, cx| {
            let mut tick: u32 = 0;
            loop {
                tick = tick.wrapping_add(1);
                let full_fetch = tick % 4 == 1;
                // Read the session and the diff cursor from the view first.
                let Ok((session, since)) =
                    view.update(cx, |view, _| (view.session.clone(), view.last_message_id.clone()))
                else {
                    break;
                };
                let fetched = if full_fetch {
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
                    Some((session, since, status, messages, activity, session_infos))
                } else {
                    None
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
                    // Persist a failed send (or its clearing after a
                    // successful retry) without rewriting state on
                    // every tick.
                    let current_failed = view
                        .failed_send
                        .lock()
                        .ok()
                        .and_then(|slot| slot.clone());
                    if current_failed != view.saved_failed_send {
                        view.saved_failed_send = current_failed;
                        view.save_state();
                    }
                    // Retry the VM-history load while the API is up and
                    // it has not loaded yet for this session.
                    if view.vm_history_for.as_deref() != Some(&view.session) {
                        view.refresh_vm_history(cx);
                    }
                    let Some((session, since, status, messages, activity, session_infos)) =
                        fetched
                    else {
                        cx.notify();
                        return;
                    };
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
                            // The poll's full-list answer replaces the
                            // list; merge the VM history back in front
                            // so it is not wiped by the first poll.
                            view.messages = merge_vm_history(
                                std::mem::take(&mut view.messages),
                                view.vm_history.clone(),
                            );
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
                    .timer(Duration::from_millis(500))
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

    fn on_details_toggle(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.details_open = !self.details_open;
        cx.notify();
    }

    fn on_log_toggle(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.log_open = !self.log_open;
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
        self.vm_history_for = None;
        self.vm_history.clear();
        if !self.sessions.contains(&id.to_string()) {
            self.sessions.push(id.to_string());
        }
        if let Ok(mut current) = self.current_session.write() {
            *current = id.to_string();
        }
        self.save_state();
        self.refresh_vm_history(cx);
        cx.notify();
    }

    /// One status line: a coloured dot and one word. The six status
    /// rows (API / pairing / VM / serve / YOLO / version) were removed
    /// by the clean subtraction — serve and YOLO state is shown by
    /// their own controls, and the rest is not actionable. Green dot =
    /// connected, red dot = disconnected and retrying, muted dot =
    /// not checked yet.
    fn status_line(&self) -> gpui::Div {
        let t = self.theme();
        let (dot, text) = if self.status.is_some() {
            (t.ok, "接続中")
        } else if self.api_failures == 0 {
            (t.muted, "確認中")
        } else {
            (t.bad, "未接続・再接続中")
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().w(px(8.)).h(px(8.)).rounded_md().bg(rgb(dot)))
            .child(div().text_sm().text_color(rgb(t.text)).child(text))
    }

    /// One session row, one line: title left, source right in small
    /// grey text (except main, where title and source would repeat).
    /// The message count is gone — a count is not something the reader
    /// acts on, and it was the second line that made every row feel
    /// heavy. Rows are 36 px tall, the same height as the buttons, so
    /// the list and the controls share one rhythm. The selected row is
    /// a light grey fill; the selected title is not bolded, so
    /// selecting never shifts the layout. `element_id` must be unique
    /// across the list.
    fn session_row(
        &self,
        cx: &mut Context<Self>,
        element_id: String,
        id: &str,
        title: &str,
        source: &str,
    ) -> Stateful<gpui::Div> {
        let t = self.theme();
        let active = id == self.session;
        let id_clone = id.to_string();
        div()
            .id(element_id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .rounded_md()
            .bg(if active {
                rgb(t.selected_bg)
            } else {
                rgb(t.panel)
            })
            .cursor_pointer()
            .hover(|style| style.bg(rgb(t.selected_bg)))
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                view.switch_session(&id_clone, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_sm()
                    .text_color(rgb(t.text))
                    .child(title.to_string()),
            )
            .child(if source != "main" {
                div()
                    .text_xs()
                    .text_color(rgb(t.muted))
                    .child(source_badge(source).to_string())
            } else {
                div()
            })
    }
}

/// Small grey section heading for the sidebar and the activity panel.
fn section_label(theme: &Theme, text: &str) -> gpui::Div {
    div()
        .text_sm()
        .text_color(rgb(theme.muted))
        .child(text.to_string())
}

/// Breathing room between sidebar groups. The sidebar's outer gap is
/// 4 px, so a group boundary reads as 4 + 8 + 4 = 16 px while items
/// inside a group sit 8 px apart.
fn v_spacer() -> gpui::Div {
    div().h(px(8.))
}

/// An outline button: border + background, no fill. Everything except
/// the column's one filled primary action uses this.
fn outline_button(label: &str, theme: &Theme) -> gpui::Div {
    div()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.bg))
        .text_color(rgb(theme.text))
        .cursor_pointer()
        .hover(|style| style.opacity(0.85))
        .child(label.to_string())
}

/// The one filled primary action of a column (serve / send).
fn filled_button(label: &str, bg: u32, theme: &Theme) -> gpui::Div {
    div()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(bg))
        .text_color(rgb(theme.accent_text))
        .cursor_pointer()
        .hover(|style| style.opacity(0.85))
        .child(label.to_string())
}

impl gpui::Focusable for AppView {
    fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

/// One chat message, design B: a muted left/right bubble. Muse's
/// bubble is light grey with no border; the user's is white with a
/// border. No blue fill anywhere. The header is the name only — the
/// per-message timestamp was removed by the clean subtraction (it is
/// not something the reader acts on).
fn message_bubble(msg: &ChatMessage, theme: &Theme) -> gpui::Div {
    let is_muse = msg.role == "muse";
    let label = if is_muse { "Muse" } else { "あなた" };
    let mut column = div().flex().flex_col().gap_1().max_w(relative(0.75));
    column = column.child(div().text_xs().text_color(rgb(theme.muted)).child(label));
    let mut bubble = div().flex().flex_col().gap_1().px_3().py_2().rounded_lg();
    if is_muse {
        bubble = bubble.bg(rgb(theme.bubble_muse));
    } else {
        bubble = bubble
            .bg(rgb(theme.bg))
            .border_1()
            .border_color(rgb(theme.border));
    }
    for line in msg.text.lines() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(rgb(theme.text))
                .child(line.to_string()),
        );
    }
    if msg.text.is_empty() {
        bubble = bubble.child(
            div()
                .text_sm()
                .text_color(rgb(theme.muted))
                .child("(空のメッセージ)"),
        );
    }
    column = column.child(bubble);
    let mut row = div().flex().flex_row();
    if is_muse {
        row = row.justify_start();
    } else {
        row = row.justify_end();
        column = column.items_end();
    }
    row.child(column)
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme();
        let status = self.status.clone();
        let serve_running = status.as_ref().map(|s| s.serve_running).unwrap_or(false);
        let yolo = status.as_ref().map(|s| s.yolo).unwrap_or(false);
        let call_state = self.call.state();

        // ---- sidebar (compact: everything fits in 700 px) ----
        // Rhythm: 8 px inside a group, 16 px between groups (4 px
        // outer gap + an 8 px spacer). The session list is the
        // sidebar's dominant element; every other control is one
        // quiet row. Sidebar refinement (2026-12-27): the old layout
        // used the same 4 px gap for everything, so the groups blurred
        // into one continuous stack.
        let mut sidebar = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(px(260.))
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(t.panel))
            .border_r_1()
            .border_color(rgb(t.border))
            .p_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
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
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(t.border))
                                    .bg(rgb(t.bg))
                                    .text_color(rgb(t.text))
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.85))
                                    .on_click(cx.listener(Self::on_theme_toggle))
                                    .child(match self.theme {
                                        ThemeMode::Light => "ダーク",
                                        ThemeMode::Dark => "ライト",
                                    }),
                            ),
                    )
                    .child(self.status_line()),
            )
            .child(v_spacer());

        // serve + YOLO: one group, 8 px apart.
        let mut controls = div().flex().flex_col().gap_2();
        // serve start/stop: outline while running, blue-filled only
        // when stopped. Red is failure-only, so a running serve is
        // never a red fill.
        if serve_running {
            controls = controls.child(
                outline_button("serve を停止", &t)
                    .id("serve-toggle")
                    .on_click(cx.listener(Self::on_serve_toggle)),
            );
        } else {
            controls = controls.child(
                filled_button("serve を開始", t.accent, &t)
                    .id("serve-toggle")
                    .on_click(cx.listener(Self::on_serve_toggle)),
            );
        }

        // YOLO: a quiet setting row, not a second button-shaped box.
        // Label left, state right; enabled shows the warn fill and a
        // red state word, so the warning is still visible.
        controls = controls.child(
            div()
                .id("yolo-toggle")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(if yolo { rgb(t.warn_bg) } else { rgb(t.bg) })
                .text_color(rgb(t.text))
                .cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(Self::on_yolo_toggle))
                .child(div().text_sm().child("YOLO".to_string()))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(if yolo { t.bad } else { t.muted }))
                        .child(if yolo {
                            "有効".to_string()
                        } else {
                            "無効".to_string()
                        }),
                ),
        );
        if self.yolo_confirm {
            controls = controls.child(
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
                                filled_button("有効にする", t.bad, &t)
                                    .id("yolo-confirm")
                                    .on_click(cx.listener(Self::on_yolo_confirm)),
                            )
                            .child(
                                outline_button("キャンセル", &t)
                                    .id("yolo-cancel")
                                    .on_click(cx.listener(Self::on_yolo_cancel)),
                            ),
                    ),
            );
        }
        sidebar = sidebar.child(controls).child(v_spacer());

        // ---- call section ----
        let mut call_block = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .text_color(rgb(t.muted))
                .child("通話".to_string()),
        );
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
                    .child(outline_button(
                        &format!("通話中: {kind_label}{elapsed}"),
                        &t,
                    ))
                    .child(
                        filled_button("通話を終了", t.bad, &t)
                            .id("call-end")
                            .on_click(cx.listener(Self::on_call_end)),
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
                        div()
                            .id("call-dismiss")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(t.border))
                            .bg(rgb(t.bg))
                            .cursor_pointer()
                            .on_click(cx.listener(Self::on_call_dismiss))
                            .child("閉じる"),
                    );
            }
            CallPhase::Idle => {
                call_block = call_block.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            outline_button("音声通話", &t)
                                .id("call-start-voice")
                                .flex_1()
                                .on_click(cx.listener(Self::on_call_start_voice)),
                        )
                        .child(
                            outline_button("ビデオ通話", &t)
                                .id("call-start-video")
                                .flex_1()
                                .on_click(cx.listener(Self::on_call_start_video)),
                        ),
                );
                if let Some(note) = &call_state.note {
                    call_block = call_block
                        .child(div().text_sm().text_color(rgb(t.muted)).child(note.clone()));
                }
            }
        }
        sidebar = sidebar.child(call_block).child(v_spacer());

        // Sessions: API list (main first, then by recency) + local-only
        // ids + sessions found by the probe. Only the row list scrolls:
        // the controls below it (new / rename / probe / exists check)
        // stay visible at 700 px no matter how many sessions there are.
        let mut session_rows = div().flex().flex_col().gap_1();
        // Rows from GET /api/sessions.
        for info in self.session_infos.clone() {
            let title = session_display_title(&info);
            session_rows = session_rows.child(self.session_row(
                cx,
                format!("session-api-{}", info.id),
                &info.id,
                &title,
                &info.source,
            ));
        }
        // Local ids that the API list does not know (e.g. created while
        // the harness had no /api/sessions endpoint yet).
        let api_ids: Vec<String> = self
            .session_infos
            .iter()
            .map(|info| info.id.clone())
            .collect();
        for id in self.sessions.clone() {
            if api_ids.contains(&id) {
                continue;
            }
            session_rows = session_rows.child(self.session_row(
                cx,
                format!("session-local-{id}"),
                &id,
                &id,
                "local",
            ));
        }
        // Sessions found by the probe.
        for info in self.remote_sessions.clone() {
            let title = session_display_title(&info);
            session_rows = session_rows.child(self.session_row(
                cx,
                format!("session-remote-{}", info.id),
                &info.id,
                &title,
                &info.source,
            ));
        }
        sidebar = sidebar.child(section_label(&t, "チャット")).child(
            div()
                .id("session-rows")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(60.))
                .overflow_y_scroll()
                .child(session_rows),
        );
        // New session: title field + button on one row. The two
        // action buttons share one fixed width, so the two fields
        // line up; same-level controls, same size.
        let mut session_controls = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .border_1()
                        .border_color(rgb(t.border))
                        .rounded_md()
                        .child(self.new_title_input.clone()),
                )
                .child(
                    outline_button("＋ 新規", &t)
                        .w(px(112.))
                        .id("new-session")
                        .on_click(cx.listener(Self::on_new_session)),
                ),
        );
        // Rename the current session: field + button on one row.
        session_controls = session_controls.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .border_1()
                        .border_color(rgb(t.border))
                        .rounded_md()
                        .child(self.rename_input.clone()),
                )
                .child(
                    outline_button("名前を変更", &t)
                        .w(px(112.))
                        .id("rename-session")
                        .on_click(cx.listener(Self::on_rename_session)),
                ),
        );
        sidebar = sidebar.child(session_controls).child(v_spacer());
        // Diagnostics (probe + exists check) live behind a 「詳細」
        // disclosure: they are once-per-debug controls, not daily
        // ones, so they no longer take prime sidebar space. The open
        // state is memory-only.
        let mut details = div().flex().flex_col().gap_1().child(
            div()
                .id("details-toggle")
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(rgb(t.muted))
                .cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(Self::on_details_toggle))
                .child(if self.details_open {
                    "詳細 ▾".to_string()
                } else {
                    "詳細 ▸".to_string()
                }),
        );
        if self.details_open {
            // Fetch the session list (probe).
            details = details.child(
                outline_button(
                    if self.probing {
                        "一覧を取得中…"
                    } else {
                        "一覧を取得"
                    },
                    &t,
                )
                .id("probe-sessions")
                .on_click(cx.listener(Self::on_probe_sessions)),
            );
            if self.probing {
                details = details.child(
                    div()
                        .text_sm()
                        .text_color(rgb(t.muted))
                        .child("一覧APIを探しています…"),
                );
            }
            if let Some(err) = &self.probe_error {
                details = details.child(div().text_sm().text_color(rgb(t.bad)).child(err.clone()));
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
                    if result.cached {
                        probe_block = probe_block.child(
                            div()
                                .text_sm()
                                .text_color(rgb(t.muted))
                                .child("（キャッシュされた結果です）"),
                        );
                    }
                    details = details.child(probe_block);
                } else {
                    let found = result
                        .remote_sessions
                        .as_ref()
                        .map(|s| s.len())
                        .unwrap_or(0);
                    let mut line = format!("一覧APIで {found}件見つかりました");
                    if result.cached {
                        line.push_str("（キャッシュ）");
                    }
                    details = details.child(div().text_sm().text_color(rgb(t.text)).child(line));
                }
            }
            // Existence check: field + button on one row.
            details = details.child(section_label(&t, "IDで存在確認")).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .border_1()
                            .border_color(rgb(t.border))
                            .rounded_md()
                            .child(self.exists_input.clone()),
                    )
                    .child(
                        outline_button("存在確認", &t)
                            .w(px(112.))
                            .id("check-exists")
                            .on_click(cx.listener(Self::on_check_exists)),
                    ),
            );
            if let Some((id, exists)) = &self.exists_result {
                if *exists {
                    let open_id = id.clone();
                    details = details
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(t.text))
                                .child("存在する".to_string()),
                        )
                        .child(
                            outline_button("このセッションを開く", &t)
                                .id("exists-open")
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    view.switch_session(&open_id, cx);
                                })),
                        );
                } else {
                    details = details.child(
                        div()
                            .text_sm()
                            .text_color(rgb(t.bad))
                            .child("存在しない（そのIDでは開けない）".to_string()),
                    );
                }
            }
        }
        sidebar = sidebar.child(details);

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
                        outline_button("再送する", &t)
                            .id("retry-send")
                            .on_click(cx.listener(Self::on_retry_send)),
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
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(t.muted))
                    .child("まだメッセージがありません。Muse に話しかけてください。"),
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
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(rgb(t.border))
                .child(
                    div()
                        .flex_1()
                        .border_1()
                        .border_color(rgb(t.border))
                        .rounded_md()
                        .child(self.input.clone()),
                )
                .child(
                    filled_button("送信", t.accent, &t)
                        .id("send-button")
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
                        ),
                ),
        );

        // ---- activity panel: flat hairline rows, no cards ----
        let mut activity_panel = div()
            .flex()
            .flex_col()
            .w(px(280.))
            .h_full()
            .bg(rgb(t.panel))
            .border_l_1()
            .border_color(rgb(t.border))
            .p_3()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(t.text))
                    .child("アクティビティ".to_string()),
            );
        // Two lines per entry (command, result). No 成功/失敗 words
        // and no timestamps — a routine success needs neither a word
        // nor a colour; a failure is the command in red. No empty
        // state: there is nothing for the user to add here.
        if !self.activity.is_empty() {
            let mut list = div()
                .id("activity-list")
                .flex()
                .flex_col()
                .flex_1()
                .max_h(px(320.))
                .overflow_y_scroll();
            for entry in self.activity.iter().rev() {
                let result: String = entry.result.chars().take(120).collect();
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(t.border))
                        .child(
                            div()
                                .text_sm()
                                .text_color(if entry.ok { rgb(t.text) } else { rgb(t.bad) })
                                .child(entry.command.clone()),
                        )
                        .child(div().text_sm().text_color(rgb(t.muted)).child(result)),
                );
            }
            activity_panel = activity_panel.child(list);
        }

        // ---- event log (newest first, last 30): a 「ログ ▸」
        // disclosure. Timestamps stay inside the log, where they mean
        // something; the empty state is gone (there is nothing for
        // the user to add here).
        let mut log_block = div().flex().flex_col().gap_1().child(
            div()
                .id("log-toggle")
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(rgb(t.border))
                .text_sm()
                .text_color(rgb(t.muted))
                .cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(Self::on_log_toggle))
                .child(if self.log_open {
                    "ログ ▾".to_string()
                } else {
                    "ログ ▸".to_string()
                }),
        );
        if self.log_open {
            let mut log_list = div()
                .id("event-log")
                .flex()
                .flex_col()
                .flex_1()
                .overflow_y_scroll()
                .gap_1();
            for entry in self.log.snapshot().iter().rev().take(30) {
                log_list = log_list.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(t.muted))
                                .child(entry.ts.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(t.text))
                                .child(entry.text.clone()),
                        ),
                );
            }
            log_block = log_block.child(log_list);
        }
        activity_panel = activity_panel.child(log_block);

        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(t.bg))
            .text_color(rgb(t.text))
            .on_action(cx.listener(Self::on_focus_chat_input))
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
            session_id: None,
        }
    }

    fn vm_msg(id: &str, session_id: Option<&str>) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            role: "muse".to_string(),
            text: format!("vm {id}"),
            ts: String::new(),
            session_id: session_id.map(|s| s.to_string()),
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

    #[test]
    fn vm_history_untagged_window_is_kept_whole() {
        // No event carries a session_id: the window is taken as the
        // current chat's history, for main and for side chats alike.
        let vm = vec![vm_msg("a", None), vm_msg("b", None)];
        assert_eq!(filter_vm_history(vm.clone(), "main").len(), 2);
        assert_eq!(filter_vm_history(vm, "chat-9").len(), 2);
    }

    #[test]
    fn vm_history_tagged_window_filters_by_session() {
        let vm = vec![
            vm_msg("a", Some("main")),
            vm_msg("b", Some("chat-9")),
            vm_msg("c", None),
        ];
        let main = filter_vm_history(vm.clone(), "main");
        assert_eq!(
            main.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        let side = filter_vm_history(vm, "chat-9");
        assert_eq!(
            side.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn vm_history_merge_puts_vm_first_and_dedupes() {
        let local = vec![msg("m1", "local only"), msg("v2", "local copy")];
        let vm = vec![vm_msg("v1", None), vm_msg("v2", None)];
        let merged = merge_vm_history(local, vm);
        assert_eq!(
            merged.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["v1", "v2", "m1"]
        );
        // The VM copy wins for the shared id.
        assert_eq!(merged[1].text, "vm v2");
    }

    #[test]
    fn vm_history_survives_poll_full_replace() {
        // The poll's first fetch replaces the list with the API's local
        // messages; merging the kept VM history back in must restore
        // the VM messages in front. (Regression: the first tall-window
        // screenshot showed only the local messages.)
        let vm = vec![vm_msg("v1", None), vm_msg("v2", None)];
        let mut existing = merge_vm_history(vec![], vm.clone());
        assert_eq!(existing.len(), 2);
        let added = merge_messages(
            &mut existing,
            vec![msg("m1", "hello"), msg("m2", "hi")],
            false,
        );
        assert!(added);
        assert_eq!(existing.len(), 2); // full replace wiped the VM rows
        let restored = merge_vm_history(existing, vm);
        assert_eq!(
            restored.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["v1", "v2", "m1", "m2"]
        );
    }
}
