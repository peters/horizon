//! Plain-text agent question stamping and collection for away-device push alerts.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hash;

use horizon_core::Panel;
use horizon_core::agent_work::sync_why::{
    AgentQuestion, AgentWhy, plain_question_prompt_id, plain_question_prompt_id_is_valid,
};
use horizon_core::push_alerts::{PlainQuestion, PromptInput, PromptKindLabel, plain_question_asks_hash};

use crate::app::HorizonApp;

impl HorizonApp {
    fn live_plain_question_for_alert<'a>(&'a self, panel: &Panel) -> Option<(&'a AgentWhy, &'a AgentQuestion)> {
        let why = self.sync.published.agent_why.get(&panel.local_id)?;
        if why.question.is_none() || why.lane.as_ref().is_some_and(|lane| lane.stale) {
            return None;
        }
        let question = self.published_plain_question(panel)?;
        plain_question_prompt_id_is_valid(&question.id, &panel.local_id).then_some((why, question))
    }

    pub(super) fn hash_plain_question_alert_stamp(&self, panel: &Panel, hasher: &mut DefaultHasher) {
        let Some((why, question)) = self.live_plain_question_for_alert(panel) else {
            return;
        };
        (
            1u8,
            &panel.local_id,
            &question.id,
            &question.text,
            self.newest_message_for_alert(panel),
        )
            .hash(hasher);
        match lane_title(why) {
            Some(title) => (true, title).hash(hasher),
            None => (false, &panel.title, &panel.terminal_title).hash(hasher),
        }
        let ws_name = self
            .board
            .panel_workspace_id(panel.id)
            .and_then(|ws| self.board.workspace(ws))
            .map(|ws| ws.name.as_str());
        ws_name.hash(hasher);
    }

    pub(super) fn collect_plain_question_alert(&self, panel: &Panel) -> Option<PromptInput> {
        let (_, question) = self.live_plain_question_for_alert(panel)?;
        let prompt_id = plain_question_prompt_id(&question.id, &panel.local_id)?;
        let (panel_label, workspace_label) = self.alert_labels(panel);
        let (line, message) = self.newest_message_for_alert(panel);
        Some(PromptInput {
            prompt_id,
            panel_id: panel.local_id.clone(),
            panel_label,
            workspace_label,
            kind: PromptKindLabel::Question,
            question: Some(PlainQuestion {
                id: question.id.clone(),
                text: question.text.clone(),
                asks: plain_question_asks_hash(line, message),
            }),
        })
    }

    /// The lane title or the panel label, and the workspace name.
    pub(super) fn alert_labels(&self, panel: &Panel) -> (String, Option<String>) {
        let why = self.sync.published.agent_why.get(&panel.local_id);
        let panel_label = why
            .and_then(|why| lane_title(why))
            .map_or_else(|| self.sidebar_panel_label(panel, &panel.title), str::to_owned);
        let workspace_label = self
            .board
            .panel_workspace_id(panel.id)
            .and_then(|ws| self.board.workspace(ws))
            .map(|ws| ws.name.clone());
        (panel_label, workspace_label)
    }

    /// The line and the text of the newest message. Each message of the person changes it, also a short answer in a
    /// long session. `AgentWhy` cannot tell this: `newest_ask` skips short answers and `ask_count` stops at a limit.
    fn newest_message_for_alert(&self, panel: &Panel) -> (u64, &str) {
        self.sync
            .published
            .agent_why
            .newest_message(&panel.local_id)
            .map_or((0, ""), |message| (message.block.0, message.text.as_str()))
    }
}

