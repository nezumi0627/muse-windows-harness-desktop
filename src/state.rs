//! Local UI state persisted across restarts: theme, chat sessions and the
//! current session. Stored as JSON next to the harness token directory:
//! `%LOCALAPPDATA%\MuseHarnessDesktop\state.json` on Windows,
//! `~/.config/muse-harness/desktop-state.json` elsewhere (dev).
//!
//! Loading is forgiving: a missing or corrupt file falls back to defaults.
//! Saving is best-effort and never fails startup.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Light or dark UI theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

/// A send that failed, kept in state.json so "再送する" survives a
/// restart. Cleared when the retry succeeds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FailedSendState {
    pub text: String,
    pub session: String,
}

/// Everything the desktop app remembers between runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default = "default_session")]
    pub current_session: String,
    #[serde(default)]
    pub failed_send: Option<FailedSendState>,
}

fn default_session() -> String {
    "main".to_string()
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            sessions: vec!["main".to_string()],
            current_session: "main".to_string(),
            failed_send: None,
        }
    }
}

impl AppState {
    /// Load state from the platform default location, or defaults.
    pub fn load() -> Self {
        state_file_path()
            .and_then(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    /// Save state to the platform default location. Best-effort.
    pub fn save(&self) {
        if let Some(path) = state_file_path() {
            let _ = self.save_to(&path);
        }
    }

    /// Load state from `path`. Returns `None` when the file is missing or
    /// cannot be parsed (the caller falls back to defaults).
    pub fn load_from(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut state: Self = serde_json::from_str(&text).ok()?;
        state.normalize();
        Some(state)
    }

    /// Save state to `path`, creating parent directories as needed.
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, text)
    }

    /// Fix up a loaded state: never empty, current session always listed.
    fn normalize(&mut self) {
        if self.sessions.is_empty() {
            self.sessions.push("main".to_string());
        }
        if self.current_session.is_empty() {
            self.current_session = "main".to_string();
        }
        if !self.sessions.contains(&self.current_session) {
            self.sessions.push(self.current_session.clone());
        }
    }
}

/// Platform default path for the state file.
pub fn state_file_path() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(|dir| {
            PathBuf::from(dir)
                .join("MuseHarnessDesktop")
                .join("state.json")
        })
    } else {
        std::env::var_os("HOME").map(|dir| {
            PathBuf::from(dir)
                .join(".config")
                .join("muse-harness")
                .join("desktop-state.json")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("muse-desktop-state-test-{name}.json"))
    }

    #[test]
    fn round_trip() {
        let path = tmp_path("round-trip");
        let _ = std::fs::remove_file(&path);
        let state = AppState {
            theme: ThemeMode::Dark,
            sessions: vec!["main".into(), "chat-123".into()],
            current_session: "chat-123".into(),
            failed_send: None,
        };
        state.save_to(&path).expect("save");
        let loaded = AppState::load_from(&path).expect("load");
        assert_eq!(loaded, state);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn failed_send_round_trip() {
        let path = tmp_path("failed-send");
        let _ = std::fs::remove_file(&path);
        let state = AppState {
            failed_send: Some(FailedSendState {
                text: "やあ".into(),
                session: "main".into(),
            }),
            ..Default::default()
        };
        state.save_to(&path).expect("save");
        let loaded = AppState::load_from(&path).expect("load");
        assert_eq!(loaded.failed_send, state.failed_send);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn old_state_without_failed_send_still_loads() {
        // State files written before the failed-send field existed have
        // no such key; they must keep loading with failed_send None.
        let path = tmp_path("old-state");
        std::fs::write(
            &path,
            r#"{"theme":"light","sessions":["main"],"current_session":"main"}"#,
        )
        .expect("write");
        let loaded = AppState::load_from(&path).expect("load");
        assert_eq!(loaded.failed_send, None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_returns_none() {
        let path = tmp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert!(AppState::load_from(&path).is_none());
    }

    #[test]
    fn corrupt_file_returns_none() {
        let path = tmp_path("corrupt");
        std::fs::write(&path, "{not json").expect("write");
        assert!(AppState::load_from(&path).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn normalize_repairs_empty_state() {
        let path = tmp_path("normalize");
        std::fs::write(
            &path,
            r#"{"theme":"light","sessions":[],"current_session":""}"#,
        )
        .expect("write");
        let loaded = AppState::load_from(&path).expect("load");
        assert_eq!(loaded.sessions, vec!["main".to_string()]);
        assert_eq!(loaded.current_session, "main");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn normalize_adds_current_session_to_list() {
        let path = tmp_path("normalize2");
        std::fs::write(
            &path,
            r#"{"theme":"dark","sessions":["main"],"current_session":"chat-9"}"#,
        )
        .expect("write");
        let loaded = AppState::load_from(&path).expect("load");
        assert!(loaded.sessions.contains(&"chat-9".to_string()));
        let _ = std::fs::remove_file(&path);
    }
}
