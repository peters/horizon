//! Home-only UI-thread adapter that feeds agent panel changes into
//! [`horizon_core::stories::StoryRecorder`].
//!
//! Only a computer running as a Device Sync home (desktop home or
//! `horizon home`) records stories. An away device never starts the writer or
//! opens `stories.sqlite`. Every send uses non-blocking `try_send`.

use std::collections::{HashMap, HashSet};

use horizon_core::agent_work::sync_why::AgentWhy;
use horizon_core::stories::{PanelStoryFacts, STORY_EXIT_FLUSH_TIMEOUT, StoryEvent, StoryRecorder, story_agent_kind};
use horizon_core::{BackgroundWork, HorizonHome, SyncMode, current_unix_millis};

use super::HorizonApp;

#[derive(Clone, Debug, PartialEq)]
struct CachedPanelStory {
    agent: &'static str,
    session_id: String,
    folder: String,
    why_fingerprint: u64,
    why: Option<AgentWhy>,
    session_ended: bool,
}

/// What the UI thread sees now for one agent panel with a known session.
struct ObservedPanel<'a> {
    local_id: &'a str,
    agent: &'static str,
    session_id: &'a str,
    folder: String,
    why_fingerprint: u64,
    /// The session did not end, so an ended row of it opens again.
    live: bool,
}

/// UI-thread cache and non-blocking handle to the stories writer thread.
pub(in crate::app) struct StoriesController {
    recorder: StoryRecorder,
    cached: HashMap<String, CachedPanelStory>,
}

impl StoriesController {
    /// Creates a lazy stories controller targeting `<horizon home>/stories.sqlite`.
    #[must_use]
    pub(in crate::app) fn new(home: &HorizonHome) -> Self {
        Self {
            recorder: StoryRecorder::new(home.stories_path(), BackgroundWork::new()),
            cached: HashMap::new(),
        }
    }

    /// Ends the live sessions of every panel of the board that is replaced and
    /// clears the per-board UI cache. The stories stay in `stories.sqlite`, and
    /// a panel that comes back reopens its session row.
    pub(in crate::app) fn reset_board(&mut self) {
        let ended_ms = current_unix_millis();
        for (panel, _) in self.cached.drain() {
            self.recorder.send(StoryEvent::PanelClosed { panel, ended_ms });
        }
    }

    /// Drains queued writes on normal exit within [`STORY_EXIT_FLUSH_TIMEOUT`].
    pub(in crate::app) fn shutdown(&mut self) -> bool {
        self.recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT)
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn is_worker_started(&self) -> bool {
        self.recorder.is_started()
    }
}

impl HorizonApp {
    /// Whether this process runs as a Device Sync home (desktop home or
    /// `horizon home`) and should record stories.
    #[must_use]
    pub(in crate::app) fn is_stories_home(&self) -> bool {
        (self.template_config.sync.effective_enabled() && self.template_config.sync.mode == SyncMode::Home)
            || self.sync.home_service_active()
    }

    /// Records changed panel stories and departures from the current board.
    ///
    /// Called from the periodic `refresh_agent_why_for_sync` pass (never per
    /// frame across all panels).
    pub(in crate::app) fn record_stories_from_board(&mut self) {
        if !self.is_stories_home() || self.startup_receiver.is_some() {
            return;
        }
        self.stories.recorder.flush_pending();

        let now_ms = current_unix_millis();
        let mut live_ids = HashSet::new();
        for index in 0..self.board.panels.len() {
            let panel = &self.board.panels[index];
            if panel.transient || !panel.visible || self.sync.is_mirror_panel(panel.id) {
                continue;
            }
            if story_agent_kind(panel.kind).is_none() {
                continue;
            }
            live_ids.insert(panel.local_id.clone());
            self.observe_panel_story_by_index(index, now_ms);
        }

        let departed: Vec<String> = self
            .stories
            .cached
            .keys()
            .filter(|local_id| !live_ids.contains(*local_id))
            .cloned()
            .collect();
        for local_id in departed {
            self.stories.cached.remove(&local_id);
            self.stories.recorder.send(StoryEvent::PanelClosed {
                panel: local_id,
                ended_ms: now_ms,
            });
        }
    }

    /// Records any story change for one panel after a turn-ledger update.
    pub(in crate::app) fn record_story_for_panel(&mut self, local_id: &str) {
        if !self.is_stories_home() || self.startup_receiver.is_some() {
            return;
        }
        let Some(index) = self.board.panels.iter().position(|panel| panel.local_id == local_id) else {
            return;
        };
        self.observe_panel_story_by_index(index, current_unix_millis());
    }

