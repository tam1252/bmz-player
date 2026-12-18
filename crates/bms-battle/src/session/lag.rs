//! The delay of the opponent's judgements (docs/battle.md 21.4): how far the own play's chart time
//! is ahead of the chart time of a judgement at the moment the judgement arrives.

use serde::Serialize;
use std::time::{Duration, Instant};

/// Samples kept for the median; later ones still update the maximum.
const MAX_SAMPLES: usize = 20_000;

/// Median and maximum of the delay of one opponent's judgements, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UiJudgeLag {
    pub median: i64,
    pub max: i64,
}

/// Delays measured in one round for one opponent.
#[derive(Debug, Default, Clone)]
pub(super) struct JudgeLag {
    samples: Vec<i32>,
    max: Option<i64>,
}

impl JudgeLag {
    /// Own chart time (µs) "now", moved on from the latest own `tick` by the time that has passed
    /// since the tool received it. `offset_us` is the own `time_offset_us` of a mixed-engine room
    /// (0 otherwise).
    pub(super) fn own_time_us(tick_us: i64, tick_at: Instant, now: Instant, offset_us: i64) -> i64 {
        let passed = now.saturating_duration_since(tick_at);
        tick_us - offset_us + duration_us(passed)
    }

    /// Notes the delay of a judgement at chart time `event_us` (the peer's offset already taken
    /// away) against the own time `own_us`.
    pub(super) fn record(&mut self, own_us: i64, event_us: i64) {
        let ms = (own_us - event_us).div_euclid(1000);
        self.max = Some(self.max.map_or(ms, |max| max.max(ms)));
        if self.samples.len() < MAX_SAMPLES {
            self.samples.push(i32::try_from(ms).unwrap_or(if ms < 0 {
                i32::MIN
            } else {
                i32::MAX
            }));
        }
    }

    pub(super) fn ui(&self) -> Option<UiJudgeLag> {
        let max = self.max?;
        let mut sorted = self.samples.clone();
        let mid = sorted.len() / 2;
        let (_, median, _) = sorted.select_nth_unstable(mid);
        Some(UiJudgeLag { median: i64::from(*median), max })
    }
}

fn duration_us(d: Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}

/// The slowest of several opponents: the one with the largest median.
pub(super) fn slowest(lags: impl Iterator<Item = Option<UiJudgeLag>>) -> Option<UiJudgeLag> {
    lags.flatten().max_by_key(|lag| (lag.median, lag.max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_max_of_the_recorded_delays() {
        let mut lag = JudgeLag::default();
        assert_eq!(lag.ui(), None);
        for ms in [10, 90, 30, 500, 50] {
            lag.record(1_000_000 + ms * 1000, 1_000_000);
        }
        assert_eq!(lag.ui(), Some(UiJudgeLag { median: 50, max: 500 }));
    }

    #[test]
    fn the_own_time_advances_with_the_time_since_the_tick() {
        let at = Instant::now();
        let now = at + Duration::from_millis(40);
        assert_eq!(JudgeLag::own_time_us(2_000_000, at, now, 0), 2_040_000);
        assert_eq!(JudgeLag::own_time_us(2_000_000, at, now, 500_000), 1_540_000);
    }

    #[test]
    fn the_slowest_has_the_largest_median() {
        let a = Some(UiJudgeLag { median: 40, max: 900 });
        let b = Some(UiJudgeLag { median: 80, max: 100 });
        assert_eq!(slowest([a, None, b].into_iter()), b);
        assert_eq!(slowest([None, None].into_iter()), None);
    }
}
