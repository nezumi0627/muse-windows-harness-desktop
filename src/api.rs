//! HTTP client for the `muse-win-harness api` local server.
//!
//! Contract (shared with the Python harness):
//! - Base URL: `http://127.0.0.1:8765` (override with `MUSE_HARNESS_API_URL`)
//! - Every request carries `X-Harness-Token: <token>`; missing/mismatched token -> 401.
//! - The token lives in `%LOCALAPPDATA%\MuseGadgetPair\api-token.txt` on Windows.
//!   On other platforms (dev), `MUSE_HARNESS_TOKEN` is used instead.
//! - If the API is not running, `ApiClient::ensure_api_running` tries to start
//!   `muse-win-harness api` as a child process (looked up on PATH).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8765";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub paired: bool,
    #[serde(default)]
    pub vm_connected: bool,
    #[serde(default)]
    pub serve_running: bool,
    #[serde(default)]
    pub yolo: bool,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct ChatMessage {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub ts: String,
    /// The VM chat this message belongs to, when the reply names one
    /// (`GET /api/vm-history` only; local history leaves it empty).
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub last_ts: String,
}

#[derive(Debug, Clone, Deserialize)]
struct SessionsResponse {
    #[serde(default)]
    sessions: Vec<SessionInfo>,
}

