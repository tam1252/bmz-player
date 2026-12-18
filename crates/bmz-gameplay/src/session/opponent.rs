use super::*;
use bmz_core::clear::{ClearType, GaugeType};

/// Battle presentation can retain display-only state alongside an independent
/// opponent. Independent judging remains the authority for opponent display.
#[derive(Default)]
pub struct OpponentRuntime {
    pub score: Option<ScoreState>,
    pub gauge: Option<GaugeState>,
    pub independent: Option<BattleOpponentSession>,
    pub gauge_increase_started_at: Option<TimeUs>,
    pub gauge_max_started_at: Option<TimeUs>,
    pub full_combo_started_at: Option<TimeUs>,
    /// `Some` when `independent` is driven by judgements received over Battle Link
    /// instead of replay/autoplay. See docs/battle.md section 11.
    pub remote: Option<RemoteOpponentQueue>,
}

/// One judgement of a remote opponent, as received. Raw wire codes are kept so that
/// malformed values can be ignored at apply time (`judge`: 0 PGREAT..4 POOR(miss),
/// 5 empty POOR; `side`: 0 exact / 1 FAST / 2 SLOW; `lane` is `Lane::index()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteOpponentEvent {
    pub time_us: i64,
    pub lane: u8,
    pub judge: u8,
    pub side: u8,
    pub delta_us: i64,
    pub advances: bool,
    pub note_id: Option<u32>,
}

/// One gauge sample of a remote opponent (docs/battle.md section 13.1). `gauge_type` is
/// `None` when the wire value was not a known gauge type; such a sample, and one whose
/// value is not finite, negative or above the gauge's maximum, is ignored when applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemoteGaugeSample {
    pub time_us: i64,
    pub gauge: f32,
    pub gauge_type: Option<GaugeType>,
}

/// Timing histogram of the remote opponent's judged notes, built exactly like the player's
/// Result values (`ResultTimingDistribution`, range 150 ms): the point of a note is `-delta`
/// truncated to whole milliseconds, and only points within +-150 ms count. O(1) per event.
#[derive(Debug, Clone)]
struct TimingSums {
    counts: [u32; Self::BINS],
}

impl Default for TimingSums {
    fn default() -> Self {
        Self { counts: [0; Self::BINS] }
    }
}

/// The opponent's timing statistics (docs/battle.md 13.5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpponentTimingStats {
    pub average_ms: f32,
    pub stddev_ms: f32,
}

impl TimingSums {
    /// Mirrors `ResultTimingDistribution::default()`.
    const RANGE_MS: i32 = 150;
    const BINS: usize = (Self::RANGE_MS * 2 + 1) as usize;

    fn add(&mut self, delta: TimeUs) {
        // `clamp_us_to_ms(-delta)` of the player's collector: truncation toward zero.
        let timing_ms = (-delta.0 / 1_000).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        if (-Self::RANGE_MS..=Self::RANGE_MS).contains(&timing_ms) {
            let count = &mut self.counts[(timing_ms + Self::RANGE_MS) as usize];
            *count = count.saturating_add(1);
        }
    }

    /// Same formula and f32 operation order as `ResultTimingDistribution::stats`.
    fn stats(&self) -> Option<OpponentTimingStats> {
        let count: u32 = self.counts.iter().copied().sum();
        if count == 0 {
            return None;
        }
        let count_f = count as f32;
        let average_ms = self
            .counts
            .iter()
            .enumerate()
            .map(|(index, count)| (index as i32 - Self::RANGE_MS) as f32 * *count as f32)
            .sum::<f32>()
            / count_f;
        let variance = self
            .counts
            .iter()
            .enumerate()
            .map(|(index, count)| {
                let diff = (index as i32 - Self::RANGE_MS) as f32 - average_ms;
                diff * diff * *count as f32
            })
            .sum::<f32>()
            / count_f;
        Some(OpponentTimingStats { average_ms, stddev_ms: variance.sqrt() })
    }
}

