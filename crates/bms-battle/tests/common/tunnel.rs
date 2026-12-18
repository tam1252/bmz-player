//! Stand-in tunnel (docs/battle.md 12.4, 12.9) and process helpers for the tunnel-related
//! acceptance tests. The stand-in is a Python script run as the tunnel command; it never starts
//! the real cloudflared. Child processes are checked and stopped by PID only (never by image
//! name). Tests that need Python print a SKIP line and return when no interpreter is found.
#![allow(dead_code)]

use bms_battle::server::AppOptions;
use bms_battle::session::SessionParams;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Upper bound for every wait that depends on another process.
pub const LONG: Duration = Duration::from_secs(20);
/// Polling interval for file and process checks.
pub const POLL: Duration = Duration::from_millis(100);
/// The tunnel host the stand-in prints.
pub const TUNNEL_HOST: &str = "abc-def.trycloudflare.com";

/// Stand-in tunnel. argv: script, PID log, [delay seconds before the URL], [`exit-first`].
/// Every start appends its PID to the log (one line per child started). It prints a
/// cloudflared-like line with the tunnel URL to stderr after the delay, then sleeps. With
/// `exit-first` the first child (the log was empty) exits on its own 1.5 s after the URL.
pub const STAND_IN_LOG: &str = r#"
import os, sys, time
log = sys.argv[1]
delay = float(sys.argv[2]) if len(sys.argv) > 2 else 0.0
exit_first = len(sys.argv) > 3 and sys.argv[3] == "exit-first"
prev = 0
if os.path.exists(log):
    prev = len(open(log).read().split())
with open(log, "a") as f:
    f.write(str(os.getpid()) + "\n")
time.sleep(delay)
sys.stderr.write("INF |  Your quick Tunnel has been created! Visit it at https://abc-def.trycloudflare.com\n")
sys.stderr.flush()
if exit_first and prev == 0:
    time.sleep(1.5)
    sys.exit(0)
time.sleep(600)
"#;

/// A working Python interpreter: `PYTHON`, else the first `python` / `python3` on the PATH that
/// runs. `None` (and a SKIP line) when there is none.
pub fn python(test: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PYTHON") {
        candidates.push(PathBuf::from(path));
    }
    let finder = if cfg!(windows) { "where" } else { "which" };
    for name in ["python", "python3"] {
        if let Ok(out) = Command::new(finder).arg(name).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let line = line.trim();
                if !line.is_empty() {
                    candidates.push(PathBuf::from(line));
                }
            }
        }
    }
    let found = candidates.into_iter().find(|candidate| {
        Command::new(candidate)
            .args(["-c", "import sys"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if found.is_none() {
        eprintln!("SKIP {test}: no working Python interpreter (set PYTHON or put python on PATH)");
    }
    found
}

/// Whether the process with this PID exists. Checks the PID only, never the image name.
pub fn process_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// Waits (async, so the runtime keeps running the kill) until the process is gone.
pub async fn wait_until_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + LONG;
    while process_alive(pid) {
        assert!(Instant::now() < deadline, "{what}: process {pid} still alive after {LONG:?}");
        tokio::time::sleep(POLL).await;
    }
}

/// The PIDs written to a stand-in log so far (one per child started).
pub fn read_pids(log: &Path) -> Vec<u32> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// Waits until the log holds at least `n` PIDs; returns them.
pub async fn wait_for_pids(log: &Path, n: usize) -> Vec<u32> {
    let deadline = Instant::now() + LONG;
    loop {
        let pids = read_pids(log);
        if pids.len() >= n {
            return pids;
        }
        assert!(Instant::now() < deadline, "expected {n} tunnel starts, log has {pids:?}");
        tokio::time::sleep(POLL).await;
    }
}

/// A free TCP port on 127.0.0.1 (found by binding port 0 and closing it again).
pub fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind port 0");
    listener.local_addr().expect("local addr").port()
}

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temporary directory unique to this test run (process, time and a counter); removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_nanos();
        let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("bmz-tunnel-{tag}-{}-{nanos}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, body).expect("write stand-in script");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Options with the stand-in tunnel: `python script log [extra...]`, prewarm enabled, the
/// embedded relay on a free port, the probe off (the stand-in has no real address).
pub fn stand_in_options(python: &Path, script: &Path, log: &Path, extra: &[&str]) -> AppOptions {
    let mut options = AppOptions::new(0);
    options.session = SessionParams { go_delay_ms: 200, ..SessionParams::default() };
    options.config.tunnel = "auto".to_string();
    options.config.relay_url = String::new();
    options.config.prewarm = true;
    options.tunnel_command = Some(python.to_path_buf());
    let mut args = vec![script.display().to_string(), log.display().to_string()];
    args.extend(extra.iter().map(|s| (*s).to_string()));
    options.tunnel_args = Some(args);
    options.tunnel_timeout = LONG;
    options.tunnel_probe = false;
    options.embedded_relay_port = 0;
    options.prewarm = true;
    options
}
