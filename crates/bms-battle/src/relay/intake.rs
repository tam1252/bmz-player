//! `/report`: receiving the tool's records (docs/battle-public-relay.md 8).

use super::oplog::Clock;
use super::public::PublicState;
use super::{Shared, first_text_frame};
use crate::timeutil;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Largest `report` of kind `session`.
pub const SESSION_MAX_BYTES: usize = 256 * 1024;
/// Largest `report` of kind `manual`.
pub const MANUAL_MAX_BYTES: usize = 1024 * 1024;
/// Frames above this are answered with `too_large` without looking at them.
const FRAME_MAX_BYTES: usize = 8 * 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub enum SaveError {
    StorageFull,
    Io,
}

struct StoreInner {
    bytes: u64,
    last_prune: String,
}

/// `DIR/reports/YYYY-MM-DD/<id>.json` plus `DIR/reports/index.jsonl`.
pub struct ReportStore {
    dir: PathBuf,
    clock: Clock,
    max_bytes: u64,
    inner: Mutex<StoreInner>,
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => dir_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Date folders of `reports/`, oldest first: (day number, name, path).
fn date_dirs(dir: &Path) -> Vec<(i64, String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<(i64, String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            timeutil::parse_date(&name).map(|days| (days, name, e.path()))
        })
        .collect();
    dirs.sort();
    dirs
}

/// `R-` and 8 characters of the room code alphabet.
fn new_id() -> String {
    format!("R-{}", super::random_chars(8))
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 10
        && id.starts_with("R-")
        && id[2..].bytes().all(|b| super::ROOM_ALPHABET.contains(&b))
}

fn engine_of(report: &Value, who: &str) -> Value {
    report
        .get(who)
        .and_then(|p| p.get("engine"))
        .cloned()
        .filter(Value::is_string)
        .unwrap_or(Value::Null)
}

/// The engines of a stored report in the order of the index line: `player` and `peer` for
/// `schema` 1; the own player and then every one of `peers` for `schema` 2
/// (docs/battle-arena.md 15.4).
fn engines_of(report: &Value) -> Vec<Value> {
    if report.get("schema").and_then(Value::as_u64) != Some(2) {
        return vec![engine_of(report, "player"), engine_of(report, "peer")];
    }
    let mut engines = vec![engine_of(report, "player")];
    for peer in report.get("peers").and_then(Value::as_array).into_iter().flatten() {
        engines.push(peer.get("engine").cloned().filter(Value::is_string).unwrap_or(Value::Null));
    }
    engines
}

/// What `schema` and `kind` of a report may be (docs/battle-public-relay.md 8, docs/battle-arena.md
/// 15.4): `session` and `manual` of `schema` 1, `arena_session` and `manual` of `schema` 2.
fn accepted(schema: Option<u64>, kind: Option<&str>) -> bool {
    matches!(
        (schema, kind),
        (Some(1), Some("session" | "manual")) | (Some(2), Some("arena_session" | "manual"))
    )
}

/// The line `index.jsonl` gets for a stored report.
fn index_line(id: &str, received_at: u64, date: &str, report: &Value) -> Value {
    let mut checks: Vec<String> = report
        .get("rounds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|round| round.get("checks").and_then(Value::as_array))
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_string))
        .collect();
    checks.sort();
    checks.dedup();
    let has_comment =
        report.get("comment").and_then(Value::as_str).is_some_and(|c| !c.trim().is_empty());
    let mut line = json!({
        "id": id,
        "received_at": received_at,
        "date": date,
        "kind": report.get("kind").cloned().unwrap_or(Value::Null),
        "session": report.get("session").cloned().unwrap_or(Value::Null),
        "build": report.get("tool").and_then(|t| t.get("build")).cloned().unwrap_or(Value::Null),
        "engines": engines_of(report),
        "checks": checks,
        "has_comment": has_comment,
    });
    // Only `schema` 2 has a room size.
    if report.get("schema").and_then(Value::as_u64) == Some(2) {
        line["capacity"] = report
            .get("connection")
            .and_then(|c| c.get("capacity"))
            .cloned()
            .filter(Value::is_u64)
            .unwrap_or(Value::Null);
    }
    line
}

