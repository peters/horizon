//! Home-only UI-thread adapter that feeds agent panel changes, pull requests,
//! and token totals into [`horizon_core::stories::StoryRecorder`].
//!
//! Only a computer running as a Device Sync home (desktop home or
//! `horizon home`) records stories. An away device never starts the writer or
//! opens `stories.sqlite`. Every send uses non-blocking `try_send`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use horizon_core::agent_work::sync_why::{AgentLaneStep, AgentWhy};
use horizon_core::agent_work::{SessionPullRequests, SessionShows, TokenTotals};
use horizon_core::stories::{
    PanelStoryFacts, SESSION_WORK_TOKEN_INTERVAL, STORY_EXIT_FLUSH_TIMEOUT, SessionWorkFacts, StoryActionHandle,
    StoryAgentPreset, StoryEvent, StoryFeed, StoryPullRequestSink, StoryRecorder, story_agent_kind,
};
use horizon_core::{BackgroundWork, HorizonHome, PanelKind, PeriodicGate, SyncMode, current_unix_millis};

use self::live::LivePanelsCache;
use super::HorizonApp;

mod actions;
mod live;

#[derive(Clone, Debug, PartialEq)]
struct CachedPanelStory {
    agent: &'static str,
    session_id: String,
    folder: String,
    why_fingerprint: u64,
    why: Option<AgentWhy>,
    session_ended: bool,
}

#[derive(Clone, Debug)]
struct CachedSessionWork {
    agent: &'static str,
    session_id: String,
    folder: String,
    pull_requests: SessionPullRequests,
    shows: SessionShows,
    tokens: Option<TokenTotals>,
    tokens_complete: bool,
    token_gate: PeriodicGate,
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

/// Inputs for sending `StoryEvent::SessionWork` on the current UI pass.
struct SessionWorkTarget<'a> {
    local_id: &'a str,
    kind: PanelKind,
    agent: &'static str,
    session_id: &'a str,
    folder: &'a str,
    plan_changed: bool,
    now_ms: i64,
    now: Instant,
}

/// UI-thread cache and non-blocking handle to the stories writer thread.
pub(in crate::app) struct StoriesController {
    work: BackgroundWork,
    recorder: StoryRecorder,
    cached: HashMap<String, CachedPanelStory>,
    work_cached: HashMap<String, CachedSessionWork>,
    live: LivePanelsCache,
    last_presets: Option<Vec<StoryAgentPreset>>,
}

impl StoriesController {
    /// Creates a lazy stories controller targeting `<horizon home>/stories.sqlite`.
    #[must_use]
    pub(in crate::app) fn new(home: &HorizonHome) -> Self {
        let work = BackgroundWork::new();
        Self {
            recorder: StoryRecorder::new(home.stories_path(), work.clone()),
            work,
            cached: HashMap::new(),
            work_cached: HashMap::new(),
            live: LivePanelsCache::default(),
            last_presets: None,
        }
    }

    /// Thread-safe handle handed to the home publisher so loaded GitHub pull
    /// request snapshots reach the stories worker without blocking.
    #[must_use]
    pub(in crate::app) fn pull_request_sink(&self) -> StoryPullRequestSink {
        self.recorder.pull_request_sink()
    }

    /// Cheaply cloneable feed handed to the home publisher for `stories-v1`.
    #[must_use]
    pub(in crate::app) fn feed(&self) -> StoryFeed {
        self.recorder.feed()
    }

    /// Cheaply cloneable action bridge shared with the home publisher for `stories-v1` actions.
    #[must_use]
    pub(in crate::app) fn action_handle(&self) -> StoryActionHandle {
        self.recorder.action_handle()
    }

    /// Ends the live sessions of every panel of the board that is replaced and
    /// clears the per-board UI cache. The stories stay in `stories.sqlite`, and
    /// a panel that comes back reopens its session row.
    pub(in crate::app) fn reset_board(&mut self) {
        let ended_ms = current_unix_millis();
        self.work_cached.clear();
        self.live.reset();
        for (panel, _) in self.cached.drain() {
            self.recorder.send(StoryEvent::PanelClosed { panel, ended_ms });
        }
        if self.recorder.is_started() {
            self.recorder.send(StoryEvent::LivePanels(Vec::new()));
        }
    }

