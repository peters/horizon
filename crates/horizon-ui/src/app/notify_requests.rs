//! Host-side handling of `notify_person` MCP requests.
//!
//! Queue I/O runs on the coordination worker so the UI thread never blocks on
//! filesystem locks. A frame checks each request against the live board and
//! keeps the message in memory, and the push alerts of the home read it there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::agent_work::AgentNotice;
use horizon_core::browser::manifest::{
    self,
    notify::{self, NotifyOutcome},
};
use horizon_core::push_alerts::{NOTICE_FRESH_SECS, NoticeReach};
use horizon_core::{BackgroundWork, Panel, PeriodicGate};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;
use super::browser_requests::actor_panel;

const NOTIFY_REQUEST_POLL: Duration = Duration::from_millis(200);

pub(in crate::app) struct NotifyAnswer {
    root: PathBuf,
    request: notify::Request,
    outcome: NotifyOutcome,
}

#[derive(Default)]
pub(in crate::app) struct NotifyClaimState {
    work: BackgroundWork,
    gate: PeriodicGate,
    claiming: bool,
    claimed: Vec<(PathBuf, notify::Request)>,
    writing: usize,
    refused: RefusedAnswers<NotifyAnswer>,
    /// The newest accepted message of each panel, by the local ID of the panel.
    messages: HashMap<String, AgentNotice>,
}

impl NotifyClaimState {
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming || !self.claimed.is_empty() || self.writing > 0 || !self.refused.is_empty()
    }

    pub(in crate::app) fn message(&self, panel: &Panel) -> Option<&AgentNotice> {
        self.messages.get(&panel.local_id)
    }

    /// Keeps the message of a panel. Messages that are too old for an alert go away here.
    fn keep(&mut self, panel: String, message: AgentNotice) {
        self.messages
            .retain(|_, kept| message.sent_at.saturating_sub(kept.sent_at) <= NOTICE_FRESH_SECS);
        self.messages.insert(panel, message);
    }
}

impl HorizonApp {
    /// Applies claimed requests, retries answers that failed to write, and asks
    /// the coordination worker for newly queued requests, in `root` or else in
    /// the default runtime root. Frames, the ticks of a home without a window
    /// and the wakes of a hidden window all call it.
    pub(in crate::app) fn drain_notify_requests(&mut self, ctx: &Context, root: Option<&Path>) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.notify_claim.claimed);
        let changed = !claimed.is_empty();
        for (root, request) in claimed {
            match self.apply_notify_request(&request) {
                Some(outcome) => self.write_notify_answer(NotifyAnswer { root, request, outcome }),
                None => self.notify_claim.claimed.push((root, request)),
            }
        }
        let due = self.notify_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_notify_answer(answer.result);
        }
        match root {
            Some(root) => self.claim_notify_requests(root),
            None => self.claim_notify_requests(&notify::default_root()),
        }
        if changed {
            // The next pass gives an accepted message to the alerts of the home.
            ctx.request_repaint();
        }
        changed || retried
    }

    /// Claims waiting `notify_person` requests for this host on `HostIo`, at
    /// most one claim in flight and at most once per [`NOTIFY_REQUEST_POLL`].
    fn claim_notify_requests(&mut self, root: &Path) {
        let state = &mut self.notify_claim;
        if state.claiming || !state.gate.due(&state.work, Instant::now(), NOTIFY_REQUEST_POLL) {
            return;
        }
        state.claiming = true;
        let root = root.to_path_buf();
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || {
                board.holds().then(|| {
                    notify::claim_at(&root, manifest::host_instance())
                        .inspect_err(|error| tracing::debug!(%error, "could not claim notify_person requests"))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|request| (root.clone(), request))
                        .collect::<Vec<_>>()
                })
            },
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| {
                app.notify_claim.claiming = false;
                app.notify_claim.claimed.extend(claimed.flatten().unwrap_or_default());
                if app.browser_host_retiring() {
                    app.refuse_claimed_notify_requests();
                }
            },
        );
    }

    /// The answer to one request, or `None` while the home is busy: a later frame then tries again.
    fn apply_notify_request(&mut self, request: &notify::Request) -> Option<NotifyOutcome> {
        let refused = |code, detail| Some(NotifyOutcome::refused(code, detail));
        if request.host_instance != manifest::host_instance() {
            return refused("wrong_host", "the request belongs to another Horizon host");
        }
        let now_millis = manifest::now_millis();
        if request.deadline_at_millis <= now_millis {
            return refused("request_expired", "the request expired before Horizon could handle it");
        }
        let text = match request.input.validate() {
            Ok(text) => text,
            Err(outcome) => return Some(outcome),
        };
        let panel = actor_panel(&self.board, &request.actor)
            .filter(|caller| !self.sync.is_mirror_panel(caller.panel_id))
            .and_then(|caller| self.board.panel(caller.panel_id));
        let Some(panel) = panel.map(|panel| panel.local_id.clone()) else {
            return refused(
                "caller_not_agent_panel",
                "notify_person works only for an agent panel on the board of this Horizon",
            );
        };
        let Some(home) = self.sync.home_for_notices() else {
            return refused(
                "no_home",
                "this Horizon is not a Device Sync home; write the message in the conversation",
            );
        };
        let now = u64::try_from(now_millis).unwrap_or(0) / 1_000;
        let reach = home.try_lock().ok()?.notice_reach(now);
        match reach {
            NoticeReach::NoDevice => refused(
                "no_device",
                "no paired device receives alerts from this home; write the message in the conversation",
            ),
            NoticeReach::PersonAtHome => refused(
                "person_at_home",
                "the person used this computer in the last 2 minutes, so no alert goes out; write the message in the conversation",
            ),
            NoticeReach::Ready => {
                let message = AgentNotice {
                    call: request.request_id.clone(),
                    text,
                    sent_at: now,
                };
                self.notify_claim.keep(panel, message);
                Some(NotifyOutcome::accepted())
            }
        }
    }

    fn write_notify_answer(&mut self, answer: NotifyAnswer) {
        let (root, request, outcome) = (answer.root.clone(), answer.request.clone(), answer.outcome.clone());
        let (request_id, deadline_at_millis) = (request.request_id.clone(), request.deadline_at_millis);
        self.notify_claim.writing += 1;
        self.browser_create_host.io.then(
            move || notify::complete_at(&root, &request, outcome),
            move |app, written| {
                app.notify_claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "could not answer a notify_person request yet");
                app.notify_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    pub(in crate::app) fn refuse_claimed_notify_requests(&mut self) {
        for (root, request) in std::mem::take(&mut self.notify_claim.claimed) {
            let outcome = NotifyOutcome::refused(HOST_RETIRING.0, HOST_RETIRING.1);
            self.write_notify_answer(NotifyAnswer { root, request, outcome });
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
