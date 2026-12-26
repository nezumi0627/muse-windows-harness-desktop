//! Muse Windows Harness — desktop app library (pure Rust + GPUI).
//!
//! The binary entry point lives in `main.rs`; this library exposes the
//! modules so integration tests can exercise the API client.

pub mod api;
pub mod app;
pub mod call;
pub mod eventlog;
pub mod state;
pub mod text_input;