    /// Drains queued writes on normal exit within [`STORY_EXIT_FLUSH_TIMEOUT`].
    pub(in crate::app) fn shutdown(&mut self) -> bool {
        self.recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT)
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn is_worker_started(&self) -> bool {
        self.recorder.is_started()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn live_panels_send_count(&self) -> u64 {
        self.live.send_count()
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

    /// Thread-safe sink for publishing GitHub pull request snapshots to the
    /// stories worker.
    #[must_use]
    pub(crate) fn story_pull_request_sink(&self) -> StoryPullRequestSink {
        self.stories.pull_request_sink()
    }

    /// Cheaply cloneable story feed handed to the home publisher for `stories-v1`.
    #[must_use]
    pub(crate) fn story_feed(&self) -> StoryFeed {
        self.stories.feed()
    }

    /// Cheaply cloneable action bridge handed to the home publisher for `stories-v1` actions.
    #[must_use]
    pub(crate) fn story_actions(&self) -> StoryActionHandle {
        self.stories.action_handle()
    }

    /// Records changed panel stories, session work facts, and departures from
    /// the current board.
    ///
    /// Called from the periodic `refresh_agent_why_for_sync` pass (never per
    /// frame across all panels).
    pub(in crate::app) fn record_stories_from_board(&mut self) {
        self.record_stories_from_board_at(current_unix_millis(), Instant::now());
    }

    pub(in crate::app) fn record_stories_from_board_at(&mut self, now_ms: i64, now: Instant) {
        if !self.is_stories_home() || self.startup_receiver.is_some() {
            return;
        }
        self.stories.recorder.flush_pending();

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
            self.observe_panel_story_by_index(index, now_ms, now);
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
            self.stories.work_cached.remove(&local_id);
            self.stories.recorder.send(StoryEvent::PanelClosed {
                panel: local_id,
                ended_ms: now_ms,
            });
        }
        self.stories
            .work_cached
            .retain(|local_id, _| live_ids.contains(local_id));
        self.record_live_panels_if_due(now);
    }

    /// Records any story change for one panel after a turn-ledger update.
    pub(in crate::app) fn record_story_for_panel(&mut self, local_id: &str) {
        if !self.is_stories_home() || self.startup_receiver.is_some() {
            return;
        }
        let Some(index) = self.board.panels.iter().position(|panel| panel.local_id == local_id) else {
            return;
        };
        self.observe_panel_story_by_index(index, current_unix_millis(), Instant::now());
    }

    /// Records that `local_id` left the board, ending its live story sessions.
    pub(in crate::app) fn record_story_panel_closed(&mut self, local_id: &str) {
        if !self.is_stories_home() {
            return;
        }
        self.stories.work_cached.remove(local_id);
        if self.stories.cached.remove(local_id).is_some() {
            self.stories.recorder.send(StoryEvent::PanelClosed {
                panel: local_id.to_owned(),
                ended_ms: current_unix_millis(),
            });
        }
    }

    fn observe_panel_story_by_index(&mut self, index: usize, now_ms: i64, now: Instant) {
        let panel = &self.board.panels[index];
        if panel.transient || !panel.visible || self.sync.is_mirror_panel(panel.id) {
            return;
        }
        let kind = panel.kind;
        let Some(agent) = story_agent_kind(kind) else {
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

        let plan_changed = if why_fp != 0 {
            let observed = ObservedPanel {
                local_id: &local_id,
                agent,
                session_id: &session_id,
                folder: folder.clone(),
                why_fingerprint: why_fp,
                live: session_ended_ms.is_none(),
            };
            self.send_observed_story_if_changed(observed, now_ms)
        } else {
            false
        };

        self.send_session_work_if_due(&SessionWorkTarget {
            local_id: &local_id,
            kind,
            agent,
            session_id: &session_id,
            folder: &folder,
            plan_changed,
            now_ms,
            now,
        });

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

    /// Sends `StoryEvent::PanelObserved` if the story facts changed, returning
    /// whether the lane plan steps changed on this observation.
    fn send_observed_story_if_changed(&mut self, observed: ObservedPanel<'_>, now_ms: i64) -> bool {
        let ObservedPanel {
            local_id,
            agent,
            session_id,
            folder,
            why_fingerprint,
            live,
        } = observed;
        let current_why = self.sync.published.agent_why.get(local_id);
        let (changed, plan_changed) = match self.stories.cached.get(local_id) {
            Some(prev) => {
                let any_change = prev.agent != agent
                    || prev.session_id != session_id
                    || prev.folder != folder
                    || prev.why_fingerprint != why_fingerprint
                    || prev.why.as_ref() != current_why
                    || (live && prev.session_ended);
                let plan_diff = why_plan_steps(prev.why.as_ref()) != why_plan_steps(current_why);
                (any_change, plan_diff)
            }
            None => (true, why_plan_steps(current_why).is_some_and(|steps| !steps.is_empty())),
        };
        if !changed {
            return false;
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
        plan_changed
    }

    /// Sends `StoryEvent::SessionWork` right after `PanelObserved` in the same
    /// pass when due: immediately on pull request or plan change, at most once
    /// every 60 seconds on a tokens-only change, and never on an unchanged board.
    fn send_session_work_if_due(&mut self, target: &SessionWorkTarget<'_>) {
        let SessionWorkTarget {
            local_id,
            kind,
            agent,
            session_id,
            folder,
            plan_changed,
            now_ms,
            now,
        } = *target;
        let git_facts = self.attention.git_facts(local_id);
        let pull_requests = git_facts.map(|facts| facts.pull_requests.clone()).unwrap_or_default();
        let shows = git_facts.map(|facts| facts.shows.clone()).unwrap_or_default();
        let (tokens, tokens_complete) = self.session_work_tokens(local_id, kind, git_facts);
        let has_work = !pull_requests.is_empty() || !shows.is_empty() || tokens.is_some();

        let should_send = match self.stories.work_cached.get(local_id) {
            None => has_work,
            Some(prev) if prev.agent != agent || prev.session_id != session_id => {
                if !has_work {
                    self.stories.work_cached.remove(local_id);
                }
                has_work
            }
            Some(prev) => {
                let prs_changed = prev.pull_requests != pull_requests;
                let shows_changed = prev.shows != shows || (!shows.is_empty() && prev.folder != folder);
                let tokens_changed = prev.tokens != tokens || prev.tokens_complete != tokens_complete;
                let plan_with_work = plan_changed
                    && (has_work || !prev.pull_requests.is_empty() || !prev.shows.is_empty() || prev.tokens.is_some());
                prs_changed
                    || shows_changed
                    || plan_with_work
                    || (tokens_changed
                        && prev
                            .token_gate
                            .is_due(&self.stories.work, now, SESSION_WORK_TOKEN_INTERVAL))
            }
        };

        if !should_send {
            return;
        }

        self.stories
            .recorder
            .send(StoryEvent::SessionWork(Box::new(SessionWorkFacts {
                panel: local_id.to_owned(),
                agent: agent.to_owned(),
                session_id: session_id.to_owned(),
                folder: folder.to_owned(),
                pull_requests: pull_requests.clone(),
                shows: shows.clone(),
                tokens,
                tokens_complete,
                now_ms,
            })));
        let token_gate = PeriodicGate::seeded(&self.stories.work, now);
        self.stories.work_cached.insert(
            local_id.to_owned(),
            CachedSessionWork {
                agent,
                session_id: session_id.to_owned(),
                folder: folder.to_owned(),
                pull_requests,
                shows,
                tokens,
                tokens_complete,
                token_gate,
            },
        );
    }

    fn session_work_tokens(
        &self,
        local_id: &str,
        kind: PanelKind,
        git_facts: Option<&horizon_core::agent_work::PanelGitFacts>,
    ) -> (Option<TokenTotals>, bool) {
        if !matches!(kind, PanelKind::Claude | PanelKind::Codex) {
            return (None, false);
        }
        let Some(facts) = git_facts else {
            return (None, false);
        };
        let Some(main_tokens) = facts.tokens else {
            return (None, false);
        };
        let helpers = self.attention.helpers(local_id);
        let totals = match helpers {
            Some(h) => main_tokens.saturating_add(h.total_tokens()),
            None => main_tokens,
        };
        let complete = facts.tokens_complete && helpers.is_none_or(|h| h.complete);
        (Some(totals), complete)
    }
}

fn why_plan_steps(why: Option<&AgentWhy>) -> Option<&[AgentLaneStep]> {
    why.and_then(|w| w.lane.as_ref()).map(|lane| lane.steps.as_slice())
}

#[cfg(test)]
mod tests;
