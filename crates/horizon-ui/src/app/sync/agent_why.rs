//! Keeps the why and plan of each agent panel current for the Device Sync catalog of a home.
//!
//! A conversation document exists only for a panel that a conversation view or the attention reader parsed. So
//! before each catalog plan, this pass asks the conversation worker for the documents of a few agent panels whose
//! terminal changed, and keeps the converted wire value of each panel.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::WhySummary;
use horizon_core::agent_work::sync_why::{AgentWhy, agent_why_from_summary};
use horizon_core::{BackgroundWork, PeriodicGate};

use crate::app::HorizonApp;

/// The shortest time between two document requests for one panel. The why and the plan change only when the
/// person writes or the agent writes a lane line, so a slow refresh is enough.
pub(super) const AGENT_WHY_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// The shortest time between two passes over the agent panels. A home plans its catalog on each frame.
pub(super) const AGENT_WHY_PASS_INTERVAL: Duration = Duration::from_secs(1);
/// The most document requests that one catalog plan starts.
pub(super) const MAX_AGENT_WHY_REQUESTS_PER_PLAN: usize = 2;

/// The wire value of the why and plan of each agent panel, by panel local id.
#[derive(Default)]
pub(super) struct AgentWhyCache {
    entries: HashMap<String, AgentWhyEntry>,
    work: BackgroundWork,
    pass_gate: PeriodicGate,
}

#[derive(Default)]
struct AgentWhyEntry {
    source: Option<Arc<WhySummary>>,
    why: Option<AgentWhy>,
    fingerprint: u64,
    request_gate: PeriodicGate,
}

impl AgentWhyCache {
    /// The value to publish for the panel, if it has one.
    pub(super) fn get(&self, local_id: &str) -> Option<&AgentWhy> {
        self.entries.get(local_id).and_then(|entry| entry.why.as_ref())
    }

    /// A hash of the value to publish for the panel, `0` when it has none.
    pub(super) fn fingerprint(&self, local_id: &str) -> u64 {
        self.entries.get(local_id).map_or(0, |entry| entry.fingerprint)
    }

    fn request_due(&self, local_id: &str, now: Instant) -> bool {
        self.entries
            .get(local_id)
            .is_none_or(|entry| entry.request_gate.is_due(&self.work, now, AGENT_WHY_REFRESH_INTERVAL))
    }

    fn mark_requested(&mut self, local_id: &str, now: Instant) {
        self.entries
            .entry(local_id.to_owned())
            .or_default()
            .request_gate
            .record(&self.work, now);
    }

    #[cfg(test)]
    pub(super) fn has_any(&self) -> bool {
        self.entries.values().any(|entry| entry.why.is_some())
    }

    /// Converts the summary of the panel again only when the document worker gave a new one.
    fn observe(&mut self, local_id: &str, summary: Option<Arc<WhySummary>>) {
        if let Some(entry) = self.entries.get_mut(local_id) {
            entry.apply(summary);
        } else if summary.is_some() {
            let mut entry = AgentWhyEntry::default();
            entry.apply(summary);
            self.entries.insert(local_id.to_owned(), entry);
        }
    }
}

impl AgentWhyEntry {
    fn apply(&mut self, summary: Option<Arc<WhySummary>>) {
        let same = match (&self.source, &summary) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.why = summary.as_deref().and_then(agent_why_from_summary);
        self.fingerprint = self.why.as_ref().map_or(0, agent_why_fingerprint);
        self.source = summary;
    }
}

fn agent_why_fingerprint(why: &AgentWhy) -> u64 {
    let mut h = DefaultHasher::new();
    (&why.first_ask, &why.newest_ask, why.ask_count).hash(&mut h);
    if let Some(lane) = &why.lane {
        (&lane.slug, lane.state, &lane.title, &lane.next, &lane.waits, lane.stale).hash(&mut h);
        for step in &lane.steps {
            (&step.text, step.mark, &step.note).hash(&mut h);
        }
    }
    h.finish() | 1
}

