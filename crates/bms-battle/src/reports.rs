//! Finishing, storing and sending reports (docs/battle-public-relay.md 7.3 to 7.6).
//!
//! The session decides what a report is about ([`crate::session::ReportData`]); this module adds
//! the log, fits the size limit, keeps `reports-pending/` and talks to the server's `/report`.

use crate::logging::{LogHub, Secret, scrub};
use crate::public_relay;
use crate::session::ReportData;
use crate::timeutil;
use bms_battle_proto::TOOL_BUILD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio_tungstenite::tungstenite;

/// Largest `session` report.
pub const SESSION_LIMIT: usize = 256 * 1024;
/// Largest `manual` report (the server takes 1 MiB; the frame must stay below that).
pub const MANUAL_LIMIT: usize = 900 * 1024;
/// A frame must be smaller than this.
pub const FRAME_LIMIT: usize = 1024 * 1024;
/// `log` of a report: the newest warnings and errors.
pub const LOG_LINES: usize = 200;
/// Time to wait for the server's answer.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Folder of the reports waiting to be sent, next to the executable.
pub const PENDING_DIR: &str = "reports-pending";
const MAX_PENDING_FILES: usize = 20;
const MAX_ATTEMPTS: u64 = 3;
const MAX_AGE_MS: u64 = 14 * 24 * 3600 * 1000;

pub struct ReportsHub {
    app_dir: Option<PathBuf>,
    log: Option<Arc<LogHub>>,
    /// Where reports go (the `/report` of the first public relay).
    report_url: Option<String>,
    connect_timeout: Duration,
    /// The report shown by the last preview; the next send uses exactly this.
    preview: Mutex<Option<Value>>,
}

/// Removes the oldest entries of the array at `path` (`n` of them); false when it is empty.
fn drop_front(report: &mut Value, path: &[&str], n: usize) -> bool {
    let mut cursor = &mut *report;
    for key in path {
        match cursor.get_mut(*key) {
            Some(next) => cursor = next,
            None => return false,
        }
    }
    match cursor.as_array_mut() {
        Some(list) if !list.is_empty() => {
            let n = n.min(list.len()).max(1);
            list.drain(..n);
            true
        }
        _ => false,
    }
}

fn size_of(report: &Value) -> usize {
    serde_json::to_string(report).map_or(usize::MAX, |text| text.len())
}

/// Shrinks `report` to `limit`: the lists of `order` lose their oldest entries, the first list
/// until it is empty, then the next.
fn fit(report: &mut Value, limit: usize, order: &[&[&str]]) {
    for path in order {
        loop {
            let size = size_of(report);
            if size <= limit {
                return;
            }
            let len = path
                .iter()
                .try_fold(&*report, |v, key| v.get(*key))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if len == 0 {
                break;
            }
            // Cut about the share that is too much, at least 1/16 of the list.
            let excess = (size - limit) as f64 / size as f64;
            let n = ((len as f64 * excess.max(0.0625)).ceil() as usize).min(len);
            if !drop_front(report, path, n) {
                break;
            }
        }
    }
}

