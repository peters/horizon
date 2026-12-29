//! Watched pull requests that emit an away-device push alert when ready to try.

use std::borrow::Cow;
use std::sync::mpsc::TryRecvError;

use horizon_sync_protocol::{
    MAX_WATCHED_PULL_REQUESTS, PullRequestReach, PullRequestState, PushAlertPullRequest, validate_repo_name_with_owner,
};
use serde::{Deserialize, Serialize};

use super::{OutboundPush, PushAlertScheduler, PushSubject, clean_label, hash16};
use crate::repo_clone::{GhCall, GhError, spawn_gh_call};
use crate::sync::pull_requests_node::{PullRequestList, fetch_list};

pub const WATCH_FAST_INTERVAL_SECS: u64 = 2 * 60;
pub const WATCH_YOUNG_AGE_SECS: u64 = 3 * 3600;
pub const WATCH_SLOW_INTERVAL_SECS: u64 = 15 * 60;
pub const WATCH_MAX_AGE_SECS: u64 = 14 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadyKind {
    TestBuild,
    Home,
}

impl ReadyKind {
    #[must_use]
    pub const fn prompt_label(self) -> &'static str {
        match self {
            Self::TestBuild => "Ready to try in a test build",
            Self::Home => "Ready to try on this home",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyInfo {
    pub title: String,
    pub kind: ReadyKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedPullRequest {
    pub repository: String,
    pub number: u64,
    pub asked_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ReadyInfo>,
}

impl WatchedPullRequest {
    #[must_use]
    pub fn matches(&self, repository: &str, number: u64) -> bool {
        self.number == number && self.repository.eq_ignore_ascii_case(repository)
    }
}

pub fn watch_pull_request(entries: &mut Vec<WatchedPullRequest>, repository: &str, number: u64, now: u64) -> bool {
    if entries.iter().any(|entry| entry.matches(repository, number)) {
        return false;
    }
    while entries.len() >= MAX_WATCHED_PULL_REQUESTS {
        let oldest = entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.asked_at)
            .map_or(0, |(idx, _)| idx);
        entries.remove(oldest);
    }
    entries.push(WatchedPullRequest {
        repository: repository.to_owned(),
        number,
        asked_at: now,
        ready: None,
    });
    true
}

pub fn unwatch_pull_request(entries: &mut Vec<WatchedPullRequest>, repository: &str, number: u64) -> bool {
    let before = entries.len();
    entries.retain(|entry| !entry.matches(repository, number));
    entries.len() < before
}

pub fn prune_expired(entries: &mut Vec<WatchedPullRequest>, now: u64) -> bool {
    let before = entries.len();
    entries.retain(|entry| entry.ready.is_some() || now.saturating_sub(entry.asked_at) <= WATCH_MAX_AGE_SECS);
    entries.len() < before
}

#[must_use]
pub fn has_pending(entries: &[WatchedPullRequest]) -> bool {
    entries.iter().any(|entry| entry.ready.is_none())
}

#[must_use]
pub fn wire_watched(entries: &[WatchedPullRequest]) -> Vec<PushAlertPullRequest> {
    entries
        .iter()
        .filter(|entry| {
            entry.number > 0 && validate_repo_name_with_owner(&entry.repository, "watched_pull_requests").is_ok()
        })
        .take(MAX_WATCHED_PULL_REQUESTS)
        .map(|entry| PushAlertPullRequest {
            repository: entry.repository.clone(),
            number: entry.number,
        })
        .collect()
}

pub fn take_ready(entries: &mut Vec<WatchedPullRequest>) -> Vec<(WatchedPullRequest, ReadyInfo)> {
    let mut ready = Vec::new();
    entries.retain_mut(|entry| {
        if let Some(info) = entry.ready.take() {
            ready.push((entry.clone(), info));
            false
        } else {
            true
        }
    });
    ready
}

pub(crate) fn apply_check_result(entries: &mut Vec<WatchedPullRequest>, list: &PullRequestList, now: u64) -> bool {
    let mut changed = prune_expired(entries, now);
    entries.retain_mut(|entry| {
        if entry.ready.is_some() {
            return true;
        }
        let Some(row) = list.rows.iter().find(|r| entry.matches(&r.repository, r.number)) else {
            return true;
        };
        match PullRequestState::try_from(row.state) {
            Ok(PullRequestState::Closed) => {
                changed = true;
                false
            }
            Ok(PullRequestState::Merged) => {
                let kind = match PullRequestReach::try_from(row.reach) {
                    Ok(PullRequestReach::InTestBuild) => Some(ReadyKind::TestBuild),
                    Ok(PullRequestReach::OnHome) => Some(ReadyKind::Home),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let cleaned = clean_label(&row.title);
                    let title = if cleaned.is_empty() {
                        clean_label(&format!("{}#{}", entry.repository, entry.number))
                    } else {
                        cleaned
                    };
                    entry.ready = Some(ReadyInfo { title, kind });
                    changed = true;
                }
                true
            }
            _ => true,
        }
    });
    changed
}

impl PushAlertScheduler {
    /// Emits a push alert for a ready watched pull request using the current
    /// badge count and sound window. Counts toward the hourly alert tally
    /// without letting the hourly cap hold it back.
    #[must_use]
    pub fn emit_ready_pull_request(
        &mut self,
        repository: String,
        number: u64,
        asked_at: u64,
        title: String,
        prompt_label: &'static str,
        now: u64,
    ) -> OutboundPush {
        self.prune_rate_windows(now);
        let badge = self.notified_badge_count();
        let sound = self.take_sound(now);
        self.state.alert_times.push(now);
        let lower = repository.to_ascii_lowercase();
        OutboundPush {
            push_id: hash16(&format!("pull-ready:{lower}#{number}:{asked_at}")),
            panel_collapse_id: Some(hash16(&format!("pull:{lower}#{number}"))),
            panel_label: title,
            workspace_label: None,
            prompt_label: Cow::Borrowed(prompt_label),
            panel_unhandled_count: 0,
            badge,
            sound,
            remove: false,
            digest_count: 1,
            subject: Some(PushSubject::Ready { repository, number }),
        }
    }
}

pub(crate) trait PullRequestListSource: Send {
    fn start(&self) -> GhCall<PullRequestList>;
}

pub(crate) struct GhPullRequestListSource;

impl PullRequestListSource for GhPullRequestListSource {
    fn start(&self) -> GhCall<PullRequestList> {
        spawn_gh_call(None, fetch_list)
    }
}

pub(crate) struct WatchChecker<S: PullRequestListSource> {
    source: S,
    in_flight: Option<GhCall<PullRequestList>>,
    last_check_at: Option<u64>,
}

impl<S: PullRequestListSource> WatchChecker<S> {
    pub(crate) const fn new(source: S) -> Self {
        Self {
            source,
            in_flight: None,
            last_check_at: None,
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.in_flight = None;
    }

    pub(crate) fn poll(&mut self, entries: &mut Vec<WatchedPullRequest>, now: u64) -> bool {
        let mut dirty = self.poll_in_flight(entries, now) | prune_expired(entries, now);
        if !has_pending(entries) {
            self.in_flight = None;
            return dirty;
        }
        if self.in_flight.is_none() && self.is_due(entries, now) {
            self.in_flight = Some(self.source.start());
            self.last_check_at = Some(now);
            dirty |= self.poll_in_flight(entries, now);
        }
        dirty
    }

    fn poll_in_flight(&mut self, entries: &mut Vec<WatchedPullRequest>, now: u64) -> bool {
        let Some(call) = self.in_flight.as_ref() else {
            return false;
        };
        let result = match call.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Ok(Ok(list)) => Ok(list),
            Ok(Err(err)) => Err(gh_error_reason(&err)),
            Err(TryRecvError::Disconnected) => Err("disconnected"),
        };
        self.in_flight = None;
        self.last_check_at = Some(now);
        match result {
            Ok(list) => apply_check_result(entries, &list, now),
            Err(reason) => {
                tracing::warn!(reason, "could not check watched pull requests");
                false
            }
        }
    }

    fn is_due(&self, entries: &[WatchedPullRequest], now: u64) -> bool {
        let any_young = entries
            .iter()
            .any(|entry| entry.ready.is_none() && now.saturating_sub(entry.asked_at) < WATCH_YOUNG_AGE_SECS);
        let interval = if any_young {
            WATCH_FAST_INTERVAL_SECS
        } else {
            WATCH_SLOW_INTERVAL_SECS
        };
        self.last_check_at
            .is_none_or(|last| now.saturating_sub(last) >= interval)
    }
}

const fn gh_error_reason(err: &GhError) -> &'static str {
    match err {
        GhError::NotInstalled => "not_installed",
        GhError::NotSignedIn => "not_signed_in",
        GhError::TimedOut => "timed_out",
        GhError::OutputTooLarge => "output_too_large",
        GhError::InvalidJson => "invalid_json",
        GhError::Cancelled => "cancelled",
        GhError::CommandFailed(_) => "command_failed",
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::PullRequestRow;

    use super::*;

    fn row(repo: &str, number: u64, title: &str, state: PullRequestState, reach: PullRequestReach) -> PullRequestRow {
        PullRequestRow {
            repository: repo.into(),
            number,
            title: title.into(),
            state: state as i32,
            reach: reach as i32,
            ..Default::default()
        }
    }

    #[test]
    fn watch_list_deduplicates_evicts_oldest_removes_and_ignores_ascii_case() {
        let mut entries = Vec::new();
        assert!(watch_pull_request(&mut entries, "example/app", 7, 1_000));
        assert!(!watch_pull_request(&mut entries, "example/app", 7, 1_050));
        assert!(!watch_pull_request(&mut entries, "Example/APP", 7, 1_060));
        assert_eq!((entries.len(), entries[0].asked_at), (1, 1_000));

        for idx in 2..=u64::try_from(MAX_WATCHED_PULL_REQUESTS).expect("20") {
            assert!(watch_pull_request(&mut entries, "example/app", idx + 10, 1_000 + idx));
        }
        assert!(watch_pull_request(&mut entries, "example/app", 99, 2_000));
        assert_eq!(entries.len(), MAX_WATCHED_PULL_REQUESTS);
        assert!(!entries.iter().any(|e| e.number == 7) && entries.iter().any(|e| e.number == 99));

        assert!(unwatch_pull_request(&mut entries, "EXAMPLE/App", 99));
        assert!(!unwatch_pull_request(&mut entries, "example/app", 99));
        assert_eq!(entries.len(), MAX_WATCHED_PULL_REQUESTS - 1);
    }

    #[test]
    fn check_result_handles_each_pull_request_outcome_and_expiry() {
        let mk = |repo: &str, number, asked_at| WatchedPullRequest {
            repository: repo.into(),
            number,
            asked_at,
            ready: None,
        };
        let mut entries = vec![
            mk("Example/App", 1, 10_000),
            mk("example/home", 2, 10_000),
            mk("example/app", 3, 10_000),
            mk("example/app", 4, 10_000),
            mk("example/app", 5, 10_000),
            mk("example/app", 6, 10_000),
            mk("example/app", 7, 1),
        ];
        let list = PullRequestList {
            rows: vec![
                row(
                    "example/app",
                    1,
                    "Add\tsearch\nbar",
                    PullRequestState::Merged,
                    PullRequestReach::InTestBuild,
                ),
                row(
                    "example/home",
                    2,
                    "Fix home sync",
                    PullRequestState::Merged,
                    PullRequestReach::OnHome,
                ),
                row(
                    "example/app",
                    3,
                    "Abandoned",
                    PullRequestState::Closed,
                    PullRequestReach::Unspecified,
                ),
                row(
                    "example/app",
                    4,
                    "Still open",
                    PullRequestState::Open,
                    PullRequestReach::Unspecified,
                ),
                row(
                    "example/app",
                    5,
                    "Waiting build",
                    PullRequestState::Merged,
                    PullRequestReach::WaitsForTestBuild,
                ),
            ],
            truncated: false,
        };
        assert!(apply_check_result(&mut entries, &list, WATCH_MAX_AGE_SECS + 10_000));
        assert_eq!(entries.len(), 5);
        assert_eq!(
            entries[0].ready,
            Some(ReadyInfo {
                title: "Add search bar".into(),
                kind: ReadyKind::TestBuild
            })
        );
        assert_eq!(
            entries[0].ready.as_ref().map(|r| r.kind.prompt_label()),
            Some("Ready to try in a test build")
        );
        assert_eq!(
            entries[1].ready,
            Some(ReadyInfo {
                title: "Fix home sync".into(),
                kind: ReadyKind::Home
            })
        );
        assert_eq!(
            entries[1].ready.as_ref().map(|r| r.kind.prompt_label()),
            Some("Ready to try on this home")
        );
        let waiting: Vec<u64> = entries.iter().filter(|e| e.ready.is_none()).map(|e| e.number).collect();
        assert_eq!(waiting, vec![4, 5, 6]);
    }
}