impl HorizonApp {
    /// At most once in [`AGENT_WHY_PASS_INTERVAL`]: applies finished conversation documents of the agent panels,
    /// asks for at most [`MAX_AGENT_WHY_REQUESTS_PER_PLAN`] new ones, and updates the cache of wire values.
    pub(super) fn refresh_agent_why_for_sync(&mut self, now: Instant) {
        let cache = &mut self.sync.published.agent_why;
        if !cache.pass_gate.due(&cache.work, now, AGENT_WHY_PASS_INTERVAL) {
            return;
        }
        let mut requests = 0usize;
        for panel in &mut self.board.panels {
            if panel.transient
                || !panel.visible
                || panel.kind.conversation_agent_kind().is_none()
                || self.sync.is_mirror_panel(panel.id)
            {
                continue;
            }
            let cache = &mut self.sync.published.agent_why;
            let _ = panel.conversation_mut().poll();
            if !panel.child_exited()
                && requests < MAX_AGENT_WHY_REQUESTS_PER_PLAN
                && cache.request_due(&panel.local_id, now)
                && !panel.conversation_is_settled()
            {
                panel.update_conversation_at(&self.conversation_worker, true, true, now);
                cache.mark_requested(&panel.local_id, now);
                requests += 1;
            }
            cache.observe(&panel.local_id, panel.conversation().why_summary());
        }
        let panels = &self.board.panels;
        self.sync
            .published
            .agent_why
            .entries
            .retain(|local_id, _| panels.iter().any(|panel| panel.local_id == *local_id));
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{BlockId, WhyAsk};

    use super::*;

    fn summary(text: &str) -> Arc<WhySummary> {
        Arc::new(WhySummary {
            asks: vec![WhyAsk {
                block: BlockId(1),
                text: text.into(),
                answers: None,
            }],
            ..WhySummary::default()
        })
    }

    #[test]
    fn a_new_summary_changes_the_value_and_the_same_summary_keeps_it() {
        let mut cache = AgentWhyCache::default();
        assert_eq!(cache.fingerprint("p"), 0);
        let first = summary("Fix the build");
        cache.observe("p", Some(Arc::clone(&first)));
        let fingerprint = cache.fingerprint("p");
        assert_ne!(fingerprint, 0);
        assert_eq!(cache.get("p").map(|why| why.newest_ask.as_str()), Some("Fix the build"));

        cache.observe("p", Some(first));
        assert_eq!(cache.fingerprint("p"), fingerprint);
        cache.observe("p", Some(summary("Fix the build")));
        assert_eq!(cache.fingerprint("p"), fingerprint, "equal text keeps the fingerprint");
        cache.observe("p", Some(summary("Ship it")));
        assert_ne!(cache.fingerprint("p"), fingerprint);
        cache.observe("p", None);
        assert_eq!(cache.get("p"), None);
        assert_eq!(cache.fingerprint("p"), 0);
    }

    /// An app with one agent panel that runs `body` as a shell script.
    #[cfg(unix)]
    fn app_with_mock_agent(body: &str) -> (tempfile::TempDir, HorizonApp, String) {
        use std::os::unix::fs::PermissionsExt as _;

        use horizon_core::{PanelKind, PanelOptions};

        let (temp, mut app) = crate::app::test_support::test_app();
        let script = temp.path().join("mock-agent.sh");
        let rule = format!("printf '{}\\r\\n'", "\\342\\224\\200".repeat(40));
        let input_field = format!("{rule}\nprintf '\\342\\235\\257\\302\\240\\r\\n'\n{rule}\n");
        std::fs::write(&script, format!("#!/bin/sh\n{body}{input_field}exec sleep 30\n")).expect("write mock agent");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let ws = app.board.create_workspace("Work");
        let options = PanelOptions {
            name: Some("Agent".into()),
            kind: PanelKind::Claude,
            command: Some(script.display().to_string()),
            ..PanelOptions::default()
        };
        let pid = app.board.create_panel(options, ws).expect("create panel");
        let local_id = app.board.panel(pid).expect("panel").local_id.clone();
        (temp, app, local_id)
    }

    /// Refreshes until `ready` accepts the value to publish. Returns the time of the next refresh.
    #[cfg(unix)]
    fn refresh_until(app: &mut HorizonApp, local_id: &str, ready: impl Fn(&AgentWhy) -> bool) -> Instant {
        let start = Instant::now();
        let mut now = start;
        while !app.sync.published.agent_why.get(local_id).is_some_and(&ready) {
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "no such why for the agent panel"
            );
            let _ = app.board.process_output();
            app.refresh_agent_why_for_sync(now);
            now += AGENT_WHY_REFRESH_INTERVAL;
            std::thread::sleep(Duration::from_millis(20));
        }
        now
    }