impl ReportsHub {
    pub fn new(
        app_dir: Option<PathBuf>,
        log: Option<Arc<LogHub>>,
        relays: &[String],
        connect_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            app_dir,
            log,
            report_url: relays.first().and_then(|url| public_relay::report_url(url)),
            connect_timeout,
            preview: Mutex::new(None),
        })
    }

    pub fn app_dir(&self) -> Option<&Path> {
        self.app_dir.as_deref()
    }

    fn pending_dir(&self) -> Option<PathBuf> {
        self.app_dir.as_ref().map(|dir| dir.join(PENDING_DIR))
    }

    /// `log` lines (oldest first) of the level in `levels`, times counted from room entry.
    fn log_lines(&self, data: &ReportData, levels: &[&str], max: usize) -> Vec<Value> {
        let Some(hub) = &self.log else { return Vec::new() };
        let mut secrets: Vec<Secret> = data.secrets.clone();
        if let Some(dir) = &self.app_dir {
            secrets.push(Secret { text: dir.display().to_string(), replacement: "<dir>" });
        }
        let lines: Vec<_> = hub.ring().into_iter().filter(|l| levels.contains(&l.level)).collect();
        let skip = lines.len().saturating_sub(max);
        lines
            .into_iter()
            .skip(skip)
            .map(|line| {
                json!({
                    "t": line.t as i64 - data.entered_unix_ms as i64,
                    "level": line.level,
                    "target": line.target,
                    "msg": scrub(&line.msg, &secrets),
                })
            })
            .collect()
    }

    /// A `session` report (docs/battle-public-relay.md 7.3).
    pub fn build_session(&self, data: &ReportData) -> Value {
        let mut report = data.body.clone();
        report["made_at"] = json!(timeutil::now_ms());
        report["log"] = Value::Array(self.log_lines(data, &["warn", "error"], LOG_LINES));
        fit(&mut report, SESSION_LIMIT, &[&["log"]]);
        report
    }

    fn manual_body(&self, data: &ReportData) -> Value {
        let mut report = data.body.clone();
        report["kind"] = json!("manual");
        report["made_at"] = json!(timeutil::now_ms());
        report["log"] = Value::Array(self.log_lines(data, &["warn", "error"], LOG_LINES));
        report["debug_log"] =
            Value::Array(self.log_lines(data, &["debug", "info", "warn", "error"], usize::MAX));
        report["trace"] = data.trace.clone();
        fit(
            &mut report,
            MANUAL_LIMIT,
            &[&["trace", "link"], &["trace", "peer"], &["debug_log"], &["log"]],
        );
        report
    }

    /// The text shown for "see what will be sent" (without `comment` and `contact`). The next
    /// [`Self::build_manual`] sends exactly this.
    pub fn preview(&self, data: &ReportData) -> String {
        let report = self.manual_body(data);
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        *self.preview.lock().unwrap_or_else(PoisonError::into_inner) = Some(report);
        text
    }

    /// A `manual` report with the user's words (docs/battle-public-relay.md 7.5).
    pub fn build_manual(&self, data: &ReportData, comment: &str, contact: &str) -> Value {
        let cached = self.preview.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mut report = cached.unwrap_or_else(|| self.manual_body(data));
        report["comment"] = json!(comment);
        report["contact"] = json!(contact);
        fit(
            &mut report,
            MANUAL_LIMIT,
            &[&["trace", "link"], &["trace", "peer"], &["debug_log"], &["log"]],
        );
        report
    }

    /// Sends `report` to the server. `Err` holds the server's code or a short reason.
    pub async fn send(&self, report: &Value) -> Result<String, String> {
        let url = self.report_url.clone().ok_or_else(|| "no_server".to_string())?;
        let frame = json!({
            "type": "report",
            // Wire value: stays "bmz-battle" after the rename (docs/battle-rename.md 4.1).
            "client": { "app": "bmz-battle", "build": TOOL_BUILD },
            "report": report,
        })
        .to_string();
        if frame.len() >= FRAME_LIMIT {
            return Err("too_large".to_string());
        }
        let mut ws = tokio::time::timeout(
            self.connect_timeout,
            crate::server::connect_relay_within(&url, self.connect_timeout),
        )
        .await
        .map_err(|_| "unreachable".to_string())?
        .map_err(|_| "unreachable".to_string())?;
        ws.send(tungstenite::Message::Text(frame)).await.map_err(|_| "unreachable".to_string())?;
        let reply = tokio::time::timeout(REPLY_TIMEOUT, async {
            loop {
                match ws.next().await {
                    Some(Ok(tungstenite::Message::Text(text))) => return Some(text),
                    Some(Ok(tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_))) => {}
                    _ => return None,
                }
            }
        })
        .await
        .ok()
        .flatten();
        let _ = tokio::time::timeout(Duration::from_secs(1), ws.close(None)).await;
        let value: Value = reply
            .and_then(|text| serde_json::from_str(&text).ok())
            .ok_or_else(|| "no_reply".to_string())?;
        match value.get("type").and_then(Value::as_str) {
            Some("saved") => value
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| "bad_reply".to_string()),
            _ => Err(value
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("bad_reply")
                .chars()
                .take(32)
                .collect()),
        }
    }

    /// Writes `bms-battle-report-YYYYMMDD-HHMMSS.json` next to the executable; returns the path.
    pub fn save_file(&self, report: &Value) -> Option<String> {
        let dir = self.app_dir.as_ref()?;
        let name =
            format!("bms-battle-report-{}.json", timeutil::compact_datetime(timeutil::now_ms()));
        let path = dir.join(name);
        let text = serde_json::to_string_pretty(report).ok()?;
        std::fs::write(&path, text).ok()?;
        Some(path.display().to_string())
    }

    // ----- reports-pending ---------------------------------------------------------------------

    /// Writes (or rewrites) the pending file of a room. `None` when there is no usable folder.
    pub fn write_pending(&self, instance: &str, report: &Value, attempts: u64) -> Option<PathBuf> {
        let dir = self.pending_dir()?;
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("session-{instance}.json"));
        let entry =
            json!({ "attempts": attempts, "created": timeutil::now_ms(), "report": report });
        std::fs::write(&path, entry.to_string()).ok()?;
        Some(path)
    }

    /// A send failed: counts it, and removes the file after the third failure.
    pub fn note_failure(&self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(mut entry) = serde_json::from_str::<Value>(&text) else {
            let _ = std::fs::remove_file(path);
            return;
        };
        let attempts = entry.get("attempts").and_then(Value::as_u64).unwrap_or(0) + 1;
        if attempts >= MAX_ATTEMPTS {
            let _ = std::fs::remove_file(path);
        } else {
            entry["attempts"] = json!(attempts);
            let _ = std::fs::write(path, entry.to_string());
        }
    }

    /// Removes every pending file (the consent was withdrawn).
    pub fn clear_pending(&self) {
        let Some(dir) = self.pending_dir() else { return };
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// At start with consent `"on"`: sends what is left. Files that failed three times, beyond
    /// the newest 20, or older than 14 days are removed first.
    pub async fn send_pending(self: Arc<Self>) {
        let Some(dir) = self.pending_dir() else { return };
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let now = timeutil::now_ms();
        let mut files: Vec<(u64, PathBuf, Value)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let parsed = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let Some(value) = parsed else {
                let _ = std::fs::remove_file(&path);
                continue;
            };
            let created = value.get("created").and_then(Value::as_u64).unwrap_or(0);
            let attempts = value.get("attempts").and_then(Value::as_u64).unwrap_or(0);
            if attempts >= MAX_ATTEMPTS || now.saturating_sub(created) > MAX_AGE_MS {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            files.push((created, path, value));
        }
        files.sort_by_key(|(created, _, _)| std::cmp::Reverse(*created));
        for (_, path, _) in files.iter().skip(MAX_PENDING_FILES) {
            let _ = std::fs::remove_file(path);
        }
        for (_, path, value) in files.into_iter().take(MAX_PENDING_FILES) {
            let Some(report) = value.get("report") else { continue };
            match self.send(report).await {
                Ok(_) => {
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => self.note_failure(&path),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_cuts_the_first_list_then_the_next() {
        let big = "x".repeat(100);
        let mut report = json!({
            "a": (0..100).map(|i| json!([i, big])).collect::<Vec<_>>(),
            "b": (0..100).map(|i| json!([i, big])).collect::<Vec<_>>(),
        });
        let limit = size_of(&report) * 3 / 4;
        fit(&mut report, limit, &[&["a"], &["b"]]);
        assert!(size_of(&report) <= limit);
        assert_eq!(report["b"].as_array().map(Vec::len), Some(100));
        assert!(report["a"].as_array().is_some_and(|a| a.len() < 100));
        // The oldest entries (the front) go first.
        assert_ne!(report["a"][0][0], json!(0));
        fit(&mut report, 10, &[&["a"], &["b"]]);
        assert_eq!(report["a"].as_array().map(Vec::len), Some(0));
        assert_eq!(report["b"].as_array().map(Vec::len), Some(0));
    }
}
