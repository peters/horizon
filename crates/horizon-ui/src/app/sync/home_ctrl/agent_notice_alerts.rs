//! Messages that an agent chose to send to the person, for the away-device push alerts.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use horizon_core::Panel;
use horizon_core::agent_work::AgentNotice;
use horizon_core::push_alerts::AgentNoticeInput;
use horizon_core::sync::SyncHomeService;

use crate::app::HorizonApp;
use crate::app::sync::SyncController;

impl SyncController {
    /// The home that sends the messages of the local agents, while this Horizon is a home.
    pub(in crate::app) fn home_for_notices(&self) -> Option<&Arc<Mutex<SyncHomeService>>> {
        self.home_service.as_ref()
    }

    #[cfg(test)]
    pub(in crate::app) fn set_test_mirror(&mut self, panel: horizon_core::PanelId) {
        self.origins.insert(panel, ("other-home".into(), "Other".into(), true));
    }
}

impl HorizonApp {
    /// The messages of the local agent panels: from the tool of the agent program and from `notify_person`. An agent
    /// whose program ended after its message still counts.
    fn local_agent_notices(&self) -> impl Iterator<Item = (&Panel, &AgentNotice)> {
        self.board
            .panels
            .iter()
            .filter(|panel| panel.kind.is_agent() && !self.sync.is_mirror_panel(panel.id))
            .flat_map(|panel| {
                let read = self.attention.agent_notices(&panel.local_id).unwrap_or_default();
                let sent = self.notify_claim.message(panel);
                read.iter().chain(sent).map(move |notice| (panel, notice))
            })
    }

    /// `0` while no agent has a message.
    pub(in crate::app) fn agent_notice_stamp(&self) -> u64 {
        let mut notices = self.local_agent_notices().peekable();
        if notices.peek().is_none() {
            return 0;
        }
        let mut hasher = DefaultHasher::new();
        for (panel, notice) in notices {
            panel.local_id.hash(&mut hasher);
            notice.call.hash(&mut hasher);
        }
        hasher.finish().max(1)
    }

    pub(in crate::app) fn collect_agent_notices(&self) -> Vec<AgentNoticeInput> {
        self.local_agent_notices()
            .map(|(panel, notice)| {
                let (panel_label, workspace_label) = self.alert_labels(panel);
                AgentNoticeInput {
                    call_id: notice.call.clone(),
                    panel_id: panel.local_id.clone(),
                    panel_label,
                    workspace_label,
                    text: notice.text.clone(),
                    sent_at: notice.sent_at,
                }
            })
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use horizon_core::agent_work::AgentNotice;
    use horizon_core::{PanelKind, PanelOptions};

    #[test]
    fn notices_of_local_agents_get_labels_and_a_stable_stamp_and_mirrors_give_none() {
        let (_tmp, mut app) = crate::app::test_support::test_app();
        let ws = app.board.create_workspace("example/board");
        let options = PanelOptions {
            name: Some("Board agent".into()),
            kind: PanelKind::Claude,
            command: Some("/bin/sh".into()),
            args: vec!["-c".into(), "read -r _".into()],
            ..PanelOptions::default()
        };
        let pid = app.board.create_panel(options, ws).expect("create panel");
        let local_id = app.board.panel(pid).expect("panel").local_id.clone();
        assert_eq!((app.agent_notice_stamp(), app.collect_agent_notices().len()), (0, 0));

        let notice = |call: &str| AgentNotice {
            call: call.into(),
            text: "Approve the login".into(),
            sent_at: 1_000,
        };
        let publish = |app: &mut crate::app::HorizonApp, sent: Vec<AgentNotice>| {
            app.attention
                .set_agent_notices(HashMap::from([(local_id.clone(), Arc::new(sent))]));
            app.agent_notice_stamp()
        };
        let first = publish(&mut app, vec![notice("t1")]);
        assert_ne!(first, 0);
        assert_eq!(app.agent_notice_stamp(), first);
        let inputs = app.collect_agent_notices();
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            (inputs[0].call_id.as_str(), inputs[0].text.as_str(), inputs[0].sent_at),
            ("t1", "Approve the login", 1_000)
        );
        assert_eq!(
            (&inputs[0].panel_id, inputs[0].panel_label.as_str()),
            (&local_id, "Board agent")
        );
        assert_eq!(inputs[0].workspace_label.as_deref(), Some("example/board"));
        assert_ne!(publish(&mut app, vec![notice("t1"), notice("t2")]), first);

        app.sync.set_test_mirror(pid);
        assert_eq!((app.agent_notice_stamp(), app.collect_agent_notices().len()), (0, 0));
    }
}
