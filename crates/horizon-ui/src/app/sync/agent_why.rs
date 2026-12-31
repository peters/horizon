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

use horizon_conversation::{LaneSummary, WhyAsk, WhySummary};
use horizon_core::Panel;
use horizon_core::agent_work::sync_why::{AgentQuestion, AgentWhy, agent_why_from_sources, plain_question_is_live};
use horizon_core::{BackgroundWork, PeriodicGate};

use super::catalog::PanelAttentionInfo;
use crate::app::HorizonApp;

/// The time between two document requests for one panel. The why and the plan change only when the person writes or
/// the agent writes a lane line, so a slow refresh is enough. Only a panel whose rows pass so fast that this refresh
/// can miss some gets its next request sooner, after [`AGENT_WHY_EARLY_INTERVAL`].
pub(super) const AGENT_WHY_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// The shortest time between two document requests for one panel.
const AGENT_WHY_EARLY_INTERVAL: Duration = Duration::from_secs(1);
/// The shortest time between two passes over the agent panels. A home plans its catalog on each frame. One pass
/// starts at most one request, because a request copies rows of the terminal on the thread that paints.
pub(super) const AGENT_WHY_PASS_INTERVAL: Duration = Duration::from_millis(250);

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
    logged: Option<Arc<LaneSummary>>,
    why: Option<AgentWhy>,
    fingerprint_with_question: u64,
    fingerprint_without_question: u64,
    request_gate: PeriodicGate,
}

impl AgentWhyCache {
    /// The value to publish for the panel, if it has one.
    pub(super) fn get(&self, local_id: &str) -> Option<&AgentWhy> {
        self.entries.get(local_id).and_then(|entry| entry.why.as_ref())
    }

    /// The newest message of the person in the session of the panel, short answers included.
    pub(super) fn newest_message(&self, local_id: &str) -> Option<&WhyAsk> {
        self.entries.get(local_id)?.source.as_deref()?.newest()
    }

    /// A hash of the value to publish for the panel, `0` when it has none.
    pub(super) fn fingerprint(&self, local_id: &str, include_question: bool) -> u64 {
        self.entries.get(local_id).map_or(0, |entry| {
            if include_question {
                entry.fingerprint_with_question
            } else {
                entry.fingerprint_without_question
            }
        })
    }

    fn request_due(&self, local_id: &str, now: Instant, every: Duration) -> bool {
        self.entries
            .get(local_id)
            .is_none_or(|entry| entry.request_gate.is_due(&self.work, now, every))
    }

