//! Limits of the public relay (docs/battle-public-relay.md 4.3).
//!
//! Counting uses simple fixed windows. The values are constants in production; tests replace
//! them through [`Limits`] in `PublicConfig`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
/// Seconds of the server-wide delivery rate the server-wide bucket holds.
const OUT_SERVER_BURST_SECS: u64 = 30;

/// Every limit of the public relay and of the intake / admin endpoints.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Simultaneous connections per IP address.
    pub conns_per_ip: usize,
    /// New connections per IP address and window.
    pub new_conns: u32,
    pub new_conns_window: Duration,
    /// Room creations per IP address and window.
    pub creates: u32,
    pub creates_window: Duration,
    /// Joins of rooms that do not exist, per IP address and window.
    pub bad_joins: u32,
    pub bad_joins_window: Duration,
    /// How long joins are refused after `bad_joins` was exceeded.
    pub bad_join_ban: Duration,
    /// Frames a connection may send per window.
    pub frames: u32,
    pub frames_window: Duration,
    /// Delivered bytes (docs/battle-public-relay.md 17.2): token buckets that hold at most
    /// `*_capacity` bytes and get `*_refill` bytes back per second. A `relay` frame counts its
    /// size times the number of recipients, any other frame its size.
    pub out_conn_capacity: u64,
    pub out_conn_refill: u64,
    pub out_ip_capacity: u64,
    pub out_ip_refill: u64,
    /// An address is forgotten this long after its last connection closed.
    pub out_ip_forget: Duration,
    pub out_server_capacity: u64,
    pub out_server_refill: u64,
    /// After the server-wide bucket was exceeded, `create` gets `server_full` for this long.
    pub server_full_after: Duration,
    /// Connections of the whole server.
    pub max_conns: usize,
    /// Rooms of the whole server.
    pub max_rooms: usize,
    /// A room with a single member is removed after this long.
    pub lonely_room: Duration,
    /// A room is removed after this long.
    pub room_lifetime: Duration,
    /// Reports per IP address and window.
    pub reports: u32,
    pub reports_window: Duration,
    /// Failed admin authentications per IP address and window; after that, refused for `ban`.
    pub admin_fails: u32,
    pub admin_window: Duration,
    pub admin_ban: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            conns_per_ip: 8,
            new_conns: 30,
            new_conns_window: Duration::from_secs(60),
            creates: 10,
            creates_window: Duration::from_secs(600),
            bad_joins: 20,
            bad_joins_window: Duration::from_secs(600),
            bad_join_ban: Duration::from_secs(600),
            frames: 4000,
            frames_window: Duration::from_secs(10),
            out_conn_capacity: 4 * MIB,
            out_conn_refill: 64 * KIB,
            out_ip_capacity: 16 * MIB,
            out_ip_refill: 256 * KIB,
            out_ip_forget: Duration::from_secs(600),
            out_server_capacity: OUT_SERVER_BURST_SECS * 4096 * KIB,
            out_server_refill: 4096 * KIB,
            server_full_after: Duration::from_secs(10),
            max_conns: 5000,
            max_rooms: 2000,
            lonely_room: Duration::from_secs(30 * 60),
            room_lifetime: Duration::from_secs(6 * 3600),
            reports: 20,
            reports_window: Duration::from_secs(3600),
            admin_fails: 5,
            admin_window: Duration::from_secs(3600),
            admin_ban: Duration::from_secs(3600),
        }
    }
}

impl Limits {
    /// `--max-out-kib-per-sec`: the server-wide delivery rate; the bucket holds 30 seconds of it.
    pub fn set_max_out_kib_per_sec(&mut self, kib: u64) {
        self.out_server_refill = kib.saturating_mul(KIB);
        self.out_server_capacity = self.out_server_refill.saturating_mul(OUT_SERVER_BURST_SECS);
    }
}

