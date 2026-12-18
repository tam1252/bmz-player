//! Timer resolution while the tool runs (docs/battle.md 21.2).
//!
//! The core loop wakes at the decided time of a release, and `tokio` sleeps no more precisely
//! than the system timer. On Windows that is 15.6 ms unless a program asks for more, which would
//! put a 30 ms wait at 45 ms. The core loop asks for 1 ms while it runs. Other platforms need
//! nothing.

#![allow(unsafe_code)]

/// Holds a request for a 1 ms system timer (Windows); the request is taken back on drop.
pub struct FineTimer {
    active: bool,
}

impl FineTimer {
    pub fn request() -> Self {
        Self { active: begin() }
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        if self.active {
            end();
        }
    }
}

#[cfg(windows)]
fn begin() -> bool {
    // SAFETY: `timeBeginPeriod` takes a plain number and is balanced by `timeEndPeriod` with
    // the same number when the `FineTimer` is dropped.
    let result = unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
    // TIMERR_NOERROR is 0.
    result == 0
}

#[cfg(windows)]
fn end() {
    // SAFETY: balances the `timeBeginPeriod(1)` of `begin`.
    unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
}

#[cfg(not(windows))]
fn begin() -> bool {
    false
}

#[cfg(not(windows))]
fn end() {}