    fn last_request(&self, local_id: &str) -> Option<Instant> {
        self.entries.get(local_id).and_then(|entry| entry.request_gate.last())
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

    #[cfg(test)]
    pub(super) fn observe_for_test(&mut self, local_id: &str, summary: Option<Arc<WhySummary>>) {
        self.observe(local_id, summary, None);
    }

    /// Converts the values of the panel again only when the document worker gave a new summary, or the session log has
    /// another lane.
    fn observe(&mut self, local_id: &str, summary: Option<Arc<WhySummary>>, logged: Option<&Arc<LaneSummary>>) {
        if let Some(entry) = self.entries.get_mut(local_id) {
            entry.apply(summary, logged);
        } else if summary.is_some() || logged.is_some() {
            let mut entry = AgentWhyEntry::default();
            entry.apply(summary, logged);
            self.entries.insert(local_id.to_owned(), entry);
        }
    }
}

impl AgentWhyEntry {
    fn apply(&mut self, summary: Option<Arc<WhySummary>>, logged: Option<&Arc<LaneSummary>>) {
        let same = match (&self.source, &summary) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if same && self.logged.as_ref() == logged {
            return;
        }
        self.why = agent_why_from_sources(summary.as_deref(), logged.map(Arc::as_ref));
        self.fingerprint_with_question = self.why.as_ref().map_or(0, |why| agent_why_fingerprint(why, true));
        self.fingerprint_without_question = self
            .why
            .as_ref()
            .filter(|why| !why.newest_ask.is_empty() || why.lane.is_some())
            .map_or(0, |why| agent_why_fingerprint(why, false));
        self.source = summary;
        self.logged = logged.cloned();
    }
}

fn agent_why_fingerprint(why: &AgentWhy, include_question: bool) -> u64 {
    let mut h = DefaultHasher::new();
    (&why.first_ask, &why.newest_ask, why.ask_count).hash(&mut h);
    if let Some(lane) = &why.lane {
        (&lane.slug, lane.state, &lane.title, &lane.next, &lane.waits, lane.stale).hash(&mut h);
        for step in &lane.steps {
            (&step.text, step.mark, &step.note).hash(&mut h);
        }
    }
    if include_question && let Some(question) = &why.question {
        (true, &question.id, &question.text).hash(&mut h);
    } else {
        false.hash(&mut h);
    }
    h.finish() | 1
}

/// Whether `panel` may publish or alert on a plain-text question right now, by [`plain_question_is_live`].
pub(super) fn panel_allows_plain_question(panel: &Panel, info: &PanelAttentionInfo) -> bool {
    let running = !panel.child_exited() && panel.terminal().is_some();
    plain_question_is_live(info.att, info.has_active_prompt(panel), running)
}

impl HorizonApp {
    /// The plain-text question that `panel` currently waits with, or `None` while the agent works,
    /// while a prompt is active, or when the program is not running.
    pub(in crate::app) fn published_plain_question(&self, panel: &Panel) -> Option<&AgentQuestion> {
        let info = self.catalog_attention(panel);
        panel_allows_plain_question(panel, &info)
            .then(|| self.sync.published.agent_why.get(&panel.local_id)?.question.as_ref())
            .flatten()
    }

    /// The `AgentWhy` to publish for `panel`, keeping `question` only while [`Self::published_plain_question`] allows it.
    pub(super) fn published_agent_why(&self, panel: &Panel) -> Option<AgentWhy> {
        let mut why = self.sync.published.agent_why.get(&panel.local_id)?.clone();
        if self.published_plain_question(panel).is_none() {
            why.question = None;
        }
        (!why.newest_ask.is_empty() || why.lane.is_some() || why.question.is_some()).then_some(why)
    }