fn lane_title(why: &AgentWhy) -> Option<&str> {
    why.lane
        .as_ref()
        .map(|lane| lane.title.as_str())
        .filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use horizon_conversation::{BlockId, LaneState, LaneSummary, WHY_MAX_ASKS, WhyAsk, WhySummary};
    use horizon_core::agent_work::sync_why::{plain_question_id, plain_question_prompt_id};
    use horizon_core::agent_work::{HookEvent, TurnLedger};
    use horizon_core::push_alerts::{PromptKindLabel, plain_question_asks_hash};
    use horizon_core::{PanelId, PanelKind, PanelOptions};

    use super::HorizonApp;

    fn why_q(title: Option<&str>, text: &str, fresh: bool) -> Arc<WhySummary> {
        Arc::new(WhySummary {
            asks: vec![WhyAsk {
                block: BlockId(1),
                text: "Check example/board".into(),
                answers: None,
            }],
            asked: None,
            lane: Some(LaneSummary {
                slug: "board".into(),
                state: LaneState::NeedsYou,
                title: title.map(str::to_owned),
                steps: Vec::new(),
                next: None,
                waits: Some("your yes".into()),
                question: Some(text.into()),
                block: BlockId(2),
                fresh,
            }),
        })
    }

    #[cfg(unix)]
    fn agent_panel(app: &mut HorizonApp) -> (PanelId, String) {
        let ws = app.board.create_workspace("example/board");
        let pid = app
            .board
            .create_panel(
                PanelOptions {
                    name: Some("Board agent".into()),
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "read -r _".into()],
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create panel");
        (pid, app.board.panel(pid).expect("panel").local_id.clone())
    }

    #[cfg(unix)]
    #[test]
    fn a_short_answer_in_a_long_session_counts_as_a_new_message() {
        let (_tmp, mut app) = crate::app::test_support::test_app();
        let (_, local_id) = agent_panel(&mut app);
        // As many messages as a summary keeps. The newest ones are short answers at these lines.
        let observe = |app: &mut HorizonApp, answers: &[u64]| {
            let mut summary = Arc::unwrap_or_clone(why_q(Some("Fix"), "Merge #99?", true));
            let short = answers.iter().map(|&line| WhyAsk {
                block: BlockId(line),
                text: "yes".into(),
                answers: Some("Merge #99?".into()),
            });
            let tasks = std::iter::repeat_n(summary.asks[0].clone(), WHY_MAX_ASKS - answers.len());
            summary.asks = short.chain(tasks).collect();
            let cache = &mut app.sync.published.agent_why;
            cache.observe_for_test(&local_id, Some(Arc::new(summary)));
            let published = cache.get(&local_id).cloned();
            let question = app.collect_push_alert_prompts().remove(0).question.expect("question");
            (published, question.asks, app.push_alert_prompt_stamp())
        };

        let first = observe(&mut app, &[100]);
        assert_eq!(observe(&mut app, &[100]), first, "no new message");
        let second = observe(&mut app, &[200, 100]);
        assert_eq!(second.0, first.0, "the published value cannot tell the new answer");
        assert_ne!(second.1, first.1);
        assert_ne!(second.2, first.2);
    }

    #[cfg(unix)]
    #[test]
    fn collect_push_alert_prompts_handles_plain_questions_precedence_filters_and_stamp() {
        let (_tmp, mut app) = crate::app::test_support::test_app();
        let (pid, local_id) = agent_panel(&mut app);

        app.sync
            .published
            .agent_why
            .observe_for_test(&local_id, Some(why_q(Some("Fix example/board"), "Merge #7?", true)));
        let prompts = app.collect_push_alert_prompts();
        let qid = plain_question_id("board", "Merge #7?");
        assert_eq!(prompts.len(), 1);
        assert_eq!(
            prompts[0].prompt_id,
            plain_question_prompt_id(&qid, &local_id).expect("id")
        );
        assert_eq!(
            (prompts[0].panel_label.as_str(), prompts[0].workspace_label.as_deref()),
            ("Fix example/board", Some("example/board"))
        );
        let q = prompts[0].question.as_ref().expect("plain question");
        assert_eq!(
            (q.id.as_str(), q.text.as_str(), q.asks),
            (
                qid.as_str(),
                "Merge #7?",
                plain_question_asks_hash(1, "Check example/board")
            )
        );

        let stamp_a = app.push_alert_prompt_stamp();
        assert_eq!(app.push_alert_prompt_stamp(), stamp_a);
        app.sync
            .published
            .agent_why
            .observe_for_test(&local_id, Some(why_q(None, "Merge #8?", true)));
        assert_ne!(app.push_alert_prompt_stamp(), stamp_a);
        assert_eq!(app.collect_push_alert_prompts()[0].panel_label, "Board agent");

        app.sync
            .published
            .agent_why
            .observe_for_test(&local_id, Some(why_q(Some("Old"), "Merge #8?", false)));
        assert!(app.collect_push_alert_prompts().is_empty(), "stale lane gives none");

        app.sync
            .published
            .agent_why
            .observe_for_test(&local_id, Some(why_q(Some("Fix"), "Merge #9?", true)));
        let mut ledger = TurnLedger::default();
        let mut observe = |app: &mut HorizonApp, name: &str, at_ms: i64| {
            let ev = HookEvent {
                session_id: "sess-1".into(),
                prompt_id: Some("turn-1".into()),
                hook_event_name: name.into(),
                tool_use_id: (name == "PermissionRequest").then(|| "tool-1".into()),
                ..HookEvent::default()
            };
            ledger.apply(&ev, at_ms);
            app.attention
                .board_mut_for_test()
                .observe_ledger(&local_id, &ledger, at_ms);
        };
        observe(&mut app, "UserPromptSubmit", 1_000);
        assert!(app.collect_push_alert_prompts().is_empty(), "working agent gives none");

        observe(&mut app, "PermissionRequest", 1_100);
        let perm = app.collect_push_alert_prompts();
        assert_eq!(
            (perm.len(), perm[0].kind, &perm[0].question),
            (1, PromptKindLabel::Permission, &None)
        );

        observe(&mut app, "Stop", 1_200);
        assert!(app.collect_push_alert_prompts()[0].question.is_some());

        app.sync
            .origins
            .insert(pid, ("other-home".into(), "Other".into(), true));
        assert!(app.collect_push_alert_prompts().is_empty(), "mirror panel gives none");
        app.sync.origins.remove(&pid);

        app.board.panels[0].write_input(b"\n");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.board.panels[0].child_exited() {
            assert!(Instant::now() < deadline, "child exits");
            let _ = app.board.process_output();
            std::thread::yield_now();
        }
        assert!(app.collect_push_alert_prompts().is_empty(), "ended program gives none");
    }
}