impl ReportStore {
    pub fn new(dir: PathBuf, clock: Clock, max_bytes: u64) -> Self {
        if let Err(err) = std::fs::create_dir_all(&dir) {
            tracing::warn!("cannot create {}: {err}", dir.display());
        }
        let bytes = dir_size(&dir);
        Self {
            dir,
            clock,
            max_bytes,
            inner: Mutex::new(StoreInner { bytes, last_prune: String::new() }),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).bytes
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("index.jsonl")
    }

    /// Removes the oldest date folders (never `keep`) until `bytes + extra` fits.
    fn evict(&self, inner: &mut StoreInner, extra: u64, keep: &str) -> bool {
        for (_, name, path) in date_dirs(&self.dir) {
            if inner.bytes + extra <= self.max_bytes {
                break;
            }
            if name == keep {
                continue;
            }
            let size = dir_size(&path);
            if std::fs::remove_dir_all(&path).is_ok() {
                inner.bytes = inner.bytes.saturating_sub(size);
            }
        }
        inner.bytes + extra <= self.max_bytes
    }

    /// Stores a report; returns its number.
    pub fn save(&self, client: Value, report: Value) -> Result<String, SaveError> {
        let now = (self.clock)();
        let date = timeutil::date_string(now);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let provisional = (serde_json::to_string(&report).map_or(0, |s| s.len()) + 512) as u64;
        if !self.evict(&mut inner, provisional, &date) {
            return Err(SaveError::StorageFull);
        }
        let day_dir = self.dir.join(&date);
        std::fs::create_dir_all(&day_dir).map_err(|_| SaveError::Io)?;
        let id = loop {
            let id = new_id();
            if !day_dir.join(format!("{id}.json")).exists() {
                break id;
            }
        };
        let line = index_line(&id, now, &date, &report);
        let stored = json!({ "id": id, "received_at": now, "client": client, "report": report });
        let text = serde_json::to_string(&stored).map_err(|_| SaveError::Io)?;
        std::fs::write(day_dir.join(format!("{id}.json")), &text).map_err(|_| SaveError::Io)?;
        inner.bytes += text.len() as u64;
        let mut index = line.to_string();
        index.push('\n');
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.index_path())
            .and_then(|mut f| std::io::Write::write_all(&mut f, index.as_bytes()));
        if appended.is_ok() {
            inner.bytes += index.len() as u64;
        }
        Ok(id)
    }

    /// Removes folders older than `days`, enforces the size limit, and drops the index lines of
    /// removed folders (at least once per UTC day).
    pub fn maintenance(&self, days: u64) {
        let now = (self.clock)();
        let today = timeutil::days_of(now);
        let today_name = timeutil::date_string(now);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut removed = false;
        for (day, _, path) in date_dirs(&self.dir) {
            if today - day > days as i64 && std::fs::remove_dir_all(&path).is_ok() {
                removed = true;
            }
        }
        inner.bytes = dir_size(&self.dir);
        let before = inner.bytes;
        self.evict(&mut inner, 0, &today_name);
        removed |= inner.bytes != before;
        if removed || inner.last_prune != today_name {
            self.prune_index();
            inner.last_prune = today_name;
            inner.bytes = dir_size(&self.dir);
        }
    }

    fn prune_index(&self) {
        let Ok(text) = std::fs::read_to_string(self.index_path()) else { return };
        let kept: Vec<&str> = text
            .lines()
            .filter(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v.get("date").and_then(Value::as_str).map(str::to_string))
                    .is_none_or(|date| self.dir.join(date).is_dir())
            })
            .collect();
        let mut out = kept.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let tmp = self.dir.join("index.jsonl.tmp");
        if std::fs::write(&tmp, out).is_ok() {
            let _ = std::fs::rename(&tmp, self.index_path());
        }
    }

    /// Index lines after `after`, oldest first. An unknown `after` starts from the beginning.
    pub fn list(&self, after: Option<&str>, limit: usize) -> (Vec<Value>, bool) {
        let _guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let text = std::fs::read_to_string(self.index_path()).unwrap_or_default();
        let items: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let start =
            after.and_then(|id| items.iter().position(|i| i["id"] == id)).map_or(0, |pos| pos + 1);
        let rest = &items[start.min(items.len())..];
        (rest.iter().take(limit).cloned().collect(), rest.len() > limit)
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        if !valid_id(id) {
            return None;
        }
        let _guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        date_dirs(&self.dir).into_iter().rev().find_map(|(_, _, path)| {
            let text = std::fs::read_to_string(path.join(format!("{id}.json"))).ok()?;
            serde_json::from_str(&text).ok()
        })
    }
}