/// The opponent's clear lamp from local values (docs/battle.md 13.5): not all notes processed
/// is NoPlay; otherwise the player's own rule (`compute_clear_type`) on the opponent's gauge.
pub fn derived_opponent_clear(
    score: &ScoreState,
    gauge: &GaugeState,
    total_notes: u32,
) -> ClearType {
    if score.past_notes < total_notes {
        ClearType::NoPlay
    } else {
        crate::score::compute_clear_type(false, score, gauge)
    }
}

/// Time-ordered events of a remote opponent. `incoming` only receives whole batches
/// (O(1) on the command path); the frame update merges them into `queue`.
/// Gauge samples follow the same path and are time-gated the same way.
#[derive(Debug, Default)]
pub struct RemoteOpponentQueue {
    incoming: Vec<Vec<RemoteOpponentEvent>>,
    queue: std::collections::VecDeque<RemoteOpponentEvent>,
    gauge_incoming: Vec<Vec<RemoteGaugeSample>>,
    gauge_queue: std::collections::VecDeque<RemoteGaugeSample>,
    /// The displayed gauge once a valid sample has been adopted. It replaces the locally
    /// computed `GaugeState` in `OpponentRuntime::display_state`.
    display_gauge: Option<GaugeState>,
    gauge_increase_started_at: Option<TimeUs>,
    gauge_max_started_at: Option<TimeUs>,
    timing: TimingSums,
    /// The clear lamp the opponent sent (`opponent_result`).
    received_clear: Option<u8>,
    /// Everything pending was applied at the end of the player's own play (section 13.2).
    pub(super) end_flushed: bool,
}

impl RemoteOpponentQueue {
    pub fn push_batch(&mut self, events: Vec<RemoteOpponentEvent>) {
        if !events.is_empty() {
            self.incoming.push(events);
        }
    }

    pub fn push_gauge_batch(&mut self, samples: Vec<RemoteGaugeSample>) {
        if !samples.is_empty() {
            self.gauge_incoming.push(samples);
        }
    }

    pub fn clear(&mut self) {
        self.incoming.clear();
        self.queue.clear();
        self.gauge_incoming.clear();
        self.gauge_queue.clear();
        self.received_clear = None;
    }

    pub fn set_received_clear(&mut self, clear: Option<u8>) {
        self.received_clear = clear.map(|clear| clear.min(10));
    }

    pub fn received_clear(&self) -> Option<u8> {
        self.received_clear
    }

    pub(super) fn record_timing(&mut self, delta: TimeUs) {
        self.timing.add(delta);
    }

    pub fn timing_stats(&self) -> Option<OpponentTimingStats> {
        self.timing.stats()
    }

    /// Gauge samples not applied yet (including batches not merged yet).
    pub fn pending_gauge_len(&self) -> usize {
        self.gauge_queue.len() + self.gauge_incoming.iter().map(Vec::len).sum::<usize>()
    }

    /// The adopted remote gauge, if any sample was accepted.
    pub fn display_gauge(&self) -> Option<&GaugeState> {
        self.display_gauge.as_ref()
    }

    /// Removes and returns, oldest first, every sample with `time_us <= limit`.
    pub(super) fn take_due_gauge_samples(&mut self, limit: i64) -> Vec<RemoteGaugeSample> {
        if !self.gauge_incoming.is_empty() {
            for batch in std::mem::take(&mut self.gauge_incoming) {
                self.gauge_queue.extend(batch);
            }
            // Stable: equal times keep arrival order (already-sorted input is O(n)).
            self.gauge_queue.make_contiguous().sort_by_key(|sample| sample.time_us);
        }
        let due = self.gauge_queue.partition_point(|sample| sample.time_us <= limit);
        self.gauge_queue.drain(..due).collect()
    }

