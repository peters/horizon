//! The home puts the saved agent settings back only after a key of the change went to the agent (SYNC-70).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_core::sync::{AgentSettingsFile, SavedSettings, SwitchStep, SyncInputOutcome};
use horizon_core::{AgentStatus, PanelId, PanelKind};

use super::super::model_switch::ModelSwitchJob;
use super::model_switch_guards::{
    CapturedWrites, IDLE_CLAUDE_SCREEN, add_capturing_home_panel, take_writes, wait_for_panel_conversation,
};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

const BEFORE: &str = "{\"model\": \"opus\"}";
/// A person saved this default in another window after the home read the file.
const SAVED_BY_A_PERSON: &str = "{\"model\": \"haiku\"}";

struct Change {
    app: HorizonApp,
    panel_id: PanelId,
    writes: CapturedWrites,
    path: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Change {
    /// A change that read the settings and has `steps` left. The file changed after the read.
    fn with(steps: Vec<SwitchStep>) -> Self {
        let (tmp, mut app) = test_app();
        let (panel_id, _, writes, _handle) = add_capturing_home_panel(&mut app, PanelKind::Claude, IDLE_CLAUDE_SCREEN);
        wait_for_panel_conversation(&mut app, panel_id, "idle claude", |c| c.current().is_some());
        let path = tmp.path().join("settings.json");
        std::fs::write(&path, BEFORE).expect("write settings");
        let saved: SavedSettings = AgentSettingsFile::new(path.clone(), &["model"])
            .capture()
            .expect("capture");
        std::fs::write(&path, SAVED_BY_A_PERSON).expect("another program saves");
        app.sync.model_switches = vec![ModelSwitchJob::ready_for_test(panel_id, saved, steps)];
        Self {
            app,
            panel_id,
            writes,
            path,
            _tmp: tmp,
        }
    }

    fn agent_works(&mut self) {
        self.app
            .board
            .panel_mut(self.panel_id)
            .expect("panel")
            .set_agent_status(AgentStatus::Working);
    }

    fn end(&mut self, now: Instant) -> SyncInputOutcome {
        let give_up = Instant::now() + Duration::from_secs(10);
        while Instant::now() < give_up {
            if let Some((_, _, outcome, _)) = self.app.step_model_switches(now).pop() {
                return outcome;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the change did not end");
    }

    fn settings(&self) -> String {
        std::fs::read_to_string(&self.path).expect("read settings")
    }
}

fn command() -> SwitchStep {
    SwitchStep::Send(b"/model sonnet".to_vec())
}

#[test]
fn sync_remote_model_switch_leaves_the_settings_alone_when_the_agent_received_nothing() {
    let mut busy = Change::with(vec![command()]);
    busy.agent_works();
    assert_eq!(busy.end(Instant::now()), SyncInputOutcome::Refused);
    assert_eq!(take_writes(&busy.writes), b"");
    assert_eq!(busy.settings(), SAVED_BY_A_PERSON, "the agent works");

    let mut closed = Change::with(vec![command()]);
    closed.app.board.close_panel(closed.panel_id);
    assert_eq!(closed.end(Instant::now()), SyncInputOutcome::TargetMissing);
    assert_eq!(closed.settings(), SAVED_BY_A_PERSON, "the panel closed");

    let mut stopped = Change::with(vec![command()]);
    let now = Instant::now();
    stopped.app.cancel_model_switch_for_panel(stopped.panel_id, now);
    let give_up = now + Duration::from_secs(10);
    while !stopped.app.sync.model_switches.is_empty() && Instant::now() < give_up {
        stopped.app.step_model_switches(now);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stopped.app.sync.model_switches.is_empty());
    assert_eq!(stopped.settings(), SAVED_BY_A_PERSON, "a person stopped the agent");
}

#[test]
fn sync_remote_model_switch_puts_the_settings_back_after_the_first_key() {
    let mut change = Change::with(vec![
        command(),
        SwitchStep::Pause(Duration::from_secs(1)),
        SwitchStep::Send(b"\r".to_vec()),
    ]);
    let now = Instant::now();
    assert_eq!(change.app.step_model_switches(now), Vec::new());
    assert_eq!(take_writes(&change.writes), b"/model sonnet");

    change.agent_works();
    assert_eq!(change.end(now + Duration::from_secs(2)), SyncInputOutcome::Refused);
    assert_eq!(take_writes(&change.writes), b"");
    let settings: serde_json::Value = serde_json::from_str(&change.settings()).expect("settings");
    assert_eq!(settings["model"], "opus");
}