/// A token bucket counted in bytes. It starts full; what was used comes back over time.
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn full(capacity: u64, now: Instant) -> Self {
        Self { tokens: capacity as f64, at: now }
    }

    /// Takes `amount`; false (and nothing taken) when the bucket holds less.
    fn take(&mut self, now: Instant, amount: u64, capacity: u64, refill: u64) -> bool {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens = (self.tokens + elapsed * refill as f64).min(capacity as f64);
        self.at = self.at.max(now);
        if amount as f64 <= self.tokens {
            self.tokens -= amount as f64;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
struct Window {
    start: Option<Instant>,
    count: u32,
}

impl Window {
    fn expired(&self, now: Instant, span: Duration) -> bool {
        self.start.is_none_or(|start| now.saturating_duration_since(start) >= span)
    }

    /// Counts one event; true while the count is within `max`.
    fn hit(&mut self, now: Instant, span: Duration, max: u32) -> bool {
        if self.expired(now, span) {
            self.start = Some(now);
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        self.count <= max
    }

    /// Whether `max` events were already counted in the current window.
    fn full(&self, now: Instant, span: Duration, max: u32) -> bool {
        !self.expired(now, span) && self.count >= max
    }
}

#[derive(Default)]
struct IpState {
    conns: usize,
    new_conns: Window,
    creates: Window,
    bad_joins: Window,
    join_ban_until: Option<Instant>,
    reports: Window,
    admin_fails: Window,
    admin_ban_until: Option<Instant>,
    /// Delivered-bytes bucket of all connections of this address (made on first use).
    out: Option<Bucket>,
    /// When the last connection of this address closed.
    closed_at: Option<Instant>,
}

/// The server-wide delivered-bytes bucket.
struct ServerOut {
    bucket: Bucket,
    /// `create` gets `server_full` until then.
    full_until: Option<Instant>,
}

/// The per-IP counters, the server-wide connection count and the server-wide bucket.
pub struct Limiter {
    pub limits: Limits,
    ips: Mutex<HashMap<String, IpState>>,
    total: AtomicUsize,
    server_out: Mutex<ServerOut>,
}

/// Why a connection was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `rate_limited`; the text is the `limit` kind for the operations log.
    Rate(&'static str),
    /// `server_full`.
    Full,
}

impl Limiter {
    pub fn new(limits: Limits) -> Self {
        let bucket = Bucket::full(limits.out_server_capacity, Instant::now());
        Self {
            limits,
            ips: Mutex::new(HashMap::new()),
            total: AtomicUsize::new(0),
            server_out: Mutex::new(ServerOut { bucket, full_until: None }),
        }
    }

    fn ips(&self) -> MutexGuard<'_, HashMap<String, IpState>> {
        self.ips.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn connections(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }

    /// Registers a new connection of `ip`; pair with [`Self::close_conn`] when it is accepted.
    pub fn open_conn(&self, ip: &str, now: Instant) -> Result<(), Refusal> {
        let l = &self.limits;
        let mut ips = self.ips();
        let state = ips.entry(ip.to_string()).or_default();
        if state.conns >= l.conns_per_ip {
            return Err(Refusal::Rate("conns"));
        }
        if !state.new_conns.hit(now, l.new_conns_window, l.new_conns) {
            return Err(Refusal::Rate("new_conns"));
        }
        if self.total.load(Ordering::Relaxed) >= l.max_conns {
            return Err(Refusal::Full);
        }
        state.conns += 1;
        state.closed_at = None;
        self.total.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn close_conn(&self, ip: &str, now: Instant) {
        let mut ips = self.ips();
        if let Some(state) = ips.get_mut(ip) {
            state.conns = state.conns.saturating_sub(1);
            if state.conns == 0 {
                state.closed_at = Some(now);
            }
        }
        let _ = self
            .total
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)));
    }

    /// Counts `bytes` delivered because of a frame of a connection of `ip` against the bucket
    /// of the address and then the server-wide one. The `limit` kind when one is exceeded; an
    /// exceeded server-wide bucket also makes [`Self::server_full`] true for a while.
    pub fn charge_out(&self, ip: &str, now: Instant, bytes: u64) -> Option<&'static str> {
        let l = &self.limits;
        {
            let mut ips = self.ips();
            let state = ips.entry(ip.to_string()).or_default();
            let bucket = state.out.get_or_insert_with(|| Bucket::full(l.out_ip_capacity, now));
            if !bucket.take(now, bytes, l.out_ip_capacity, l.out_ip_refill) {
                return Some("out_ip");
            }
        }
        let mut server = self.server_out.lock().unwrap_or_else(PoisonError::into_inner);
        if server.bucket.take(now, bytes, l.out_server_capacity, l.out_server_refill) {
            None
        } else {
            server.full_until = Some(now + l.server_full_after);
            Some("out_server")
        }
    }

    /// True while `create` is answered with `server_full` after a server-wide overrun.
    pub fn server_full(&self, now: Instant) -> bool {
        let server = self.server_out.lock().unwrap_or_else(PoisonError::into_inner);
        server.full_until.is_some_and(|until| now < until)
    }

    /// Counts a room creation; false when over the limit.
    pub fn allow_create(&self, ip: &str, now: Instant) -> bool {
        let l = &self.limits;
        self.ips().entry(ip.to_string()).or_default().creates.hit(now, l.creates_window, l.creates)
    }

    /// Joins are refused while this is true.
    pub fn join_banned(&self, ip: &str, now: Instant) -> bool {
        self.ips().get(ip).and_then(|state| state.join_ban_until).is_some_and(|until| now < until)
    }

    /// Counts a join of a room that does not exist. Returns true when the limit was exceeded
    /// (the caller closes the connection); joins are then refused for `bad_join_ban`.
    pub fn bad_join(&self, ip: &str, now: Instant) -> bool {
        let l = &self.limits;
        let mut ips = self.ips();
        let state = ips.entry(ip.to_string()).or_default();
        let within = state.bad_joins.hit(now, l.bad_joins_window, l.bad_joins);
        if !within {
            state.join_ban_until = Some(now + l.bad_join_ban);
        }
        !within
    }

    /// True when `ip` has used up its reports of this window.
    pub fn reports_full(&self, ip: &str, now: Instant) -> bool {
        let l = &self.limits;
        self.ips().get(ip).is_some_and(|s| s.reports.full(now, l.reports_window, l.reports))
    }

    /// Counts a saved report.
    pub fn report_saved(&self, ip: &str, now: Instant) {
        let l = &self.limits;
        self.ips().entry(ip.to_string()).or_default().reports.hit(now, l.reports_window, u32::MAX);
    }

    pub fn admin_banned(&self, ip: &str, now: Instant) -> bool {
        self.ips().get(ip).and_then(|state| state.admin_ban_until).is_some_and(|until| now < until)
    }

    /// Counts a failed admin authentication; starts the ban when the limit is reached.
    pub fn admin_failed(&self, ip: &str, now: Instant) {
        let l = &self.limits;
        let mut ips = self.ips();
        let state = ips.entry(ip.to_string()).or_default();
        state.admin_fails.hit(now, l.admin_window, l.admin_fails);
        if state.admin_fails.count >= l.admin_fails {
            state.admin_ban_until = Some(now + l.admin_ban);
        }
    }

    /// Drops the counters of addresses that have nothing left to remember.
    pub fn gc(&self, now: Instant) {
        let l = &self.limits;
        self.ips().retain(|_, s| {
            s.conns > 0
                || !s.new_conns.expired(now, l.new_conns_window)
                || !s.creates.expired(now, l.creates_window)
                || !s.bad_joins.expired(now, l.bad_joins_window)
                || !s.reports.expired(now, l.reports_window)
                || !s.admin_fails.expired(now, l.admin_window)
                || s.join_ban_until.is_some_and(|t| now < t)
                || s.admin_ban_until.is_some_and(|t| now < t)
                || s.closed_at.is_some_and(|t| now.saturating_duration_since(t) < l.out_ip_forget)
        });
    }
}

/// What one connection has used: frames in the current window and its delivered-bytes bucket.
pub struct ConnBudget {
    start: Instant,
    frames: u32,
    out: Bucket,
}

impl ConnBudget {
    pub fn new(now: Instant, limits: &Limits) -> Self {
        Self { start: now, frames: 0, out: Bucket::full(limits.out_conn_capacity, now) }
    }

    /// Counts one received frame; false when the count of the window is exceeded.
    pub fn take_frame(&mut self, now: Instant, limits: &Limits) -> bool {
        if now.saturating_duration_since(self.start) >= limits.frames_window {
            self.start = now;
            self.frames = 0;
        }
        self.frames = self.frames.saturating_add(1);
        self.frames <= limits.frames
    }

    /// Takes `bytes` delivered because of a frame of this connection; false when the bucket of
    /// the connection holds less.
    pub fn take_out(&mut self, now: Instant, bytes: u64, limits: &Limits) -> bool {
        self.out.take(now, bytes, limits.out_conn_capacity, limits.out_conn_refill)
    }
}