    /// Adopts the newest valid sample of `samples` (oldest first) into the displayed gauge,
    /// built from `local` (same gauge definitions as the opponent's local gauge).
    pub(super) fn adopt_gauge_samples(
        &mut self,
        local: &GaugeState,
        samples: &[RemoteGaugeSample],
        now: TimeUs,
    ) {
        let Some(sample) = samples.iter().rev().find(|sample| sample.is_valid_for(local)) else {
            return;
        };
        let Some(gauge_type) = sample.gauge_type else { return };
        let display = self.display_gauge.get_or_insert_with(|| local.clone());
        // Display-only: never shifts by itself, so the lamp reads the sent gauge directly.
        display.auto_shift = false;
        display.auto_shift_mode = crate::gauge::GaugeAutoShiftMode::Off;
        let previous = display.current().value;
        display.selected = gauge_type;
        if let Some(single) =
            display.gauges.iter_mut().find(|gauge| gauge.definition.gauge_type == gauge_type)
        {
            single.value = sample.gauge;
        }
        let current = display.current();
        super::judgement::update_gauge_increase_timer_state(
            &mut self.gauge_increase_started_at,
            previous,
            current.value,
            current.definition.max,
            now,
        );
        super::judgement::update_gauge_max_timer_state(
            &mut self.gauge_increase_started_at,
            &mut self.gauge_max_started_at,
            current.value,
            current.definition.max,
            now,
        );
    }

    /// Events not applied yet (including batches not merged yet).
    pub fn pending_len(&self) -> usize {
        self.queue.len() + self.incoming.iter().map(Vec::len).sum::<usize>()
    }

    fn merge_incoming(&mut self) {
        if self.incoming.is_empty() {
            return;
        }
        // All pending batches are handled at once, in arrival order, so the cost is
        // O(n log n + m) however many batches there are or how they are ordered.
        let mut batches = std::mem::take(&mut self.incoming).into_iter();
        let mut events = batches.next().unwrap_or_default();
        for batch in batches {
            events.extend(batch);
        }
        // Stable sort keeps arrival order for equal times (already-sorted input is O(n)).
        if !events.is_sorted_by_key(|event| event.time_us) {
            events.sort_by_key(|event| event.time_us);
        }
        let first = events[0].time_us;
        if self.queue.back().is_none_or(|last| last.time_us <= first) {
            // Usual in-order arrival: plain append.
            self.queue.extend(events);
            return;
        }
        // Single linear merge; on ties already-queued events come first (arrived earlier).
        let mut merged = std::collections::VecDeque::with_capacity(self.queue.len() + events.len());
        let mut incoming = events.into_iter().peekable();
        for queued in std::mem::take(&mut self.queue) {
            while let Some(event) = incoming.next_if(|event| event.time_us < queued.time_us) {
                merged.push_back(event);
            }
            merged.push_back(queued);
        }
        merged.extend(incoming);
        self.queue = merged;
    }

    /// Pops the next event whose `time_us` is at or before `now`.
    pub(super) fn pop_due(&mut self, now: TimeUs) -> Option<RemoteOpponentEvent> {
        self.merge_incoming();
        if self.queue.front().is_some_and(|event| event.time_us <= now.0) {
            self.queue.pop_front()
        } else {
            None
        }
    }
}

impl RemoteGaugeSample {
    fn is_valid_for(&self, local: &GaugeState) -> bool {
        let Some(gauge_type) = self.gauge_type else { return false };
        local.gauges.iter().find(|gauge| gauge.definition.gauge_type == gauge_type).is_some_and(
            |gauge| {
                self.gauge.is_finite() && self.gauge >= 0.0 && self.gauge <= gauge.definition.max
            },
        )
    }
}

impl GameSession {
    /// Appends a batch of the remote opponent's judgements. Only moves the vector;
    /// ignored unless the session has a remote opponent.
    pub fn push_remote_opponent_events(&mut self, events: Vec<RemoteOpponentEvent>) {
        if let Some(remote) = &mut self.opponent.remote {
            remote.push_batch(events);
        }
    }

    /// Drops every event not yet applied (`opponent_end`, disconnect). Already applied
    /// judgements stay in the opponent's score.
    pub fn clear_remote_opponent_events(&mut self) {
        if let Some(remote) = &mut self.opponent.remote {
            remote.clear();
        }
    }

    /// Appends a batch of the remote opponent's gauge samples. Only moves the vector.
    pub fn push_remote_opponent_gauges(&mut self, samples: Vec<RemoteGaugeSample>) {
        if let Some(remote) = &mut self.opponent.remote {
            remote.push_gauge_batch(samples);
        }
    }

