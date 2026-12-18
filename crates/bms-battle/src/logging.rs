//! The tool's own log (docs/battle-public-relay.md 7.1): a file next to the executable and the
//! last lines in memory (for reports). Names, invite codes, the relay address and the tunnel
//! host are replaced before a line is stored.

use crate::timeutil;
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;

/// `bms-battle.log` is moved to `bms-battle.log.1` once it grows past this.
pub const LOG_ROTATE_BYTES: u64 = 1024 * 1024;
/// Lines kept in memory.
pub const RING_LINES: usize = 2000;
/// File name of the log.
pub const LOG_FILE_NAME: &str = "bms-battle.log";
/// Target prefix of the tool's own output.
const OWN_TARGET: &str = "bms_battle";

/// One line of the in-memory log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// UNIX time in milliseconds.
    pub t: u64,
    pub level: &'static str,
    pub target: String,
    pub msg: String,
}

/// A string to hide and what to put in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub text: String,
    pub replacement: &'static str,
}

struct FileSink {
    path: PathBuf,
    file: Option<File>,
    size: u64,
}

impl FileSink {
    fn open(&mut self) {
        match std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            Ok(file) => {
                self.size = file.metadata().map_or(0, |m| m.len());
                self.file = Some(file);
            }
            Err(_) => self.file = None,
        }
    }

    fn write_line(&mut self, line: &str) {
        if self.file.is_none() {
            self.open();
        }
        let Some(file) = self.file.as_mut() else { return };
        if file.write_all(line.as_bytes()).and_then(|()| file.write_all(b"\n")).is_err() {
            // Not writable: go on without the file.
            self.file = None;
            return;
        }
        self.size += line.len() as u64 + 1;
        if self.size > LOG_ROTATE_BYTES {
            self.file = None;
            let mut old = self.path.as_os_str().to_owned();
            old.push(".1");
            let old = PathBuf::from(old);
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&self.path, &old);
            self.size = 0;
        }
    }
}

#[derive(Default)]
struct Secrets {
    owners: Vec<(u64, Vec<Secret>)>,
}

/// The log of this process. Create one, install [`LogHub::layer`] (or [`LogHub::subscriber`]),
/// and give it to `AppOptions::log_hub`.
pub struct LogHub {
    file: Mutex<Option<FileSink>>,
    ring: Mutex<VecDeque<LogLine>>,
    secrets: Mutex<Secrets>,
}

impl LogHub {
    /// `file`: where `bms-battle.log` goes; `None` keeps the log in memory only.
    pub fn new(file: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            file: Mutex::new(file.map(|path| FileSink { path, file: None, size: 0 })),
            ring: Mutex::new(VecDeque::new()),
            secrets: Mutex::new(Secrets::default()),
        })
    }

    /// A layer that records the tool's own `info` and above into the file and `debug` and above
    /// into memory.
    pub fn layer<S>(self: &Arc<Self>) -> impl Layer<S> + Send + Sync + 'static
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        HubLayer { hub: self.clone() }.with_filter(filter_fn(|meta| {
            meta.target().starts_with(OWN_TARGET) && *meta.level() <= Level::DEBUG
        }))
    }

    /// A subscriber holding only this hub's layer (for `tracing::subscriber::set_default`).
    pub fn subscriber(self: &Arc<Self>) -> impl Subscriber + Send + Sync + 'static {
        tracing_subscriber::registry().with(self.layer())
    }

    /// The lines in memory, oldest first.
    pub fn ring(&self) -> Vec<LogLine> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }

    /// Replaces what `owner` asked to hide (an owner is one running session).
    pub fn set_secrets(&self, owner: u64, secrets: Vec<Secret>) {
        let mut guard = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        guard.owners.retain(|(id, _)| *id != owner);
        if !secrets.is_empty() {
            guard.owners.push((owner, secrets));
        }
    }

    fn all_secrets(&self) -> Vec<Secret> {
        let guard = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        guard.owners.iter().flat_map(|(_, s)| s.iter().cloned()).collect()
    }

    fn record(&self, level: &'static str, target: &str, msg: &str, to_file: bool) {
        let msg = scrub(msg, &self.all_secrets());
        let t = timeutil::now_ms();
        if to_file
            && let Some(sink) = self.file.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
        {
            let line = format!("{} {level:<5} {target}: {}", timeutil::iso_datetime(t), msg);
            sink.write_line(&line.replace('\n', " "));
        }
        let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        if ring.len() >= RING_LINES {
            ring.pop_front();
        }
        ring.push_back(LogLine { t, level, target: target.to_string(), msg });
    }
}

struct HubLayer {
    hub: Arc<LogHub>,
}

#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: String,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

fn level_name(level: &Level) -> &'static str {
    match *level {
        Level::ERROR => "error",
        Level::WARN => "warn",
        Level::INFO => "info",
        Level::DEBUG => "debug",
        Level::TRACE => "trace",
    }
}

impl<S: Subscriber> Layer<S> for HubLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let msg = format!("{}{}", visitor.message, visitor.fields);
        let to_file = *meta.level() <= Level::INFO;
        self.hub.record(level_name(meta.level()), meta.target(), &msg, to_file);
    }
}

/// Replaces `secrets` and the user name inside `\Users\<name>\`, `/Users/<name>/` and
/// `/home/<name>/` paths.
pub fn scrub(text: &str, secrets: &[Secret]) -> String {
    let mut ordered: Vec<&Secret> =
        secrets.iter().filter(|s| s.text.chars().count() >= 2).collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.text.len()));
    let mut out = text.to_string();
    for secret in ordered {
        out = out.replace(&secret.text, secret.replacement);
    }
    scrub_user_paths(&out)
}

/// `\Users\x\` -> `\Users\<user>\` (and the same for `/Users/` and `/home/`).
pub fn scrub_user_paths(text: &str) -> String {
    let mut out = text.to_string();
    for marker in ["\\Users\\", "/Users/", "/home/"] {
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.find(marker) {
            let (head, tail) = rest.split_at(at + marker.len());
            result.push_str(head);
            let end = tail.find(['\\', '/', '"', '\'', ' ']).unwrap_or(tail.len());
            if end == 0 || &tail[..end] == "<user>" {
                rest = tail;
                continue;
            }
            result.push_str("<user>");
            rest = &tail[end..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_paths_and_secrets_are_replaced() {
        let secrets = [
            Secret { text: "alice".into(), replacement: "<name>" },
            Secret {
                text: "wss://x.trycloudflare.com/room#K7M2QX".into(),
                replacement: "<invite>",
            },
        ];
        let text = "alice vs bob at C:\\Users\\mrm\\bmz\\a.json /home/bob/x wss://x.trycloudflare.com/room#K7M2QX";
        let out = scrub(text, &secrets);
        assert!(!out.contains("alice") && !out.contains("mrm") && !out.contains("trycloudflare"));
        assert!(out.contains("\\Users\\<user>\\bmz") && out.contains("/home/<user>/x"));
        assert!(out.contains("<name>") && out.contains("<invite>"));
    }
}