pub(super) async fn handler(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(public) = shared.public.clone() else { return StatusCode::NOT_FOUND.into_response() };
    if headers.contains_key(ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = public.client_key(&headers, peer);
    ws.max_message_size(FRAME_MAX_BYTES)
        .max_frame_size(FRAME_MAX_BYTES)
        .on_upgrade(move |socket| connection(socket, public, ip))
}

async fn connection(mut socket: WebSocket, public: Arc<PublicState>, ip: String) {
    let reply = match first_text_frame(&mut socket, public.cfg.first_frame_timeout).await {
        Some(text) => process(&public, &ip, &text),
        None => None,
    };
    if let Some(reply) = reply {
        let _ = tokio::time::timeout(WRITE_TIMEOUT, socket.send(Message::Text(reply.to_string())))
            .await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close()).await;
}

fn error(code: &str) -> Option<Value> {
    Some(json!({ "type": "error", "code": code }))
}

fn process(public: &PublicState, ip: &str, text: &str) -> Option<Value> {
    let now = Instant::now();
    if public.limiter.reports_full(ip, now) {
        public.oplog.limit(ip, "reports");
        public.oplog.report("", "", "rate_limited");
        return error("rate_limited");
    }
    if text.len() > MANUAL_MAX_BYTES + 64 * 1024 {
        public.oplog.report("", "", "too_large");
        return error("too_large");
    }
    let Ok(mut frame) = serde_json::from_str::<Value>(text) else {
        public.oplog.report("", "", "bad_request");
        return error("bad_request");
    };
    let report = frame.get_mut("report").map(Value::take);
    let valid = frame.get("type").and_then(Value::as_str) == Some("report");
    let kind =
        report.as_ref().and_then(|r| r.get("kind")).and_then(Value::as_str).map(str::to_string);
    let schema = report.as_ref().and_then(|r| r.get("schema")).and_then(Value::as_u64);
    let schema_ok = accepted(schema, kind.as_deref());
    let limit = match kind.as_deref() {
        Some("session" | "arena_session") => SESSION_MAX_BYTES,
        Some("manual") => MANUAL_MAX_BYTES,
        _ => 0,
    };
    let (Some(report), true, true, true) = (report, valid, schema_ok, limit > 0) else {
        public.oplog.report("", "", "bad_request");
        return error("bad_request");
    };
    let kind = kind.unwrap_or_default();
    if serde_json::to_string(&report).map_or(usize::MAX, |s| s.len()) > limit {
        public.oplog.report("", &kind, "too_large");
        return error("too_large");
    }
    let client = frame.get("client").cloned().unwrap_or(Value::Null);
    match public.store.save(client, report) {
        Ok(id) => {
            public.limiter.report_saved(ip, now);
            public.oplog.report(&id, &kind, "ok");
            Some(json!({ "type": "saved", "id": id }))
        }
        Err(SaveError::StorageFull) => {
            public.oplog.report("", &kind, "storage_full");
            error("storage_full")
        }
        Err(SaveError::Io) => {
            public.oplog.report("", &kind, "storage_full");
            error("storage_full")
        }
    }
}
