//! Integration test for `ApiClient` against a local mock of the
//! `muse-win-harness api` contract (see `tests/mock_api.py`).
//!
//! All cases run in a single test to keep the env-var setup sequential.

use std::io::Read;
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::Duration;

use muse_windows_harness_desktop::api::{ApiClient, ApiError};

fn wait_for_port(port: u16, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn start_mock() -> Child {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let child = Command::new("python3")
        .arg(format!("{manifest}/tests/mock_api.py"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("failed to start mock API server");
    assert!(
        wait_for_port(18765, Duration::from_secs(10)),
        "mock API did not start in time"
    );
    child
}

#[test]
fn api_client_against_mock() {
    let mut mock = start_mock();
    // SAFETY: single test in this file; env is set before any client is built.
    unsafe {
        std::env::set_var("MUSE_HARNESS_API_URL", "http://127.0.0.1:18765");
        std::env::set_var("MUSE_HARNESS_TOKEN", "test-token");
    }

    let client = ApiClient::new();
    assert_eq!(client.health().expect("health"), true);

    // Reset any leftover state (e.g. from a previous run's mock server).
    let _ = client.serve_stop();
    let _ = client.set_yolo(false);

    let status = client.status().expect("status");
    assert!(status.paired);
    assert!(status.vm_connected);
    assert!(!status.serve_running);
    assert!(!status.yolo);
    assert_eq!(status.version, "0.1.0-test");

    let messages = client.messages("main", None).expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].text, "hello");
    assert_eq!(messages[1].role, "muse");
    assert!(messages[1].text.contains("main"));

    // Diff fetch by message id: only what follows m1.
    let diff = client
        .messages("main", Some("m1"))
        .expect("messages since id");
    assert_eq!(diff.len(), 1);
    assert_eq!(diff[0].id, "m2");

    // Diff fetch by ISO timestamp: only messages with a later ts.
    let diff_ts = client
        .messages("main", Some("2026-12-27T03:00:00+09:00"))
        .expect("messages since ts");
    assert_eq!(diff_ts.len(), 1);
    assert_eq!(diff_ts[0].id, "m2");

    // Diff fetch past the end: nothing new.
    let empty = client
        .messages("main", Some("m2"))
        .expect("messages since last id");
    assert!(empty.is_empty());

    // Unknown `since` id: the server answers with the full list.
    let full = client
        .messages("main", Some("gone-after-restart"))
        .expect("messages since unknown id");
    assert_eq!(full.len(), 2);

    let activity = client.activity().expect("activity");
    assert_eq!(activity.len(), 2);
    assert!(activity[0].ok);
    assert!(!activity[1].ok);
    assert_eq!(activity[1].command, "shell.run");

    client.send_chat("test message", "main").expect("send_chat");

    let (running, _) = client.serve_start(false).expect("serve_start");
    assert!(running);
    assert!(client.status().unwrap().serve_running);

    assert!(client.set_yolo(true).expect("set_yolo"));
    assert!(client.status().unwrap().yolo);

    assert!(!client.serve_stop().expect("serve_stop"));
    assert!(!client.status().unwrap().serve_running);

    // Wrong token -> Unauthorized (401).
    unsafe {
        std::env::set_var("MUSE_HARNESS_TOKEN", "wrong-token");
    }
    let bad_client = ApiClient::new();
    assert!(matches!(bad_client.health(), Err(ApiError::Unauthorized)));

    // Unreachable server -> Unreachable.
    unsafe {
        std::env::set_var("MUSE_HARNESS_API_URL", "http://127.0.0.1:19999");
        std::env::set_var("MUSE_HARNESS_TOKEN", "test-token");
    }
    let dead_client = ApiClient::new();
    assert!(matches!(
        dead_client.health(),
        Err(ApiError::Unreachable(_))
    ));

    // Keep the mock alive until the end of the test, then stop it.
    let _ = mock.kill();
    // Avoid an unused-import warning for Read in some toolchains.
    let _ = std::io::empty().read_to_end(&mut Vec::new());
}
