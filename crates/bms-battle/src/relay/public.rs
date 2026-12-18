//! Shared state and settings of the public relay (docs/battle-public-relay.md 4).

use super::info::{self, InfoDoc, Loaded};
use super::intake::ReportStore;
use super::limits::{Limiter, Limits};
use super::oplog::{Clock, OpsLog, system_clock};
use crate::timeutil;
use axum::http::HeaderMap;
use bms_battle_proto::ClientInfo;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const GIB: u64 = 1024 * 1024 * 1024;

/// Everything `relay --public` is configured with. Tests replace the limits, the intervals and
/// the clock.
#[derive(Clone)]
pub struct PublicConfig {
    /// Where `relay/` and `reports/` live (`--data-dir`).
    pub data_dir: PathBuf,
    /// Read the client address from this HTTP header (`--client-ip-header`).
    pub client_ip_header: Option<String>,
    /// `--admin-local-only`: `/admin` answers 404 to requests that carry `client_ip_header`
    /// (requests that came through the tunnel). Needs `client_ip_header`.
    pub admin_local_only: bool,
    /// `--info-file`.
    pub info_file: Option<PathBuf>,
    /// How often the info file is read again (default 60 s).
    pub info_reload_interval: Duration,
    /// The admin password. `/admin` is enabled only when it has 32 characters or more.
    pub admin_token: Option<String>,
    pub limits: Limits,
    /// UNIX time in milliseconds; the date folders and the daily salt follow it.
    pub clock: Clock,
    /// Build number of this server (`info.build`).
    pub server_build: u32,
    /// How often rooms are checked for time-outs (default 5 s).
    pub sweep_interval: Duration,
    /// How often the operations log is written (default 5 s; also at 64 KiB and at shutdown).
    pub ops_flush_interval: Duration,
    /// How often old files are removed (default 1 hour; also once at start).
    pub maintenance_interval: Duration,
    /// Operations log files older than this many days are removed (default 30).
    pub relay_log_days: u64,
    /// Report folders older than this many days are removed (default 90).
    pub report_days: u64,
    /// `reports/` above this size loses its oldest days (default 1 GiB).
    pub reports_max_bytes: u64,
    /// Time allowed for the first frame of `/report` and `/admin` (default 5 s).
    pub first_frame_timeout: Duration,
}

impl PublicConfig {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            client_ip_header: None,
            admin_local_only: false,
            info_file: None,
            info_reload_interval: Duration::from_secs(60),
            admin_token: None,
            limits: Limits::default(),
            clock: system_clock(),
            server_build: bms_battle_proto::TOOL_BUILD,
            sweep_interval: Duration::from_secs(5),
            ops_flush_interval: Duration::from_secs(5),
            maintenance_interval: Duration::from_secs(3600),
            relay_log_days: 30,
            report_days: 90,
            reports_max_bytes: GIB,
            first_frame_timeout: Duration::from_secs(5),
        }
    }
}

pub(super) struct PublicState {
    pub cfg: PublicConfig,
    pub limiter: Limiter,
    pub oplog: OpsLog,
    pub store: ReportStore,
    pub started: Instant,
    pub admin_enabled: bool,
    info: Mutex<(InfoDoc, String)>,
}

impl PublicState {
    pub fn new(cfg: PublicConfig) -> Self {
        let oplog = OpsLog::new(cfg.data_dir.join("relay"), cfg.clock.clone());
        let store = ReportStore::new(
            cfg.data_dir.join("reports"),
            cfg.clock.clone(),
            cfg.reports_max_bytes,
        );
        let admin_enabled = cfg.admin_token.as_ref().is_some_and(|t| t.chars().count() >= 32);
        let state = Self {
            limiter: Limiter::new(cfg.limits.clone()),
            info: Mutex::new((InfoDoc::defaults(cfg.server_build), String::new())),
            oplog,
            store,
            started: Instant::now(),
            admin_enabled,
            cfg,
        };
        state.reload_info();
        state
    }

    pub fn now_ms(&self) -> u64 {
        (self.cfg.clock)()
    }

    pub fn info_doc(&self) -> InfoDoc {
        self.info.lock().unwrap_or_else(PoisonError::into_inner).0.clone()
    }

    /// Reads the info file again. A file that cannot be used keeps the previous content and is
    /// noted once in the operations log.
    pub fn reload_info(&self) {
        let Some(path) = &self.cfg.info_file else { return };
        let loaded = info::load(path, self.cfg.server_build);
        let mut guard = self.info.lock().unwrap_or_else(PoisonError::into_inner);
        match loaded {
            Loaded::Doc(doc, text) => *guard = (doc, text),
            Loaded::Broken(message, text) => {
                if guard.1 != text || text.is_empty() {
                    guard.1 = text;
                    drop(guard);
                    self.oplog.info_error(&message);
                }
            }
        }
    }

    /// True when `client` names a build older than `min_build`. No `client`: never too old.
    pub fn too_old(&self, client: Option<&ClientInfo>) -> bool {
        client.is_some_and(|client| client.build < self.info_doc().min_build)
    }

    /// The address limits are counted for: the last element of the configured header, else the
    /// address of the connection.
    pub fn client_key(&self, headers: &HeaderMap, peer: SocketAddr) -> String {
        if let Some(name) = &self.cfg.client_ip_header
            && let Some(value) = headers.get(name.as_str()).and_then(|v| v.to_str().ok())
            && let Some(last) = value.rsplit(',').next().map(str::trim)
            && !last.is_empty()
        {
            return last.chars().take(64).collect();
        }
        peer.ip().to_string()
    }

    /// True when `/admin` must answer 404 because the request came through the tunnel.
    pub fn admin_hidden(&self, headers: &HeaderMap) -> bool {
        self.cfg.admin_local_only
            && self.cfg.client_ip_header.as_deref().is_some_and(|name| headers.contains_key(name))
    }

    /// Removes old files and enforces the size limit (also run once at start).
    pub fn maintenance(&self) {
        let today = timeutil::days_of(self.now_ms());
        let dir = self.cfg.data_dir.join("relay");
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let date = name.strip_prefix("relay-").and_then(|n| n.strip_suffix(".jsonl"));
                if let Some(days) = date.and_then(timeutil::parse_date)
                    && today - days > self.cfg.relay_log_days as i64
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        self.store.maintenance(self.cfg.report_days);
    }
}