    /// At most once in [`AGENT_WHY_PASS_INTERVAL`]: applies finished conversation documents of the agent panels,
    /// updates the cache of wire values, and asks for at most one new document. The panel with the oldest request goes
    /// first, so panels with much output do not keep the others waiting.
    pub(super) fn refresh_agent_why_for_sync(&mut self, now: Instant) {
        let cache = &mut self.sync.published.agent_why;
        if !cache.pass_gate.due(&cache.work, now, AGENT_WHY_PASS_INTERVAL) {
            return;
        }
        let mut oldest = None;
        for (index, panel) in self.board.panels.iter_mut().enumerate() {
            if panel.transient || !panel.visible || !panel.kind.is_agent() || self.sync.is_mirror_panel(panel.id) {
                continue;
            }
            let cache = &mut self.sync.published.agent_why;
            let logged = self.attention.logged_lane(&panel.local_id);
            if panel.kind.conversation_agent_kind().is_none() {
                cache.observe(&panel.local_id, None, logged);
                continue;
            }
            let _ = panel.conversation_mut().poll();
            cache.observe(&panel.local_id, panel.conversation().why_summary(), logged);
            if !panel.child_exited()
                && !panel.conversation_is_settled()
                && (cache.request_due(&panel.local_id, now, AGENT_WHY_REFRESH_INTERVAL)
                    || (cache.request_due(&panel.local_id, now, AGENT_WHY_EARLY_INTERVAL)
                        && panel.conversation_read_falls_behind()))
            {
                let request = (cache.last_request(&panel.local_id), index);
                oldest = Some(oldest.map_or(request, |other| request.min(other)));
            }
        }
        if let Some((_, index)) = oldest {
            let panel = &mut self.board.panels[index];
            panel.update_conversation_at(&self.conversation_worker, true, true, now);
            self.sync.published.agent_why.mark_requested(&panel.local_id, now);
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
    use horizon_conversation::BlockId;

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
        assert_eq!(cache.fingerprint("p", true), 0);
        let first = summary("Fix the build");
        cache.observe("p", Some(Arc::clone(&first)), None);
        let fingerprint = cache.fingerprint("p", true);
        assert_ne!(fingerprint, 0);
        assert_eq!(cache.fingerprint("p", false), fingerprint);
        assert_eq!(cache.get("p").map(|why| why.newest_ask.as_str()), Some("Fix the build"));

        cache.observe("p", Some(first), None);
        assert_eq!(cache.fingerprint("p", true), fingerprint);
        cache.observe("p", Some(summary("Fix the build")), None);
        assert_eq!(
            cache.fingerprint("p", true),
            fingerprint,
            "equal text keeps the fingerprint"
        );
        cache.observe("p", Some(summary("Ship it")), None);
        assert_ne!(cache.fingerprint("p", true), fingerprint);
        cache.observe("p", None, None);
        assert_eq!(cache.get("p"), None);
        assert_eq!(cache.fingerprint("p", true), 0);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_publishes_plain_question_only_after_the_turn_without_prompt_and_running() {
        use horizon_conversation::{LaneState, LaneSummary};
        use horizon_core::agent_work::sync_why::plain_question_id;
        use horizon_core::agent_work::{HookEvent, TurnLedger};
        use horizon_core::{PanelKind, PanelOptions};

        let (_tmp, mut app) = crate::app::test_support::test_app();
        let ws = app.board.create_workspace("Work");
        let pid = app
            .board
            .create_panel(
                PanelOptions {
                    name: Some("Agent".into()),
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "read -r _".into()],
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create panel");
        let local_id = app.board.panel(pid).expect("panel").local_id.clone();

        let t0 = Instant::now();
        app.refresh_agent_why_for_sync(t0);
        let question_text = "Should I merge #218?";
        let expected_id = plain_question_id("harbor", question_text);
        app.sync.published.agent_why.observe_for_test(
            &local_id,
            Some(Arc::new(WhySummary {
                asks: vec![WhyAsk {
                    block: BlockId(1),
                    text: "Check example/board".into(),
                    answers: None,
                }],
                asked: None,
                lane: Some(LaneSummary {
                    slug: "harbor".into(),
                    state: LaneState::NeedsYou,
                    title: Some("Harbor fix".into()),
                    steps: Vec::new(),
                    next: None,
                    waits: Some("your yes".into()),
                    question: Some(question_text.into()),
                    block: BlockId(2),
                    fresh: true,
                }),
            })),
        );

        let cat_q = |cat: horizon_core::sync::SyncNodeCatalog| {
            cat.panels[0]
                .summary
                .agent_why
                .as_ref()
                .and_then(|why| why.question.as_ref())
                .map(|q| (q.id.clone(), q.text.clone()))
        };
        let mut ledger = TurnLedger::default();
        let mut observe = |app: &mut HorizonApp, name: &str, turn: &str, tool: Option<&str>, at_ms: i64| {
            let background_tasks = (name == "Stop").then_some(u32::from(turn == "turn-1"));
            let event = HookEvent {
                session_id: "sess-1".into(),
                prompt_id: Some(turn.into()),
                hook_event_name: name.into(),
                tool_use_id: tool.map(Into::into),
                background_tasks,
                ..HookEvent::default()
            };
            ledger.apply(&event, at_ms);
            app.attention
                .board_mut_for_test()
                .observe_ledger(&local_id, &ledger, at_ms);
        };

        // Idle & running publishes the question; unchanged state keeps the catalog hash.
        let idle = app.next_sync_catalog_at(t0 + Duration::from_millis(1)).expect("idle");
        assert_eq!(cat_q(idle), Some((expected_id.clone(), question_text.into())));
        assert!(app.published_plain_question(&app.board.panels[0]).is_some());
        assert!(app.next_sync_catalog_at(t0 + Duration::from_millis(2)).is_none());

        // Working drops the question and changes the hash.
        observe(&mut app, "UserPromptSubmit", "turn-1", None, 1_000);
        let working = app
            .next_sync_catalog_at(t0 + Duration::from_millis(3))
            .expect("working");
        assert_eq!(cat_q(working), None);
        assert!(app.published_plain_question(&app.board.panels[0]).is_none());

        // The turn end restores the question and changes the hash, also while a task runs in the background.
        observe(&mut app, "Stop", "turn-1", None, 1_100);
        assert_eq!(app.attention.board().background_tasks(&local_id), 1);
        let ended = app.next_sync_catalog_at(t0 + Duration::from_millis(4)).expect("ended");
        assert_eq!(cat_q(ended), Some((expected_id.clone(), question_text.into())));

        // Active prompt drops the question and changes the hash.
        observe(&mut app, "UserPromptSubmit", "turn-2", None, 1_200);
        observe(&mut app, "PermissionRequest", "turn-2", Some("tool-1"), 1_300);
        let prompt = app.next_sync_catalog_at(t0 + Duration::from_millis(5)).expect("prompt");
        assert!(prompt.panels[0].active_prompt.is_some() && cat_q(prompt).is_none());

        // An end without background work (Done) restores it; the end of the program drops it and changes the hash.
        observe(&mut app, "Stop", "turn-2", None, 1_400);
        assert!(cat_q(app.next_sync_catalog_at(t0 + Duration::from_millis(6)).expect("back")).is_some());
        app.board.panels[0].write_input(b"\n");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.board.panels[0].child_exited() {
            assert!(Instant::now() < deadline, "child exits after newline");
            let _ = app.board.process_output();
            std::thread::yield_now();
        }
        let exited = app.next_sync_catalog_at(t0 + Duration::from_millis(7)).expect("exited");
        assert_eq!(cat_q(exited), None);
        assert!(app.published_plain_question(&app.board.panels[0]).is_none());
    }

    #[test]
    fn the_catalog_carries_the_plan_of_an_agent_without_a_reader_from_its_session_log() {
        use horizon_conversation::{LaneState, LaneStep, LaneSummary};
        use horizon_core::browser::BrowserPanelState;
        use horizon_core::{Panel, PanelContent, PanelId, PanelKind};

        let (_tmp, mut app) = crate::app::test_support::test_app();
        let ws = app.board.create_workspace("Work");
        let content = PanelContent::Browser(Box::new(BrowserPanelState::inert()));
        let mut panel = Panel::from_content(PanelId(701), ws, PanelKind::Pi, content);
        panel.local_id = "p-pi".into();
        app.board.panels.push(panel);
        let lane = LaneSummary {
            slug: "tide".into(),
            state: LaneState::Working,
            title: Some("Tide report".into()),
            steps: vec![LaneStep {
                text: "read".into(),
                mark: None,
                note: None,
            }],
            next: None,
            waits: None,
            question: None,
            block: BlockId(1),
            fresh: true,
        };
        let published = |app: &mut HorizonApp, at: Instant| {
            let catalog = app.next_sync_catalog_at(at)?;
            Some(catalog.panels[0].summary.agent_why.clone().and_then(|why| why.lane))
        };

        let t0 = Instant::now();
        assert_eq!(published(&mut app, t0), Some(None));
        app.attention.set_logged_lane_for_test("p-pi", Some(lane));
        let sent = published(&mut app, t0 + AGENT_WHY_PASS_INTERVAL)
            .flatten()
            .expect("lane");
        assert_eq!((sent.title.as_str(), sent.steps.len()), ("Tide report", 1));
        assert_eq!(published(&mut app, t0 + AGENT_WHY_PASS_INTERVAL * 2), None, "no change");
        app.attention.set_logged_lane_for_test("p-pi", None);
        assert_eq!(published(&mut app, t0 + AGENT_WHY_PASS_INTERVAL * 3), Some(None));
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

    /// Prints 15 finished tool calls of 4 rows for each line of input, and then the number of the part.
    #[cfg(unix)]
    const PACED_TURN: &str = "stty -echo\n\
         printf '\\342\\235\\257 Fix the tide-pool build\\r\\n\\r\\n'\n\
         printf '\\342\\227\\217 [lane tide] working | title: Fix the build | plan: read; fix; test\\r\\n\\r\\n'\n\
         part=0\n\
         while read -r _; do\n\
         call=0\n\
         while [ $call -lt 15 ]; do\n\
         printf '\\342\\227\\217 Bash(echo station)\\r\\n  \\342\\216\\277  nominal\\r\\n\\r\\n\\r\\n'\n\
         call=$((call + 1))\n\
         done\n\
         part=$((part + 1))\n\
         printf \"part $part.\\r\\n\\r\\n\"\n\
         done\n";

    #[cfg(unix)]
    fn wait_for_screen(app: &mut HorizonApp, local_id: &str, text: &str) {
        let start = Instant::now();
        loop {
            let _ = app.board.process_output();
            let panel = app.board.panels.iter().find(|panel| panel.local_id == local_id);
            let terminal = panel.and_then(horizon_core::Panel::terminal).expect("terminal");
            if terminal.last_lines_text(4).contains(text) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "no {text:?} on the screen");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// One pass for each second of the clock, and 60 rows in each of these seconds.
    #[cfg(unix)]
    #[test]
    fn the_catalog_keeps_the_why_of_a_wide_panel_when_60_rows_pass_in_each_second() {
        let (_temp, mut app, local_id) = app_with_mock_agent(PACED_TURN);
        app.board.panels[0].resize_immediately(40, 500, 8, 16);
        wait_for_screen(&mut app, &local_id, "test");
        let mut now = refresh_until(&mut app, &local_id, |why| why.lane.is_some());
        for part in 1..=30 {
            app.board.panels[0].write_input(b"\n");
            wait_for_screen(&mut app, &local_id, &format!("part {part}."));
            now += Duration::from_secs(1);
            app.refresh_agent_why_for_sync(now);
        }

        let start = Instant::now();
        while !app.board.panels[0].conversation_is_settled() {
            assert!(start.elapsed() < Duration::from_secs(15), "the last read ends");
            now += AGENT_WHY_REFRESH_INTERVAL;
            app.refresh_agent_why_for_sync(now);
            std::thread::sleep(Duration::from_millis(10));
        }
        app.refresh_agent_why_for_sync(now + AGENT_WHY_PASS_INTERVAL);
        let why = app
            .sync
            .published
            .agent_why
            .get(&local_id)
            .expect("the why of the turn");
        assert_eq!((why.newest_ask.as_str(), why.ask_count), ("Fix the tide-pool build", 1));
        assert_eq!(why.lane.as_ref().map(|lane| lane.title.as_str()), Some("Fix the build"));
    }

    #[cfg(unix)]
    #[test]
    fn panels_with_much_output_share_the_requests_of_a_home_and_an_idle_panel_keeps_its_turn() {
        use horizon_core::{PanelKind, PanelOptions};

        let (_temp, mut app, first) = app_with_mock_agent(PACED_TURN);
        let command = app.board.panels[0].launch_command.clone();
        let workspace = app.board.panels[0].workspace_id;
        for _ in 0..8 {
            let options = PanelOptions {
                name: Some("Agent".into()),
                kind: PanelKind::Claude,
                command: command.clone(),
                ..PanelOptions::default()
            };
            app.board.create_panel(options, workspace).expect("create panel");
        }
        let ids: Vec<String> = app.board.panels.iter().map(|panel| panel.local_id.clone()).collect();
        assert_eq!(ids[0], first);
        for (index, id) in ids.iter().enumerate() {
            app.board.panels[index].resize_immediately(40, 500, 8, 16);
            wait_for_screen(&mut app, id, "test");
        }

        let requested = |app: &HorizonApp, at: Instant| -> Vec<usize> {
            let cache = &app.sync.published.agent_why;
            (0..ids.len())
                .filter(|&index| cache.last_request(&ids[index]) == Some(at))
                .collect()
        };
        let quiet = ids.len() - 1;
        let mut now = Instant::now();
        let mut reads = vec![0usize; ids.len()];
        for second in 0..10 {
            for _ in 0..4 {
                app.refresh_agent_why_for_sync(now);
                let read = requested(&app, now);
                assert!(read.len() <= 1, "one read in one frame: {read:?}");
                for index in read {
                    reads[index] += 1;
                }
                now += AGENT_WHY_PASS_INTERVAL;
            }
            for (index, id) in ids.iter().enumerate().take(quiet) {
                app.board.panels[index].write_input(b"\n");
                wait_for_screen(&mut app, id, &format!("part {}.", second + 1));
            }
        }
        assert_eq!(reads[quiet], 1, "a panel without output is read one time: {reads:?}");
        let busy = &reads[..quiet];
        let (least, most) = (busy.iter().min().copied(), busy.iter().max().copied());
        assert!(
            least >= Some(4) && most <= Some(5),
            "each busy panel gets its share: {reads:?}"
        );
    }

    /// Counts the reads in 8 seconds after `event`. The agent draws its footer again in each second.
    #[cfg(unix)]
    fn early_reads_after(event: impl Fn(&mut HorizonApp), line: &[u8]) -> usize {
        let (_temp, mut app, local_id) = app_with_mock_agent(
            "stty -echo\n\
             row=0\n\
             while [ $row -lt 200 ]; do row=$((row + 1)); printf \"row $row\\r\\n\"; done\n\
             part=0\n\
             printf 'ready'\n\
             while read -r what; do\n\
             case $what in\n\
             clear) printf '\\033[3J';;\n\
             alternate) printf '\\033[?1049h\\033[H';;\n\
             esac\n\
             part=$((part + 1))\n\
             printf \"\\033[2A\\033[2K\\r\\nWorking\\033[K\\r\\n\\033[2Kpart $part.\"\n\
             done\n",
        );
        app.board.panels[0].resize_immediately(40, 500, 8, 16);
        wait_for_screen(&mut app, &local_id, "ready");
        let mut now = Instant::now();
        app.refresh_agent_why_for_sync(now);
        assert_eq!(app.sync.published.agent_why.last_request(&local_id), Some(now));
        event(&mut app);
        let mut reads = 0;
        for part in 1..=8 {
            app.board.panels[0].write_input(if part == 1 { line } else { b"\n" });
            wait_for_screen(&mut app, &local_id, &format!("part {part}."));
            now += AGENT_WHY_EARLY_INTERVAL;
            app.refresh_agent_why_for_sync(now);
            reads += usize::from(app.sync.published.agent_why.last_request(&local_id) == Some(now));
        }
        reads
    }

    #[cfg(unix)]
    #[test]
    fn a_redrawn_footer_and_the_alternate_screen_start_no_early_read_and_a_clear_or_a_resize_starts_one() {
        assert_eq!(early_reads_after(|_| {}, b"\n"), 0, "footer");
        assert_eq!(early_reads_after(|_| {}, b"alternate\n"), 0, "alternate screen");
        assert_eq!(early_reads_after(|_| {}, b"clear\n"), 1, "clear");
        let narrower = |app: &mut HorizonApp| {
            app.board.panels[0].resize_immediately(40, 300, 8, 16);
        };
        assert_eq!(early_reads_after(narrower, b"\n"), 1, "resize");
    }

    #[test]
    fn a_request_is_due_again_only_after_the_interval() {
        let mut cache = AgentWhyCache::default();
        let now = Instant::now();
        assert!(cache.request_due("p", now, AGENT_WHY_REFRESH_INTERVAL));
        cache.mark_requested("p", now);
        assert!(!cache.request_due("p", now + AGENT_WHY_REFRESH_INTERVAL / 2, AGENT_WHY_REFRESH_INTERVAL));
        assert!(cache.request_due("p", now + AGENT_WHY_REFRESH_INTERVAL, AGENT_WHY_REFRESH_INTERVAL));
    }
}