    /// Applies every pending remote judgement and gauge sample regardless of its time
    /// (section 13.2). Called when the player's own play ends, so the opponent's values
    /// captured for the Result do not depend on what happened to be time-due.
    pub fn flush_remote_opponent(&mut self) {
        let now = self.audio_clock.now();
        super::frame::apply_remote_opponent(self, TimeUs(i64::MAX), now);
        if let Some(remote) = &mut self.opponent.remote {
            remote.end_flushed = true;
        }
    }

    /// Stores the clear lamp the remote opponent sent (`opponent_result`); `None` forgets it.
    pub fn set_remote_opponent_clear(&mut self, clear: Option<u8>) {
        if let Some(remote) = &mut self.opponent.remote {
            remote.set_received_clear(clear);
        }
    }

    pub fn has_remote_opponent(&self) -> bool {
        self.opponent.remote.is_some() && self.opponent.independent.is_some()
    }
}

pub struct OpponentDisplayState<'a> {
    pub score: &'a ScoreState,
    pub gauge: &'a GaugeState,
    pub total_notes: u32,
    pub gauge_increase_started_at: Option<TimeUs>,
    pub gauge_max_started_at: Option<TimeUs>,
    full_combo_started_at: Option<TimeUs>,
    independent: bool,
    /// Timing statistics of a remote opponent's judged notes (`None` for replay opponents).
    pub timing: Option<OpponentTimingStats>,
    received_clear: Option<u8>,
}

impl OpponentRuntime {
    pub fn display_state(&self, primary_total_notes: u32) -> Option<OpponentDisplayState<'_>> {
        if let Some(opponent) = &self.independent {
            // A gauge sample sent by the remote opponent replaces the locally computed one.
            let remote = self.remote.as_ref().filter(|remote| remote.display_gauge.is_some());
            return Some(OpponentDisplayState {
                score: &opponent.score,
                gauge: remote
                    .and_then(|remote| remote.display_gauge.as_ref())
                    .unwrap_or(&opponent.gauge),
                total_notes: opponent.scored_total_notes,
                gauge_increase_started_at: remote
                    .map_or(opponent.gauge_increase_started_at, |remote| {
                        remote.gauge_increase_started_at
                    }),
                gauge_max_started_at: remote
                    .map_or(opponent.gauge_max_started_at, |remote| remote.gauge_max_started_at),
                full_combo_started_at: opponent.full_combo_started_at,
                independent: true,
                timing: self.remote.as_ref().and_then(RemoteOpponentQueue::timing_stats),
                received_clear: self.remote.as_ref().and_then(RemoteOpponentQueue::received_clear),
            });
        }
        Some(OpponentDisplayState {
            score: self.score.as_ref()?,
            gauge: self.gauge.as_ref()?,
            total_notes: primary_total_notes,
            gauge_increase_started_at: self.gauge_increase_started_at,
            gauge_max_started_at: self.gauge_max_started_at,
            full_combo_started_at: self.full_combo_started_at,
            independent: false,
            timing: None,
            received_clear: None,
        })
    }
}

impl OpponentDisplayState<'_> {
    /// Every note was processed.
    pub fn all_notes_processed(&self) -> bool {
        self.score.past_notes >= self.total_notes
    }

    /// The clear lamp 0..=10 (`ClearType` order): what the opponent sent, else derived from
    /// the local values.
    pub fn clear_lamp(&self) -> u8 {
        self.received_clear.map_or_else(
            || derived_opponent_clear(self.score, self.gauge, self.total_notes) as u8,
            |clear| clear.min(10),
        )
    }

    pub fn full_combo_elapsed_ms(&self, now: TimeUs) -> Option<i32> {
        let started_at = self.full_combo_started_at?;
        let elapsed = now.0 - started_at.0;
        // Preserve the display-only future-timer gate and independent timer clamp.
        (self.independent || elapsed >= 0)
            .then_some((elapsed / 1_000).clamp(0, i32::MAX as i64) as i32)
    }
}
