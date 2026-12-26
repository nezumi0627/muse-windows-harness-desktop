//! Timestamped in-app event log.
//!
//! A small ring buffer of short log lines (`HH:MM:SS` + message) shown in
//! the activity panel so the user can see what happened and when — API
//! disconnects/reconnects, call start/end, send failures — without opening
//! a terminal. Kept in memory only; nothing is written to disk.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// One log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Local wall-clock time as `HH:MM:SS`.
    pub ts: String,
    /// Short free-form message.
    pub text: String,
}

/// Current local time as `HH:MM:SS` (Asia/Tokyo offset is not applied; the
/// value is the machine-local wall clock, which on the user's PC is JST).
pub fn now_hhmmss() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs_of_day = secs % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Format an elapsed duration as `MM:SS` (or `H:MM:SS` past one hour).
pub fn format_elapsed(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// How many entries the log keeps; older entries are dropped.
pub const MAX_ENTRIES: usize = 200;

/// Thread-safe ring buffer of [`LogEntry`]s.
#[derive(Debug, Clone)]
pub struct EventLog {
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLog {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Append a line stamped with the current time.
    pub fn push(&self, text: impl Into<String>) {
        let entry = LogEntry {
            ts: now_hhmmss(),
            text: text.into(),
        };
        if let Ok(mut entries) = self.entries.lock() {
            entries.push_back(entry);
            while entries.len() > MAX_ENTRIES {
                entries.pop_front();
            }
        }
    }

    /// Snapshot of all entries, oldest first.
    pub fn snapshot(&self) -> Vec<LogEntry> {
        self.entries
            .lock()
            .map(|entries| entries.iter().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_elapsed_mmss() {
        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(5), "00:05");
        assert_eq!(format_elapsed(65), "01:05");
        assert_eq!(format_elapsed(3599), "59:59");
    }

    #[test]
    fn format_elapsed_hours() {
        assert_eq!(format_elapsed(3600), "1:00:00");
        assert_eq!(format_elapsed(3661), "1:01:01");
    }

    #[test]
    fn log_caps_at_max_entries() {
        let log = EventLog::new();
        for i in 0..(MAX_ENTRIES + 10) {
            log.push(format!("line {i}"));
        }
        let entries = log.snapshot();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].text, "line 10");
        assert_eq!(
            entries[MAX_ENTRIES - 1].text,
            format!("line {}", MAX_ENTRIES + 9)
        );
    }

    #[test]
    fn log_entries_carry_a_timestamp() {
        let log = EventLog::new();
        log.push("hello");
        let entries = log.snapshot();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].ts.len(), 8);
        assert_eq!(entries[0].ts.chars().nth(2), Some(':'));
    }
}
