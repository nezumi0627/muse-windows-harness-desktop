//! Voice/video calls from the desktop app.
//!
//! A call is a `muse-win-harness call` child process, run exactly the way
//! the harness documents it: `call --voice` for audio, `call --video
//! --video-player auto` for video. The harness `call` command uses its own
//! dedicated session (`register_device=False`), so a call runs alongside
//! `serve` without stealing the registration `serve` holds.
//!
//! Ending a call is polite first: `/quit` is written to the child's stdin
//! (the harness treats that as hang-up and sends `/voice/end-call` to the
//! VM). If the child has not exited 8 seconds later it is killed.
//!
//! The child is owned by a single monitor thread, which also drains its
//! stdout/stderr into the [`EventLog`] (transcript lines, errors) and
//! records how the call ended, so a crash or a missing microphone shows up
//! as a readable failure instead of a silent disappearance.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::eventlog::{EventLog, format_elapsed};

/// How long to wait for a polite `/quit` hang-up before killing the child.
const END_TIMEOUT: Duration = Duration::from_secs(8);

/// Voice-only or video call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallKind {
    Voice,
    Video,
}

impl CallKind {
    fn label(self) -> &'static str {
        match self {
            CallKind::Voice => "音声通話",
            CallKind::Video => "ビデオ通話",
        }
    }

    /// Arguments appended after the harness command, e.g. `call --voice`.
    fn args(self) -> Vec<&'static str> {
        match self {
            CallKind::Voice => vec!["call", "--voice"],
            // `auto` picks mpv/ffplay when one is installed; without a
            // player the harness still receives video but shows nothing.
            CallKind::Video => vec!["call", "--video", "--video-player", "auto"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPhase {
    /// No call running.
    Idle,
    /// Call running.
    Active,
    /// `/quit` sent, waiting for the child to exit.
    Ending,
    /// The call process died unexpectedly (see `CallState::error`).
    Failed,
}

/// Snapshot of the call state, for the UI.
#[derive(Debug, Clone)]
pub struct CallState {
    pub phase: CallPhase,
    pub kind: Option<CallKind>,
    pub started_at: Option<Instant>,
    /// Why the call failed (only when `phase == Failed`).
    pub error: Option<String>,
    /// One-line summary of the last ended call, if any.
    pub note: Option<String>,
}

impl CallState {
    pub fn elapsed_secs(&self) -> Option<u64> {
        self.started_at.map(|t| t.elapsed().as_secs())
    }

    pub fn elapsed_label(&self) -> Option<String> {
        self.elapsed_secs().map(format_elapsed)
    }
}

impl Default for CallState {
    fn default() -> Self {
        Self {
            phase: CallPhase::Idle,
            kind: None,
            started_at: None,
            error: None,
            note: None,
        }
    }
}

/// Owns the call child process and its state. Cheap to clone: the state is
/// shared, so the UI thread and the monitor thread see the same snapshot.
#[derive(Debug, Clone)]
pub struct CallManager {
    /// Command to run, e.g. `["muse-win-harness"]`. Tests override this
    /// with a fake script; production always uses the harness on PATH.
    command: Vec<String>,
    state: Arc<Mutex<CallState>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    end_requested_at: Arc<Mutex<Option<Instant>>>,
    log: EventLog,
}

impl CallManager {
    pub fn new(log: EventLog) -> Self {
        Self::with_command(log, vec!["muse-win-harness".to_string()])
    }

    pub fn with_command(log: EventLog, command: Vec<String>) -> Self {
        Self {
            command,
            state: Arc::new(Mutex::new(CallState::default())),
            stdin: Arc::new(Mutex::new(None)),
            end_requested_at: Arc::new(Mutex::new(None)),
            log,
        }
    }

    pub fn state(&self) -> CallState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state().phase, CallPhase::Active | CallPhase::Ending)
    }

    /// Start a call. Fails when a call is already running, or when the
    /// harness process cannot be started (e.g. not on PATH).
    pub fn start(&self, kind: CallKind) -> Result<(), String> {
        {
            let state = self.state();
            if matches!(state.phase, CallPhase::Active | CallPhase::Ending) {
                return Err("すでに通話中です".to_string());
            }
        }
        let mut argv = self.command.clone();
        argv.extend(kind.args().iter().map(|s| s.to_string()));
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "{}を開始できませんでした: {e}（`muse-win-harness` が PATH にあるか確認してください）",
                kind.label()
            )
        })?;
        let started_at = Instant::now();
        {
            let mut state = self.state.lock().map_err(|_| "通話状態を取得できません")?;
            *state = CallState {
                phase: CallPhase::Active,
                kind: Some(kind),
                started_at: Some(started_at),
                error: None,
                note: None,
            };
        }
        if let Ok(mut slot) = self.end_requested_at.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = self.stdin.lock() {
            *slot = child.stdin.take();
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        self.log.push(format!("{}を開始しました", kind.label()));
        self.spawn_output_reader(stdout, "通話");
        self.spawn_output_reader(stderr, "通話エラー");
        self.spawn_monitor(child, kind, started_at);
        Ok(())
    }

    /// Hang up politely: send `/quit` on stdin, then close stdin (EOF also
    /// ends the harness call). The monitor thread finishes the shutdown
    /// and kills the child if it lingers past [`END_TIMEOUT`].
    pub fn end(&self) {
        if !self.is_active() {
            return;
        }
        if let Ok(mut slot) = self.stdin.lock() {
            if let Some(mut stdin) = slot.take() {
                let _ = writeln!(stdin, "/quit");
                let _ = stdin.flush();
                // Dropping stdin closes it: EOF ends the call as well.
            }
        }
        if let Ok(mut slot) = self.end_requested_at.lock() {
            *slot = Some(Instant::now());
        }
        if let Ok(mut state) = self.state.lock() {
            if state.phase == CallPhase::Active {
                state.phase = CallPhase::Ending;
            }
        }
        self.log.push("通話の終了を要求しました");
    }

    /// Dismiss a failure notice (Failed -> Idle), keeping the note.
    pub fn dismiss_error(&self) {
        if let Ok(mut state) = self.state.lock() {
            if state.phase == CallPhase::Failed {
                state.phase = CallPhase::Idle;
                state.error = None;
            }
        }
    }

    fn spawn_output_reader(
        &self,
        stream: Option<impl std::io::Read + Send + 'static>,
        prefix: &'static str,
    ) {
        let log = self.log.clone();
        std::thread::spawn(move || {
            let Some(stream) = stream else { return };
            let reader = BufReader::new(stream);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        let line: String = line.chars().take(200).collect();
                        if !line.trim().is_empty() {
                            log.push(format!("{prefix}: {line}"));
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    fn spawn_monitor(&self, mut child: Child, kind: CallKind, started_at: Instant) {
        let state = self.state.clone();
        let end_requested_at = self.end_requested_at.clone();
        let log = self.log.clone();
        std::thread::spawn(move || {
            let mut killed = false;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => {
                        let overdue = end_requested_at
                            .lock()
                            .ok()
                            .and_then(|g| *g)
                            .map(|t| t.elapsed() > END_TIMEOUT)
                            .unwrap_or(false);
                        if overdue && !killed {
                            killed = true;
                            log.push("通話プロセスが終了しなかったため強制終了します");
                            let _ = child.kill();
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    Err(e) => {
                        log.push(format!("通話プロセスの監視に失敗しました: {e}"));
                        let _ = child.kill();
                        break child.wait().ok();
                    }
                }
            };
            let _ = killed;
            let exit_code = status
                .as_ref()
                .and_then(|s| s.code())
                .map(|c| c.to_string())
                .unwrap_or_else(|| "不明".to_string());
            let succeeded = status.as_ref().map(|s| s.success()).unwrap_or(false);
            let elapsed = format_elapsed(started_at.elapsed().as_secs());
            let ended_by_user = end_requested_at.lock().ok().and_then(|g| *g).is_some();
            if let Ok(mut state) = state.lock() {
                if ended_by_user || succeeded {
                    state.phase = CallPhase::Idle;
                    state.error = None;
                    state.note = Some(format!("{}を終了しました（{elapsed}）", kind.label()));
                } else {
                    state.phase = CallPhase::Failed;
                    state.error = Some(format!(
                        "{}が予期せず終了しました（終了コード: {exit_code}）。マイク／スピーカーや VM への接続を確認してください",
                        kind.label(),
                    ));
                    state.note = None;
                }
                state.kind = None;
                state.started_at = None;
            }
            if ended_by_user || succeeded {
                log.push(format!("{}を終了しました（{elapsed}）", kind.label()));
            } else {
                log.push(format!(
                    "{}が異常終了しました（終了コード: {exit_code}）",
                    kind.label(),
                ));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_script(name: &str, body: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("muse-desktop-call-test-{name}.sh"));
        std::fs::write(&path, body).expect("write fake script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake script");
        }
        path
    }

    /// A fake `muse-win-harness call`: prints `ready`, echoes lines, and
    /// exits 0 when it reads `/quit` (or on stdin EOF).
    const ECHO_SCRIPT: &str = "#!/bin/sh\necho ready\nwhile IFS= read -r line; do\n  if [ \"$line\" = \"/quit\" ]; then echo bye; exit 0; fi\n  echo \"got: $line\"\ndone\nexit 0\n";

    /// A fake that dies immediately with exit code 3.
    const CRASH_SCRIPT: &str = "#!/bin/sh\necho boom >&2\nexit 3\n";

    fn wait_until<F: Fn() -> bool>(f: F, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn start_and_polite_end() {
        let path = fake_script("echo", ECHO_SCRIPT);
        let log = EventLog::new();
        let manager =
            CallManager::with_command(log.clone(), vec![path.to_string_lossy().into_owned()]);
        manager.start(CallKind::Voice).expect("start");
        assert_eq!(manager.state().phase, CallPhase::Active);
        assert!(manager.state().elapsed_secs().is_some());

        // Starting a second call while one runs is refused.
        assert!(manager.start(CallKind::Video).is_err());

        manager.end();
        assert!(wait_until(
            || manager.state().phase == CallPhase::Idle,
            Duration::from_secs(5)
        ));
        let note = manager.state().note.expect("end note");
        assert!(note.contains("音声通話を終了しました"), "{note}");
        let entries = log.snapshot();
        assert!(
            entries
                .iter()
                .any(|e| e.text.contains("音声通話を開始しました"))
        );
        assert!(entries.iter().any(|e| e.text.contains("通話: ready")));
        assert!(
            entries
                .iter()
                .any(|e| e.text.contains("通話を終了しました"))
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unexpected_exit_is_a_visible_failure() {
        let path = fake_script("crash", CRASH_SCRIPT);
        let log = EventLog::new();
        let manager =
            CallManager::with_command(log.clone(), vec![path.to_string_lossy().into_owned()]);
        manager.start(CallKind::Voice).expect("start");
        assert!(wait_until(
            || manager.state().phase == CallPhase::Failed,
            Duration::from_secs(5)
        ));
        let error = manager.state().error.expect("failure error");
        assert!(error.contains("終了コード: 3"), "{error}");
        assert!(log.snapshot().iter().any(|e| e.text.contains("異常終了")));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_command_is_a_clear_error() {
        let log = EventLog::new();
        let manager =
            CallManager::with_command(log, vec!["/definitely/not/a/real/command".to_string()]);
        let err = manager.start(CallKind::Voice).expect_err("start must fail");
        assert!(err.contains("開始できませんでした"), "{err}");
        assert_eq!(manager.state().phase, CallPhase::Idle);
    }

    #[test]
    fn end_when_idle_is_a_noop() {
        let manager = CallManager::new(EventLog::new());
        manager.end();
        assert_eq!(manager.state().phase, CallPhase::Idle);
    }

    #[test]
    fn elapsed_label_formats() {
        let state = CallState {
            phase: CallPhase::Active,
            kind: Some(CallKind::Voice),
            started_at: Some(Instant::now() - Duration::from_secs(65)),
            error: None,
            note: None,
        };
        assert_eq!(state.elapsed_label().as_deref(), Some("01:05"));
    }
}
