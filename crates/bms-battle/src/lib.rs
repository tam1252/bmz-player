//! bms-battle: remote battle tool for BMZ Player (see `docs/battle.md`).
//!
//! The crate is a library (used in-process by tests) plus a thin CLI in `main.rs`.

#![deny(unsafe_code)]

pub mod config;
mod dns;
pub mod embedded;
pub mod job;
pub mod link;
pub mod logging;
pub mod public_relay;
pub mod relay;
pub mod reports;
pub mod reports_cli;
pub mod server;
pub mod session;
pub mod sim;
pub mod timer;
pub mod timeutil;

use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Handle of a running server (relay or local app). Dropping it does not stop the server.
pub struct ServerHandle {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    pub(crate) fn new(
        addr: SocketAddr,
        shutdown: watch::Sender<bool>,
        tasks: Vec<JoinHandle<()>>,
    ) -> Self {
        Self { addr, shutdown, tasks }
    }

    /// The bound address (the real port when `0` was requested).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signals shutdown and waits (at most 2 s per task) for the server tasks to end.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        for mut task in self.tasks {
            if tokio::time::timeout(Duration::from_secs(2), &mut task).await.is_err() {
                task.abort();
            }
        }
    }

    /// Waits until the server tasks end on their own.
    pub async fn wait(self) {
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

/// A random `u64` from the OS (falls back to the clock if the OS source fails).
pub fn random_u64() -> u64 {
    let mut buf = [0_u8; 8];
    if getrandom::getrandom(&mut buf).is_ok() {
        return u64::from_le_bytes(buf);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03
}

/// Truncates to at most `max` Unicode scalar values.
pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}
