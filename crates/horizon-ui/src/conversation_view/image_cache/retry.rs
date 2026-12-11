//! The retry rule of a picture that did not load.
//!
//! [`retry_decision`] is the one place that decides whether a visible entry in a failure phase
//! sends its request again on a frame. The rule has four parts:
//!
//! 1. **A new document revision retries each failure that can end.** `RetryWait`, `Missing` and
//!    `SubmitRefused` send again when the document revision is not the revision of the failure.
//!    No counter stops this retry. For `Missing` it starts the sequence of re-probes again.
//! 2. **A counter limits only the retries that the cache starts itself.** After a wait, `Missing`
//!    sends at most [`MAX_MISSING_REPROBES`] re-probes in sequence and does not ask for a
//!    repaint. `RetryWait` asks for its own repaint only a bounded number of times, see
//!    [`MAX_SELF_SCHEDULED_TRANSIENT_RETRIES`](super::entry::MAX_SELF_SCHEDULED_TRANSIENT_RETRIES).
//!    Thus a document that does not change comes to rest: no repaint and no request.
//! 3. **Each request obeys the request limits.** The per-picture rate, the per-frame limit and
//!    the in-flight limit apply to each retry. A retry that a limit refuses changes nothing, so
//!    it stays due. When the per-picture rate refuses the retry of a new document revision, or
//!    the first decode of a picture, the cache asks for one repaint at the time when the rate
//!    permits the request. Thus the last revision is always probed and its picture is decoded.
//! 4. **A final failure does not retry.** `Failed(f)` stays until the picture content changes
//!    (`Refetch`) or the cache is made again, for example when the asset roots change.
//!
//! The other retry events do not come through this function. A wake
//! ([`super::ConversationImageCache::wake_transient_retries`]) makes `RetryWait`,
//! `SubmitRefused` and `WaitingForCapacity` idle and starts the `Missing` sequence again.
//! A freed worker slot repaints the panel, and a visible `WaitingForCapacity` entry sends again
//! on that frame.

use std::time::Instant;

use super::entry::{EntryJobState, MAX_MISSING_REPROBES};

/// The event that makes a retry due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RetryCause {
    /// The document revision is not the revision of the failure.
    NewRevision,
    /// The wait of the failure ended and the document revision is the same.
    WaitEnded,
}

/// What a visible entry does on one frame, before the request limits apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RetryDecision {
    /// No retry event applies. The entry sends nothing and asks for no repaint.
    Rest,
    /// The wait of a transient failure has not ended.
    TransientWait { until: Instant },
    /// A refused request can be sent again: the entry becomes idle.
    Resubmit,
    /// Send the request of a transient failure again.
    ResendTransient { cause: RetryCause },
    /// Re-probe a missing picture. `sequence` is the position of this
    /// re-probe in its sequence, from `1` to [`MAX_MISSING_REPROBES`].
    ReprobeMissing { cause: RetryCause, sequence: u8 },
}

