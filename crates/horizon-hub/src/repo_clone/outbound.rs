use std::collections::VecDeque;

use horizon_sync_protocol::{EnvelopePayload, RepoCloneEvent, RepoCloneState, SyncEnvelope};

const MAX_QUEUED_PROGRESS_EVENTS: usize = 8;
const MAX_QUEUED_TERMINAL_EVENTS: usize = 32;
const MAX_QUEUED_STARTED_EVENTS: usize = 4;

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

pub(crate) fn is_terminal_clone_state(state: i32) -> bool {
    matches!(
        RepoCloneState::try_from(state),
        Ok(RepoCloneState::Done | RepoCloneState::Failed | RepoCloneState::Cancelled | RepoCloneState::Refused)
    )
}

/// Per-session bounded outbound queue for relayed `RepoCloneEvent` frames.
///
/// At most one `STARTED` event is queued for each request, and at most
/// `MAX_QUEUED_STARTED_EVENTS` in total. `PROGRESS` events are dropped when the session's control queue or progress
/// buffer is full, while terminal events (`DONE`, `FAILED`, `CANCELLED`,
/// `REFUSED`) for active clones are kept and delivered in order.
#[derive(Default)]
pub(crate) struct RepoCloneSlotOutbound {
    events: VecDeque<RepoCloneEvent>,
    progress_count: usize,
    terminal_count: usize,
}

impl RepoCloneSlotOutbound {
    pub(crate) fn has_outbound(&self) -> bool {
        !self.events.is_empty()
    }

    pub(crate) fn enqueue_event(&mut self, ev: RepoCloneEvent, control_queue_full: bool, guaranteed: bool) {
        let state = RepoCloneState::try_from(ev.state).unwrap_or(RepoCloneState::Unspecified);
        if state == RepoCloneState::Progress {
            if control_queue_full || self.progress_count >= MAX_QUEUED_PROGRESS_EVENTS {
                return;
            }
            self.events.push_back(ev);
            self.progress_count = self.progress_count.saturating_add(1);
            return;
        }
        if state == RepoCloneState::Started {
            // One `STARTED` for each request is enough: a home that repeats it cannot grow the queue.
            let started = RepoCloneState::Started as i32;
            let queued_started = self.events.iter().filter(|queued| queued.state == started).count();
            let duplicate = self.events.iter().any(|queued| {
                queued.state == started && queued.node_id == ev.node_id && queued.request_id == ev.request_id
            });
            if !duplicate && queued_started < MAX_QUEUED_STARTED_EVENTS {
                self.events.push_back(ev);
            }
            return;
        }
        // Terminal event: supersede any queued progress events for the same request.
        let mut dropped_progress = 0usize;
        self.events.retain(|queued| {
            let same_req = queued.node_id == ev.node_id && queued.request_id == ev.request_id;
            if same_req && queued.state == RepoCloneState::Progress as i32 {
                dropped_progress = dropped_progress.saturating_add(1);
                false
            } else {
                true
            }
        });
        self.progress_count = self.progress_count.saturating_sub(dropped_progress);

        let cap = if guaranteed {
            MAX_QUEUED_TERMINAL_EVENTS
        } else {
            MAX_QUEUED_TERMINAL_EVENTS.saturating_sub(1)
        };
        if self.terminal_count < cap {
            self.events.push_back(ev);
            self.terminal_count = self.terminal_count.saturating_add(1);
        }
    }

