//! Shared helpers for `horizon-conversation` integration tests.

use std::time::{Duration, Instant};

/// Number of samples taken for each wall-clock timing assertion.
pub const TIMING_SAMPLES: usize = 5;

/// Runs `f` `samples` times and returns the shortest measured duration with
/// the last result.
pub fn best_of<T>(samples: usize, mut f: impl FnMut() -> T) -> (Duration, T) {
    assert!(samples > 0, "best_of requires at least one sample");
    let start = Instant::now();
    let mut last = f();
    let mut best = start.elapsed();
    for _ in 1..samples {
        let start = Instant::now();
        last = f();
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
    }
    (best, last)
}