/// Decide the retry of one visible entry from its phase, the document revision and the time.
pub(super) fn retry_decision(job: &EntryJobState, doc_revision: u64, now: Instant) -> RetryDecision {
    match *job {
        EntryJobState::RetryWait {
            retry_at,
            failed_at_revision,
        } => {
            if doc_revision != failed_at_revision {
                RetryDecision::ResendTransient {
                    cause: RetryCause::NewRevision,
                }
            } else if now < retry_at {
                RetryDecision::TransientWait { until: retry_at }
            } else {
                RetryDecision::ResendTransient {
                    cause: RetryCause::WaitEnded,
                }
            }
        }
        EntryJobState::Missing {
            retry_at,
            failed_at_revision,
            missing_retries,
        } => {
            if doc_revision != failed_at_revision {
                RetryDecision::ReprobeMissing {
                    cause: RetryCause::NewRevision,
                    sequence: 1,
                }
            } else if missing_retries >= MAX_MISSING_REPROBES || now < retry_at {
                RetryDecision::Rest
            } else {
                RetryDecision::ReprobeMissing {
                    cause: RetryCause::WaitEnded,
                    sequence: missing_retries.saturating_add(1),
                }
            }
        }
        EntryJobState::SubmitRefused { failed_at_revision, .. } => {
            if doc_revision == failed_at_revision {
                RetryDecision::Rest
            } else {
                RetryDecision::Resubmit
            }
        }
        EntryJobState::Idle
        | EntryJobState::Probing { .. }
        | EntryJobState::ReprobingMissing { .. }
        | EntryJobState::Decoding { .. }
        | EntryJobState::ReadyToUpload { .. }
        | EntryJobState::WaitingForBudget
        | EntryJobState::WaitingForCapacity
        | EntryJobState::Failed(_) => RetryDecision::Rest,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use horizon_core::conversation_assets::ImageLoadFailure;

    use super::super::entry::FinalFailure;
    use super::*;

    const REVISION: u64 = 7;

    fn missing(now: Instant, wait: Duration, missing_retries: u8) -> EntryJobState {
        EntryJobState::Missing {
            retry_at: now + wait,
            failed_at_revision: REVISION,
            missing_retries,
        }
    }

    #[test]
    fn missing_reprobes_on_a_new_revision_at_every_count() {
        let now = Instant::now();
        for missing_retries in 0..=MAX_MISSING_REPROBES.saturating_add(3) {
            let job = missing(now, Duration::from_secs(30), missing_retries);
            assert_eq!(
                retry_decision(&job, REVISION + 1, now),
                RetryDecision::ReprobeMissing {
                    cause: RetryCause::NewRevision,
                    sequence: 1,
                },
                "a new revision starts the sequence again at count {missing_retries}"
            );
        }
    }

    #[test]
    fn missing_wait_reprobes_stop_at_the_limit() {
        let now = Instant::now();
        for missing_retries in 0..MAX_MISSING_REPROBES {
            let waiting = missing(now, Duration::from_millis(1), missing_retries);
            assert_eq!(retry_decision(&waiting, REVISION, now), RetryDecision::Rest);
            let due = missing(now, Duration::ZERO, missing_retries);
            assert_eq!(
                retry_decision(&due, REVISION, now),
                RetryDecision::ReprobeMissing {
                    cause: RetryCause::WaitEnded,
                    sequence: missing_retries + 1,
                }
            );
        }
        let spent = missing(now, Duration::ZERO, MAX_MISSING_REPROBES);
        assert_eq!(retry_decision(&spent, REVISION, now), RetryDecision::Rest);
    }

    #[test]
    fn transient_wait_ends_on_time_or_on_a_new_revision() {
        let now = Instant::now();
        let until = now + Duration::from_secs(2);
        let job = EntryJobState::RetryWait {
            retry_at: until,
            failed_at_revision: REVISION,
        };
        assert_eq!(
            retry_decision(&job, REVISION, now),
            RetryDecision::TransientWait { until }
        );
        assert_eq!(
            retry_decision(&job, REVISION, until),
            RetryDecision::ResendTransient {
                cause: RetryCause::WaitEnded,
            }
        );
        assert_eq!(
            retry_decision(&job, REVISION + 1, now),
            RetryDecision::ResendTransient {
                cause: RetryCause::NewRevision,
            }
        );
    }

    #[test]
    fn refused_request_resubmits_only_on_a_new_revision() {
        let now = Instant::now();
        let job = EntryJobState::SubmitRefused {
            failure: ImageLoadFailure::RequestRefused,
            failed_at_revision: REVISION,
        };
        assert_eq!(retry_decision(&job, REVISION, now), RetryDecision::Rest);
        assert_eq!(retry_decision(&job, REVISION + 1, now), RetryDecision::Resubmit);
    }

    #[test]
    fn final_failure_and_phases_without_a_failure_rest() {
        let now = Instant::now();
        for job in [
            EntryJobState::Failed(FinalFailure::DecodeError),
            EntryJobState::Failed(FinalFailure::TooLarge),
            EntryJobState::Failed(FinalFailure::Refused),
            EntryJobState::Idle,
            EntryJobState::WaitingForBudget,
            EntryJobState::WaitingForCapacity,
        ] {
            assert_eq!(retry_decision(&job, REVISION + 1, now), RetryDecision::Rest);
        }
    }
}
