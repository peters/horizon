//! Messages that an agent chose to send to the person, for example "approve the login on your phone".

use std::borrow::Cow;

use horizon_sync_protocol::validate_sync_id;

use super::{
    ALERTS_PER_HOUR, LOCAL_PRESENCE_SECS, OutboundPush, PushAlertScheduler, PushSubject, clean_label,
    clean_question_text, hash16,
};

/// The home accepts a message only this long after the agent sent it, so an old log gives no alert.
pub const NOTICE_FRESH_SECS: u64 = 600;
/// The agents that can have a message that waits for the end of the quiet hours or for the hourly limit.
pub const MAX_WAITING_NOTICES: usize = 64;

/// One message of one agent panel. The home keeps the text in memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNoticeInput {
    pub call_id: String,
    pub panel_id: String,
    pub panel_label: String,
    pub workspace_label: Option<String>,
    pub text: String,
    pub sent_at: u64,
}

/// Whether a message that an agent sends now can become an alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeReach {
    Ready,
    /// No away device registered for alerts.
    NoDevice,
    /// The person used the home a short time ago, so the home sends no alert.
    PersonAtHome,
}

/// Whether local input is so recent that the person is at the home.
fn person_at_home(now: u64, last_local_input_at: Option<u64>) -> bool {
    last_local_input_at.is_some_and(|at| now.saturating_sub(at) < LOCAL_PRESENCE_SECS)
}

impl NoticeReach {
    pub(super) fn at(now: u64, has_target: bool, last_local_input_at: Option<u64>) -> Self {
        if !has_target {
            Self::NoDevice
        } else if person_at_home(now, last_local_input_at) {
            Self::PersonAtHome
        } else {
            Self::Ready
        }
    }
}

/// The newest message of each agent that no alert carries yet.
#[derive(Debug, Default)]
pub(super) struct NoticeQueue {
    waiting: Vec<AgentNoticeInput>,
}

impl NoticeQueue {
    /// Takes one message that the home did not see before.
    ///
    /// The person at the home sees the notice of the agent program there, so recent local input drops the message.
    pub(super) fn accept(&mut self, mut input: AgentNoticeInput, now: u64, last_local_input_at: Option<u64>) {
        input.text = clean_question_text(&input.text);
        if person_at_home(now, last_local_input_at) || input.text.is_empty() {
            return;
        }
        if let Some(index) = self.waiting.iter().position(|other| other.panel_id == input.panel_id) {
            if self.waiting[index].sent_at > input.sent_at {
                return;
            }
            self.waiting.remove(index);
        }
        if self.waiting.len() >= MAX_WAITING_NOTICES {
            self.waiting.remove(0);
        }
        self.waiting.push(input);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.waiting.clear();
    }

    /// The alerts that can go out now. The rest waits for the end of the quiet hours or for the hourly limit.
    pub(super) fn release(&mut self, scheduler: &mut PushAlertScheduler, now: u64) -> Vec<OutboundPush> {
        if scheduler.is_quiet_at(now) {
            return Vec::new();
        }
        let count = scheduler.alert_room(now).min(self.waiting.len());
        self.waiting
            .drain(..count)
            .map(|notice| scheduler.emit_agent_notice(notice, now))
            .collect()
    }
}

impl AgentNoticeInput {
    pub(super) fn is_valid(&self) -> bool {
        validate_sync_id(&self.call_id, "call_id").is_ok() && validate_sync_id(&self.panel_id, "panel_id").is_ok()
    }

    pub(super) fn is_fresh(&self, now: u64) -> bool {
        now.saturating_sub(self.sent_at) <= NOTICE_FRESH_SECS
    }
}

impl PushAlertScheduler {
    fn alert_room(&mut self, now: u64) -> usize {
        self.prune_rate_windows(now);
        ALERTS_PER_HOUR.saturating_sub(self.state.alert_times.len())
    }

    /// The message is not an open prompt: it changes no badge count and nothing clears it later.
    fn emit_agent_notice(&mut self, notice: AgentNoticeInput, now: u64) -> OutboundPush {
        let badge = self.notified_badge_count();
        let sound = self.take_sound(now);
        self.state.alert_times.push(now);
        let panel_id = notice.panel_id;
        OutboundPush {
            push_id: hash16(&format!("notice:{panel_id}:{}", notice.call_id)),
            panel_collapse_id: Some(hash16(&format!("notice:{panel_id}"))),
            panel_label: clean_label(&notice.panel_label),
            workspace_label: notice.workspace_label.as_deref().map(clean_label),
            prompt_label: Cow::Owned(notice.text),
            panel_unhandled_count: 0,
            badge,
            sound,
            remove: false,
            digest_count: 1,
            subject: Some(PushSubject::Notice { panel_id }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_reach_needs_a_device_and_no_recent_local_input() {
        assert_eq!(NoticeReach::at(1_000, false, None), NoticeReach::NoDevice);
        assert_eq!(NoticeReach::at(1_000, true, None), NoticeReach::Ready);
        let edge = 1_000 - LOCAL_PRESENCE_SECS;
        assert_eq!(NoticeReach::at(1_000, true, Some(edge)), NoticeReach::Ready);
        assert_eq!(NoticeReach::at(1_000, true, Some(edge + 1)), NoticeReach::PersonAtHome);
    }
}
