//! Home-only UI-thread collector for in-memory [`LivePanelFacts`].
//!
//! Reads live attention state, context tokens, model, effort, helpers, and
//! loose agent panels strictly from already-populated in-memory board and
//! attention caches (no new file reads, no per-frame work across all panels).
//! Sends [`StoryEvent::LivePanels`] only when a value changes and at most once
//! each second for all panels together.

use std::time::Instant;

use horizon_core::stories::{LIVE_PANELS_INTERVAL, LiveHelperFacts, LivePanelFacts, StoryEvent, story_agent_kind};
use horizon_core::{Config, PeriodicGate, published_panel_activity_ms, workspace_panel_activity_millis};

use super::super::HorizonApp;

/// UI-thread cache and 1-second gate for [`StoryEvent::LivePanels`].
#[derive(Default)]
pub(super) struct LivePanelsCache {
    last_sent: Option<Vec<LivePanelFacts>>,
    send_gate: PeriodicGate,
    #[cfg(test)]
    send_count: u64,
}

impl LivePanelsCache {
    pub(super) fn reset(&mut self) {
        self.last_sent = None;
    }

    #[cfg(test)]
    pub(super) const fn send_count(&self) -> u64 {
        self.send_count
    }
}

impl HorizonApp {
    /// Collects live facts for every visible home agent panel and sends
    /// [`StoryEvent::LivePanels`] when any value changed and at least
    /// [`LIVE_PANELS_INTERVAL`] has passed since the last send.
    pub(super) fn record_live_panels_if_due(&mut self, now: Instant) {
        if !self.stories.feed().has_reader() {
            self.stories.live.reset();
            return;
        }
        if !self
            .stories
            .live
            .send_gate
            .is_due(&self.stories.work, now, LIVE_PANELS_INTERVAL)
        {
            return;
        }
        let current = self.collect_live_panel_facts();
        if self.stories.live.last_sent.as_deref() == Some(current.as_slice()) {
            return;
        }
        self.stories.live.send_gate.record(&self.stories.work, now);
        self.stories.live.last_sent = Some(current.clone());
        #[cfg(test)]
        {
            self.stories.live.send_count = self.stories.live.send_count.saturating_add(1);
        }
        self.stories.recorder.send(StoryEvent::LivePanels(current));
    }

    fn collect_live_panel_facts(&self) -> Vec<LivePanelFacts> {
        let mut out = Vec::new();
        for panel in &self.board.panels {
            if panel.transient || !panel.visible || self.sync.is_mirror_panel(panel.id) {
                continue;
            }
            if story_agent_kind(panel.kind).is_none() {
                continue;
            }
            let local_id = &panel.local_id;
            let (att, since_ms) = self.panel_attention_and_since(panel);
            let attention = Config::to_sync_attention(panel.child_exited(), att);
            let updated_ms = published_panel_activity_ms(workspace_panel_activity_millis(panel, since_ms));
            let session_id = self
                .attention
                .board()
                .session_id(local_id)
                .or_else(|| panel.session_binding.as_ref().map(|b| b.session_id.as_str()))
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let context_tokens = self
                .attention
                .git_facts(local_id)
                .and_then(|facts| facts.context_use)
                .map_or(0, |ctx| ctx.context_tokens);
            let (model, effort) = self.effective_panel_model_for_publish(panel).map_or_else(
                || (String::new(), String::new()),
                |in_use| (in_use.model, in_use.effort),
            );
            let (helpers, helpers_complete) = match self.attention.helpers(local_id) {
                Some(session_helpers) => {
                    let rows = session_helpers
                        .rows
                        .iter()
                        .map(|row| LiveHelperFacts {
                            name: row.name.clone(),
                            model: row.model.clone().unwrap_or_default(),
                            state: row.state,
                            last_activity_ms: row.last_activity_ms,
                            tokens: row.tokens,
                        })
                        .collect();
                    (rows, session_helpers.complete)
                }
                None => (Vec::new(), false),
            };
            out.push(LivePanelFacts {
                panel: local_id.clone(),
                name: panel.display_title().into_owned(),
                kind: panel.kind,
                session_id,
                attention,
                context_tokens,
                model,
                effort,
                helpers,
                helpers_complete,
                updated_ms,
            });
        }
        out
    }
}
