//! Operations log of the public relay (docs/battle-public-relay.md 4.5).
//!
//! One JSON object per line in `DIR/relay/relay-YYYY-MM-DD.jsonl` (UTC). It never holds names,
//! relayed data, or an IP address: `ip` is `sha256(daily salt || address)` cut to 16 digits, and
//! the salt lives only in memory.

use crate::timeutil;
use bms_battle_proto::ClientInfo;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// UNIX time in milliseconds (injectable for tests).
/// Lines are written together once this much is waiting.
const FLUSH_BYTES: usize = 64 * 1024;

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(timeutil::now_ms)
}

struct Inner {
    file: Option<(String, File)>,
    /// Lines not yet written (they go out every few seconds or at 64 KiB).
    buf: Vec<u8>,
    salt: [u8; 16],
    salt_date: String,
}

pub struct OpsLog {
    dir: PathBuf,
    clock: Clock,
    inner: Mutex<Inner>,
}

fn fresh_salt() -> [u8; 16] {
    let mut salt = [0_u8; 16];
    salt[..8].copy_from_slice(&crate::random_u64().to_le_bytes());
    salt[8..].copy_from_slice(&crate::random_u64().to_le_bytes());
    salt
}

/// A short, bounded copy of a client-supplied string.
fn clip(text: &str) -> String {
    text.chars().take(32).collect()
}

fn client_json(client: Option<&ClientInfo>) -> Value {
    match client {
        None => Value::Null,
        Some(client) => json!({
            "app": clip(&client.app),
            "build": client.build,
            "version": clip(&client.version),
            "os": clip(&client.os),
        }),
    }
}

impl OpsLog {
    /// `dir` is the folder that holds `relay-*.jsonl` (created when missing).
    pub fn new(dir: PathBuf, clock: Clock) -> Self {
        if let Err(err) = std::fs::create_dir_all(&dir) {
            tracing::warn!("cannot create {}: {err}", dir.display());
        }
        Self {
            dir,
            clock,
            inner: Mutex::new(Inner {
                file: None,
                buf: Vec::new(),
                salt: fresh_salt(),
                salt_date: String::new(),
            }),
        }
    }

    /// The hash that stands for `ip` in the log (stable within a UTC day).
    pub fn ip_hash(&self, ip: &str) -> String {
        let date = timeutil::date_string((self.clock)());
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.salt_date != date {
            if !inner.salt_date.is_empty() {
                inner.salt = fresh_salt();
            }
            inner.salt_date = date;
        }
        let mut hasher = Sha256::new();
        hasher.update(inner.salt);
        hasher.update(ip.as_bytes());
        let digest = hasher.finalize();
        digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    /// Appends one event; failures are only noted in the process log.
    pub fn write(&self, event: &str, fields: Value) {
        let t = (self.clock)();
        let mut map = Map::new();
        map.insert("t".into(), json!(t));
        map.insert("event".into(), json!(event));
        if let Value::Object(extra) = fields {
            map.extend(extra);
        }
        let Ok(mut line) = serde_json::to_string(&Value::Object(map)) else { return };
        line.push('\n');
        let date = timeutil::date_string(t);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.file.as_ref().is_none_or(|(d, _)| *d != date) {
            // A new day: what is waiting belongs to the file of the old day.
            Self::flush_locked(&mut inner);
            let path = self.dir.join(format!("relay-{date}.jsonl"));
            match OpenOptions::new().create(true).append(true).open(&path) {
                Ok(file) => inner.file = Some((date, file)),
                Err(err) => {
                    tracing::warn!("cannot open {}: {err}", path.display());
                    return;
                }
            }
        }
        inner.buf.extend_from_slice(line.as_bytes());
        if inner.buf.len() >= FLUSH_BYTES {
            Self::flush_locked(&mut inner);
        }
    }

    fn flush_locked(inner: &mut Inner) {
        if inner.buf.is_empty() {
            return;
        }
        let buf = std::mem::take(&mut inner.buf);
        if let Some((_, file)) = inner.file.as_mut()
            && let Err(err) = file.write_all(&buf).and_then(|()| file.flush())
        {
            tracing::warn!("cannot write the operations log: {err}");
        }
    }

    /// Writes what is waiting (called every few seconds and at shutdown).
    pub fn flush(&self) {
        Self::flush_locked(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner));
    }

    pub fn start(&self, bind: &str) {
        self.write("start", json!({ "build": bms_battle_proto::TOOL_BUILD, "bind": bind }));
    }

    pub fn conn_open(&self, conn: u64, ip: &str) {
        self.write("conn_open", json!({ "conn": conn, "ip": self.ip_hash(ip) }));
    }

    pub fn conn_close(&self, conn: u64, reason: &str, secs: u64, frames_in: u64, bytes_in: u64) {
        self.write(
            "conn_close",
            json!({ "conn": conn, "reason": reason, "secs": secs, "frames_in": frames_in, "bytes_in": bytes_in }),
        );
    }

    /// `capacity` is 2 for a room for two (docs/battle-arena.md 11.6).
    pub fn create(&self, conn: u64, room: &str, client: Option<&ClientInfo>, capacity: u8) {
        self.write(
            "create",
            json!({ "conn": conn, "room": room, "client": client_json(client), "capacity": capacity }),
        );
    }

    /// `capacity` is known once the room is found; `seat` is only given for an arena room that
    /// was entered.
    pub fn join(
        &self,
        conn: u64,
        room: &str,
        client: Option<&ClientInfo>,
        result: &str,
        capacity: Option<u8>,
        seat: Option<u8>,
    ) {
        let room: String = room.chars().take(12).collect();
        let mut fields = json!({
            "conn": conn, "room": room, "client": client_json(client), "result": result,
        });
        if let Some(capacity) = capacity {
            fields["capacity"] = json!(capacity);
        }
        if let Some(seat) = seat {
            fields["seat"] = json!(seat);
        }
        self.write("join", fields);
    }

    /// `seat` is only given for arena rooms.
    pub fn leave(&self, conn: u64, room: &str, reason: &str, seat: Option<u8>) {
        let mut fields = json!({ "conn": conn, "room": room, "reason": reason });
        if let Some(seat) = seat {
            fields["seat"] = json!(seat);
        }
        self.write("leave", fields);
    }

    pub fn limit(&self, ip: &str, kind: &str) {
        self.write("limit", json!({ "ip": self.ip_hash(ip), "kind": kind }));
    }

    pub fn report(&self, id: &str, kind: &str, result: &str) {
        self.write("report", json!({ "id": id, "kind": kind, "result": result }));
    }

    pub fn admin(&self, ip: &str, action: &str, result: &str) {
        self.write("admin", json!({ "ip": self.ip_hash(ip), "action": action, "result": result }));
    }

    /// Not in the 4.5 table: the info file could not be read (the previous content stays).
    pub fn info_error(&self, error: &str) {
        self.write("info_error", json!({ "error": clip(error) }));
    }
}