#[derive(Debug, Clone, Serialize)]
struct CreateSessionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct RenameSessionRequest {
    title: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ExistsResponse {
    #[serde(default)]
    #[allow(dead_code)]
    id: String,
    #[serde(default)]
    exists: bool,
}

/// One attempt of `POST /api/sessions/probe`: a candidate list endpoint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionProbe {
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProbeResult {
    #[serde(default)]
    pub probes: Vec<SessionProbe>,
    #[serde(default)]
    pub remote_sessions: Option<Vec<SessionInfo>>,
    #[serde(default)]
    pub cached: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ProbeRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct ActivityEntry {
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub ok: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct MessagesResponse {
    #[serde(default)]
    messages: Vec<ChatMessage>,
}

/// The VM's own chat history (`GET /api/vm-history`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VmHistoryResponse {
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub channel: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ActivityResponse {
    #[serde(default)]
    entries: Vec<ActivityEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatRequest {
    message: String,
    session: String,
}

#[derive(Debug, Clone, Serialize)]
struct YoloRequest {
    enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ServeStartRequest {
    yolo: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct ServeResponse {
    #[serde(default)]
    serve_running: bool,
    #[serde(default)]
    yolo: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct YoloResponse {
    #[serde(default)]
    yolo: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
struct ChatResponse {
    #[serde(default)]
    message_id: String,
    #[serde(default)]
    session_id: String,
}

#[derive(Debug, Clone)]
pub struct ApiClient {
    base_url: String,
    token: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    agent: ureq::Agent,
}

#[derive(Debug)]
pub enum ApiError {
    /// The API server is not reachable (not started, or wrong port).
    Unreachable(String),
    /// The token was missing or rejected (HTTP 401).
    Unauthorized,
    /// The server answered with an unexpected status.
    Http(u16, String),
    /// The response could not be parsed.
    BadResponse(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Unreachable(msg) => write!(f, "APIに接続できません: {msg}"),
            ApiError::Unauthorized => write!(
                f,
                "APIトークンが無効です。トークンファイルを確認してください"
            ),
            ApiError::Http(code, body) => write!(f, "APIエラー (HTTP {code}): {body}"),
            ApiError::BadResponse(msg) => write!(f, "APIの応答を読み取れませんでした: {msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

fn token_file_path() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(|dir| {
            PathBuf::from(dir)
                .join("MuseGadgetPair")
                .join("api-token.txt")
        })
    } else {
        // Dev convenience on Linux/macOS: ~/.config/muse-harness/api-token.txt
        std::env::var_os("HOME").map(|dir| {
            PathBuf::from(dir)
                .join(".config")
                .join("muse-harness")
                .join("api-token.txt")
        })
    }
}

/// Read the API token: env var first, then the token file.
pub fn read_token() -> Option<String> {
    if let Ok(token) = std::env::var("MUSE_HARNESS_TOKEN") {
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(token);
        }
    }
    token_file_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl ApiClient {
    pub fn new() -> Self {
        let base_url = std::env::var("MUSE_HARNESS_API_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        // Do not turn error statuses into ureq errors: parse() reads the
        // body and reports it, so a 500 from the API shows its actual
        // {"error": ...} instead of a generic "request failed" message.
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        Self {
            base_url,
            token: std::sync::Arc::new(std::sync::RwLock::new(read_token())),
            agent,
        }
    }

    /// Re-read the token from env/file (e.g. after the API was (re)started
    /// and generated a fresh token).
    pub fn refresh_token(&self) {
        if let Ok(mut slot) = self.token.write() {
            *slot = read_token();
        }
    }

    fn auth_header(&self) -> Option<String> {
        self.token.read().ok().and_then(|t| t.clone())
    }

    fn get(&self, path: &str) -> Result<ureq::http::Response<ureq::Body>, ApiError> {
        let mut req = self.agent.get(format!("{}{}", self.base_url, path));
        if let Some(token) = self.auth_header() {
            req = req.header("X-Harness-Token", token.as_str());
        }
        req.call().map_err(|e| map_ureq_error(e, path))
    }

    fn post_json<T: Serialize>(
        &self,
        path: &str,
        body: &T,
    ) -> Result<ureq::http::Response<ureq::Body>, ApiError> {
        let json = serde_json::to_string(body)
            .map_err(|e| ApiError::BadResponse(format!("リクエストの作成に失敗: {e}")))?;
        let mut req = self
            .agent
            .post(format!("{}{}", self.base_url, path))
            .header("Content-Type", "application/json");
        if let Some(token) = self.auth_header() {
            req = req.header("X-Harness-Token", token.as_str());
        }
        req.send(json).map_err(|e| map_ureq_error(e, path))
    }

    fn parse<T: for<'de> Deserialize<'de>>(
        resp: ureq::http::Response<ureq::Body>,
    ) -> Result<T, ApiError> {
        let status = resp.status();
        let body = resp
            .into_body()
            .read_to_string()
            .map_err(|e| ApiError::BadResponse(format!("応答の読み取りに失敗: {e}")))?;
        if status == 401 {
            return Err(ApiError::Unauthorized);
        }
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16(), body));
        }
        serde_json::from_str(&body)
            .map_err(|e| ApiError::BadResponse(format!("{e} (body: {body})")))
    }

    pub fn health(&self) -> Result<bool, ApiError> {
        let resp = self.get("/api/health")?;
        #[derive(Deserialize)]
        struct Health {
            #[serde(default)]
            ok: bool,
        }
        Ok(Self::parse::<Health>(resp)?.ok)
    }

    pub fn status(&self) -> Result<Status, ApiError> {
        let resp = self.get("/api/status")?;
        Self::parse(resp)
    }

    pub fn send_chat(&self, message: &str, session: &str) -> Result<(), ApiError> {
        let resp = self.post_json(
            "/api/chat",
            &ChatRequest {
                message: message.to_string(),
                session: session.to_string(),
            },
        )?;
        let _ = Self::parse::<ChatResponse>(resp)?;
        Ok(())
    }

    pub fn messages(
        &self,
        session: &str,
        since: Option<&str>,
    ) -> Result<Vec<ChatMessage>, ApiError> {
        let mut path = format!("/api/messages?session={}", url_encode(session));
        if let Some(since) = since {
            path.push_str(&format!("&since={}", url_encode(since)));
        }
        let resp = self.get(&path)?;
        Ok(Self::parse::<MessagesResponse>(resp)?.messages)
    }

    /// The VM's own chat history (`GET /api/vm-history?limit=n`).
    pub fn vm_history(&self, limit: u32) -> Result<VmHistoryResponse, ApiError> {
        let resp = self.get(&format!("/api/vm-history?limit={limit}"))?;
        Self::parse(resp)
    }

    pub fn serve_start(&self, yolo: bool) -> Result<(bool, bool), ApiError> {
        let resp = self.post_json("/api/serve/start", &ServeStartRequest { yolo })?;
        let r = Self::parse::<ServeResponse>(resp)?;
        Ok((r.serve_running, r.yolo))
    }

    pub fn serve_stop(&self) -> Result<bool, ApiError> {
        let resp = self.post_json("/api/serve/stop", &serde_json::json!({}))?;
        Ok(Self::parse::<ServeResponse>(resp)?.serve_running)
    }

    pub fn set_yolo(&self, enabled: bool) -> Result<bool, ApiError> {
        let resp = self.post_json("/api/yolo", &YoloRequest { enabled })?;
        Ok(Self::parse::<YoloResponse>(resp)?.yolo)
    }

    pub fn activity(&self) -> Result<Vec<ActivityEntry>, ApiError> {
        let resp = self.get("/api/activity")?;
        Ok(Self::parse::<ActivityResponse>(resp)?.entries)
    }

    /// List sessions known to the harness (`GET /api/sessions`, v0.5.0).
    pub fn list_sessions(&self) -> Result<Vec<SessionInfo>, ApiError> {
        let resp = self.get("/api/sessions")?;
        Ok(Self::parse::<SessionsResponse>(resp)?.sessions)
    }

    /// Create a session (`POST /api/sessions`, v0.5.0). `title` may be
    /// `None` to let the harness generate one.
    pub fn create_session(&self, title: Option<&str>) -> Result<SessionInfo, ApiError> {
        let resp = self.post_json(
            "/api/sessions",
            &CreateSessionRequest {
                title: title.map(|t| t.to_string()),
            },
        )?;
        Self::parse(resp)
    }

    /// Rename a session (`POST /api/sessions/{id}/rename`, v0.5.0).
    pub fn rename_session(&self, id: &str, title: &str) -> Result<SessionInfo, ApiError> {
        let resp = self.post_json(
            &format!("/api/sessions/{}/rename", url_encode(id)),
            &RenameSessionRequest {
                title: title.to_string(),
            },
        )?;
        Self::parse(resp)
    }

    /// Check whether a session id exists (`GET /api/sessions/{id}/exists`,
    /// v0.5.0).
    pub fn session_exists(&self, id: &str) -> Result<bool, ApiError> {
        let resp = self.get(&format!("/api/sessions/{}/exists", url_encode(id)))?;
        Ok(Self::parse::<ExistsResponse>(resp)?.exists)
    }

    /// Probe for a session-list endpoint (`POST /api/sessions/probe`,
    /// v0.5.0). `session_id` is the current session, if any.
    pub fn probe_sessions(&self, session_id: Option<&str>) -> Result<ProbeResult, ApiError> {
        let resp = self.post_json(
            "/api/sessions/probe",
            &ProbeRequest {
                session_id: session_id.map(|s| s.to_string()),
            },
        )?;
        Self::parse(resp)
    }
}

fn map_ureq_error(e: ureq::Error, path: &str) -> ApiError {
    match e {
        ureq::Error::StatusCode(code) => {
            if code == 401 {
                ApiError::Unauthorized
            } else {
                ApiError::Http(code, format!("{path} へのリクエストが失敗しました"))
            }
        }
        ureq::Error::Io(err) => ApiError::Unreachable(format!("{path}: {err}")),
        other => ApiError::Unreachable(format!("{path}: {other}")),
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Try to start `muse-win-harness api` as a detached child process.
/// Returns the child on success. The caller should keep it alive for as long
/// as the desktop app runs (it is killed when the app exits).
pub fn try_spawn_api() -> std::io::Result<Child> {
    Command::new("muse-win-harness")
        .arg("api")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Wait until the API answers /api/health, or give up after `timeout`.
/// Returns true if the API became healthy.
pub fn wait_for_api(client: &ApiClient, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if client.health().is_ok_and(|ok| ok) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}
