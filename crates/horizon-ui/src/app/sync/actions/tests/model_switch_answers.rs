use std::time::{Duration, Instant};

use horizon_core::PanelKind;
use horizon_core::sync::{AgentSettingsFile, SwitchStep, SyncInputOutcome, SyncPanelKind, plan_model_switch};

use super::super::model_switch::ModelSwitchJob;
use super::model_switch_guards::{IDLE_CLAUDE_SCREEN, add_capturing_home_panel, claude_catalog};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

/// The same model and level come again while the older answers are on the screen, in either order.
#[test]
fn sync_remote_model_switch_waits_for_a_new_answer_to_each_command() {
    let model = "Set model to Sonnet 5.5 and saved\r\n";
    let effort = "Set effort level to high (saved)\r\n";
    for older in [[model, effort].concat(), [effort, model].concat()] {
        let (tmp, mut app) = test_app();
        let (claude_id, _, _, _) = add_capturing_home_panel(&mut app, PanelKind::Claude, IDLE_CLAUDE_SCREEN);
        let feed = |app: &HorizonApp, lines: &str| {
            let terminal = app.board.panel(claude_id).expect("panel").terminal().expect("terminal");
            terminal.feed_static_bytes(lines.as_bytes());
        };
        let saved = AgentSettingsFile::new(tmp.path().join("claude-settings.json"), &["model"])
            .capture()
            .expect("capture");
        let plan = plan_model_switch(SyncPanelKind::Claude, Some(&claude_catalog()), "sonnet", "high").expect("plan");
        let confirmations = plan
            .steps
            .into_iter()
            .filter(|step| matches!(step, SwitchStep::Confirm(_)));
        app.sync.model_switches = vec![ModelSwitchJob::ready_for_test(
            claude_id,
            saved,
            confirmations.collect(),
        )];
        let t0 = Instant::now();

        feed(&app, &older);
        for (answer, steps_after) in [(model, 1), (effort, 0)] {
            let deadline = Instant::now() + Duration::from_millis(100);
            while Instant::now() < deadline {
                app.step_model_switches(t0);
                std::thread::sleep(Duration::from_millis(10));
            }
            let waiting: Vec<_> = app
                .sync
                .model_switches
                .iter()
                .map(ModelSwitchJob::steps_after_answer)
                .collect();
            assert_eq!(
                waiting,
                [Some(steps_after)],
                "an older answer must not count: {older:?}"
            );
            feed(&app, answer);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut finished = Vec::new();
        while finished.is_empty() && Instant::now() < deadline {
            finished = app.step_model_switches(t0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            finished,
            vec![("away-1".to_owned(), 1, SyncInputOutcome::Delivered, String::new())],
            "older answers: {older:?}"
        );
    }
}
