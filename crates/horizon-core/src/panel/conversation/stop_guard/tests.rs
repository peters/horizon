//! Tests of the Stop guard, split by behavior.

mod classification;
mod decision;
mod later_turn;
mod property;
mod recorded_bursts;

use std::time::{Duration, Instant};

/// Time `micros` microseconds after `t0`.
fn at_micros(t0: Instant, micros: u64) -> Instant {
    t0 + Duration::from_micros(micros)
}

/// Time `millis` milliseconds after `t0`.
fn at_millis(t0: Instant, millis: u64) -> Instant {
    t0 + Duration::from_millis(millis)
}