    pub(crate) fn drain_outbound(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) {
        for _ in 0..max {
            let Some(ev) = self.events.pop_front() else {
                break;
            };
            if ev.state == RepoCloneState::Progress as i32 {
                self.progress_count = self.progress_count.saturating_sub(1);
            } else if is_terminal_clone_state(ev.state) {
                self.terminal_count = self.terminal_count.saturating_sub(1);
            }
            out.push(env_of(EnvelopePayload::RepoCloneEvent(ev)));
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::RepoClonePhase;

    use super::*;

    fn mk_event(state: RepoCloneState, phase: RepoClonePhase, percent: Option<u32>) -> RepoCloneEvent {
        RepoCloneEvent {
            node_id: "node-1".into(),
            request_id: 42,
            state: state as i32,
            phase: phase as i32,
            percent,
            stalled: false,
            error: 0,
            error_detail: String::new(),
            refusal: 0,
            destination_state: 0,
            destination: if state == RepoCloneState::Done {
                "/home/user/parking-web".into()
            } else {
                String::new()
            },
            workspace_id: if state == RepoCloneState::Done {
                "ws-1".into()
            } else {
                String::new()
            },
        }
    }

    #[test]
    fn outbound_drops_progress_under_backpressure_and_keeps_terminal() {
        let mut q = RepoCloneSlotOutbound::default();
        for pct in 0..20u32 {
            q.enqueue_event(
                mk_event(RepoCloneState::Progress, RepoClonePhase::ReceivingObjects, Some(pct)),
                false,
                false,
            );
        }
        assert_eq!(q.progress_count, MAX_QUEUED_PROGRESS_EVENTS);

        q.enqueue_event(
            mk_event(RepoCloneState::Progress, RepoClonePhase::ReceivingObjects, Some(99)),
            true,
            false,
        );
        assert_eq!(q.progress_count, MAX_QUEUED_PROGRESS_EVENTS);

        q.enqueue_event(
            mk_event(RepoCloneState::Done, RepoClonePhase::Unspecified, None),
            true,
            true,
        );
        assert_eq!(q.progress_count, 0);
        assert_eq!(q.terminal_count, 1);

        let mut out = Vec::new();
        q.drain_outbound(16, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0].payload,
            Some(EnvelopePayload::RepoCloneEvent(ev))
                if ev.state == RepoCloneState::Done as i32 && ev.request_id == 42
        ));
    }

    #[test]
    fn outbound_keeps_one_started_event_for_each_request() {
        let mut q = RepoCloneSlotOutbound::default();
        for _ in 0..100 {
            q.enqueue_event(
                mk_event(RepoCloneState::Started, RepoClonePhase::Unspecified, None),
                false,
                false,
            );
        }
        assert_eq!(q.events.len(), 1);

        for request_id in 100..200u64 {
            let mut ev = mk_event(RepoCloneState::Started, RepoClonePhase::Unspecified, None);
            ev.request_id = request_id;
            q.enqueue_event(ev, false, false);
        }
        assert_eq!(q.events.len(), MAX_QUEUED_STARTED_EVENTS);

        let mut out = Vec::new();
        q.drain_outbound(16, &mut out);
        assert_eq!(out.len(), MAX_QUEUED_STARTED_EVENTS);
        assert!(!q.has_outbound());
    }

    #[test]
    fn events_leave_in_the_order_they_came() {
        let mut q = RepoCloneSlotOutbound::default();
        q.enqueue_event(
            mk_event(RepoCloneState::Started, RepoClonePhase::Unspecified, None),
            false,
            true,
        );
        let mut out = Vec::new();
        for percent in [10, 20] {
            q.enqueue_event(
                mk_event(
                    RepoCloneState::Progress,
                    RepoClonePhase::ReceivingObjects,
                    Some(percent),
                ),
                false,
                true,
            );
        }
        q.drain_outbound(2, &mut out);
        let mut failed = mk_event(RepoCloneState::Failed, RepoClonePhase::Unspecified, None);
        failed.request_id = 43;
        q.enqueue_event(failed, false, true);
        q.enqueue_event(
            mk_event(RepoCloneState::Done, RepoClonePhase::Unspecified, None),
            false,
            true,
        );
        q.drain_outbound(8, &mut out);

        let sent: Vec<_> = out
            .into_iter()
            .map(|envelope| match envelope.payload {
                Some(EnvelopePayload::RepoCloneEvent(event)) => (event.request_id, event.state, event.percent),
                other => panic!("unexpected frame {other:?}"),
            })
            .collect();
        let expected = [
            (42, RepoCloneState::Started, None),
            (42, RepoCloneState::Progress, Some(10)),
            (43, RepoCloneState::Failed, None),
            (42, RepoCloneState::Done, None),
        ];
        assert_eq!(
            sent,
            expected.map(|(request, state, percent)| (request, state as i32, percent))
        );
    }
}