    #[cfg(unix)]
    #[test]
    fn the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel() {
        use horizon_core::agent_work::sync_why::{AgentLaneMark, AgentLaneState, AgentLaneStep};

        let (_temp, mut app, local_id) = app_with_mock_agent(
            "printf '\\342\\235\\257 Fix the tide-pool build\\r\\n\\r\\n'\n\
             printf '\\342\\227\\217 [lane tide] working | title: Fix the build | plan: read; fix; test | 1 done\\r\\n\\r\\n'\n",
        );
        let now = refresh_until(&mut app, &local_id, |why| why.lane.is_some());

        let catalog = app.next_sync_catalog_at(now).expect("catalog");
        let why = catalog
            .panels
            .iter()
            .find(|reg| reg.summary.name == "Agent")
            .and_then(|reg| reg.summary.agent_why.clone())
            .expect("agent why in the catalog");
        assert_eq!(why.newest_ask, "Fix the tide-pool build");
        assert_eq!(why.ask_count, 1);
        let lane = why.lane.expect("lane");
        assert_eq!(lane.slug, "tide");
        assert_eq!(lane.state(), AgentLaneState::Working);
        assert_eq!(lane.title, "Fix the build");
        let marks: Vec<_> = lane.steps.iter().map(AgentLaneStep::mark).collect();
        assert_eq!(marks, [AgentLaneMark::Done, AgentLaneMark::None, AgentLaneMark::None]);
        assert!(
            app.next_sync_catalog_at(now).is_none(),
            "an unchanged why does not make a new catalog"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_catalog_keeps_the_why_and_plan_while_one_turn_is_longer_than_the_reader_input() {
        use horizon_core::agent_work::sync_why::{AgentLaneMark, AgentLaneStep};

        let (_temp, mut app, local_id) = app_with_mock_agent(
            "printf '\\342\\235\\257 Fix the tide-pool build\\r\\n\\r\\n'\n\
             printf '\\342\\227\\217 [lane tide] working | title: Fix the build | plan: read; fix; test\\r\\n\\r\\n'\n\
             part=0\n\
             while [ $part -lt 24 ]; do\n\
             sleep 0.1\n\
             call=0\n\
             while [ $call -lt 25 ]; do\n\
             printf '\\342\\227\\217 Bash(echo station)\\r\\n  \\342\\216\\277  nominal\\r\\n\\r\\n\\r\\n'\n\
             call=$((call + 1))\n\
             done\n\
             part=$((part + 1))\n\
             done\n\
             printf '\\342\\227\\217 [lane tide] working | 1 done\\r\\n\\r\\n'\n",
        );
        let marks = |why: &AgentWhy| -> Vec<AgentLaneMark> {
            let steps = why.lane.iter().flat_map(|lane| &lane.steps);
            steps.map(AgentLaneStep::mark).collect()
        };
        let one_done = [AgentLaneMark::Done, AgentLaneMark::None, AgentLaneMark::None];
        let now = refresh_until(&mut app, &local_id, |why| marks(why) == one_done);

        let catalog = app.next_sync_catalog_at(now).expect("catalog");
        let mut panels = catalog.panels.iter();
        let agent = panels.find(|reg| reg.summary.name == "Agent").expect("agent panel");
        let why = agent.summary.agent_why.as_ref().expect("agent why in the catalog");
        assert_eq!((why.newest_ask.as_str(), why.ask_count), ("Fix the tide-pool build", 1));
        assert_eq!(marks(why), one_done);
    }

    #[test]
    fn a_request_is_due_again_only_after_the_interval() {
        let mut cache = AgentWhyCache::default();
        let now = Instant::now();
        assert!(cache.request_due("p", now));
        cache.mark_requested("p", now);
        assert!(!cache.request_due("p", now + AGENT_WHY_REFRESH_INTERVAL / 2));
        assert!(cache.request_due("p", now + AGENT_WHY_REFRESH_INTERVAL));
    }
}