    /// Records that `local_id` left the board, ending its live story sessions.
    pub(in crate::app) fn record_story_panel_closed(&mut self, local_id: &str) {
        if !self.is_stories_home() {
            return;
        }
        if self.stories.cached.remove(local_id).is_some() {
            self.stories.recorder.send(StoryEvent::PanelClosed {
                panel: local_id.to_owned(),
                ended_ms: current_unix_millis(),
            });
        }
    }

    fn observe_panel_story_by_index(&mut self, index: usize, now_ms: i64) {
        let panel = &self.board.panels[index];
        if panel.transient || !panel.visible || self.sync.is_mirror_panel(panel.id) {
            return;
        }
        let Some(agent) = story_agent_kind(panel.kind) else {
            return;
        };
        let local_id = panel.local_id.clone();
        let why_fp = self.sync.published.agent_why.fingerprint(&local_id);
        let folder = panel
            .launch_cwd
            .as_ref()
            .or_else(|| self.board.workspace(panel.workspace_id).and_then(|ws| ws.cwd.as_ref()))
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let session_ended_ms = self
            .attention
            .board()
            .session_ended_at_millis(&local_id)
            .or_else(|| panel.child_exited().then_some(now_ms));
        let Some(session_id) = self
            .attention
            .board()
            .session_id(&local_id)
            .or_else(|| panel.session_binding.as_ref().map(|b| b.session_id.as_str()))
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
        else {
            if let Some(ended_ms) = session_ended_ms {
                self.end_cached_story_session(&local_id, ended_ms);
            }
            return;
        };

        let session_replaced = self
            .stories
            .cached
            .get(&local_id)
            .is_some_and(|prev| prev.session_id != session_id);
        if session_replaced {
            self.end_cached_story_session(&local_id, now_ms);
        }

        if why_fp != 0 {
            let observed = ObservedPanel {
                local_id: &local_id,
                agent,
                session_id: &session_id,
                folder,
                why_fingerprint: why_fp,
                live: session_ended_ms.is_none(),
            };
            self.send_observed_story_if_changed(observed, now_ms);
        }

        if let Some(ended_ms) = session_ended_ms
            && let Some(entry) = self.stories.cached.get_mut(&local_id)
            && (!entry.session_ended || entry.session_id != session_id)
        {
            entry.session_id.clone_from(&session_id);
            entry.session_ended = true;
            self.stories.recorder.send(StoryEvent::SessionEnded {
                panel: local_id,
                agent: agent.to_owned(),
                session_id,
                ended_ms,
            });
        }
    }

    /// Ends the session of the cached story one time. The entry keeps the ended
    /// session until a story of the next session replaces it.
    fn end_cached_story_session(&mut self, local_id: &str, ended_ms: i64) {
        if let Some(entry) = self.stories.cached.get_mut(local_id)
            && !entry.session_ended
        {
            entry.session_ended = true;
            self.stories.recorder.send(StoryEvent::SessionEnded {
                panel: local_id.to_owned(),
                agent: entry.agent.to_owned(),
                session_id: entry.session_id.clone(),
                ended_ms,
            });
        }
    }

    fn send_observed_story_if_changed(&mut self, observed: ObservedPanel<'_>, now_ms: i64) {
        let ObservedPanel {
            local_id,
            agent,
            session_id,
            folder,
            why_fingerprint,
            live,
        } = observed;
        let current_why = self.sync.published.agent_why.get(local_id);
        let changed = match self.stories.cached.get(local_id) {
            Some(prev) => {
                prev.agent != agent
                    || prev.session_id != session_id
                    || prev.folder != folder
                    || prev.why_fingerprint != why_fingerprint
                    || prev.why.as_ref() != current_why
                    || (live && prev.session_ended)
            }
            None => true,
        };
        if !changed {
            return;
        }
        let cloned_why = current_why.cloned();
        self.stories
            .recorder
            .send(StoryEvent::PanelObserved(Box::new(PanelStoryFacts {
                panel: local_id.to_owned(),
                agent: agent.to_owned(),
                session_id: session_id.to_owned(),
                folder: folder.clone(),
                why: cloned_why.clone(),
                now_ms,
            })));
        self.stories.cached.insert(
            local_id.to_owned(),
            CachedPanelStory {
                agent,
                session_id: session_id.to_owned(),
                folder,
                why_fingerprint,
                why: cloned_why,
                session_ended: false,
            },
        );
    }
}

#[cfg(test)]
mod tests;
