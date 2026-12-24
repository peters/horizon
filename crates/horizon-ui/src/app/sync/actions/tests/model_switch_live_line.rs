//! A remote model change types only when the live input line of the agent is empty (SYNC-195).

use std::time::{Duration, Instant};

use horizon_core::sync::{SyncInputOutcome, SyncMirrorHandle};
use horizon_core::{ModelSwitchRefusal, PanelId, PanelKind};

use super::model_switch::{action, codex_catalog};
use super::model_switch_guards::{
    CODEX_IDLE_FIXTURE, CapturedWrites, add_capturing_home_panel, decode_codex_idle, decode_fixture, feed_and_wait,
    take_writes, wait_for_panel_conversation,
};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

const CODEX_DRAFT_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex-draft.txt");
const COMMAND: &[u8] = b"\x15/model gpt-test --reasoning=high";
const DEVICE: &str = "away-1";
const SEQ: u64 = 71;

struct CodexHome {
    app: HorizonApp,
    panel_id: PanelId,
    local_id: String,
    writes: CapturedWrites,
    _handle: SyncMirrorHandle,
    _tmp: tempfile::TempDir,
}

impl CodexHome {
    /// A home whose last background read of the conversation saw `screen`.
    fn that_read(screen: &[u8], line_has_text: bool) -> Self {
        let (tmp, mut app) = test_app();
        app.sync.test_agent_catalogs = vec![codex_catalog()];
        let (panel_id, local_id, writes, handle) =
            add_capturing_home_panel(&mut app, PanelKind::Codex, &decode_codex_idle());
        wait_for_panel_conversation(&mut app, panel_id, "idle codex", |c| c.current().is_some());
        feed_and_wait(&mut app, panel_id, screen, "the stored input line", |c| {
            c.current().is_some() && c.input_field().is_non_empty() == line_has_text
        });
        Self {
            app,
            panel_id,
            local_id,
            writes,
            _handle: handle,
            _tmp: tmp,
        }
    }

    /// Change the live screen without a new background read.
    fn show(&self, screen: &[u8]) {
        self.app
            .board
            .panel(self.panel_id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .feed_static_bytes(screen);
    }

    fn stored_line_has_text(&self) -> bool {
        self.app
            .board
            .panel(self.panel_id)
            .expect("panel")
            .conversation()
            .input_field()
            .is_non_empty()
    }

    fn start(&mut self, input_seq: u64) -> Option<(SyncInputOutcome, String)> {
        self.app
            .start_model_switch(DEVICE, input_seq, &action(&self.local_id, "gpt-test", "high"))
    }

    /// Step the change until it types or ends. Gives the typed bytes and the result.
    fn step_until_typed_or_ended(&mut self) -> (Vec<u8>, Option<(SyncInputOutcome, String)>) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while Instant::now() < give_up {
            let ended = self.app.step_model_switches(Instant::now()).pop();
            let typed = take_writes(&self.writes);
            if ended.is_some() || !typed.is_empty() {
                return (typed, ended.map(|(_, _, outcome, detail)| (outcome, detail)));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the change neither typed nor ended");
    }
}

fn draft_screen() -> Vec<u8> {
    decode_fixture(CODEX_DRAFT_FIXTURE)
}

fn refusal(reason: ModelSwitchRefusal) -> (SyncInputOutcome, String) {
    (SyncInputOutcome::Refused, reason.message().to_owned())
}

#[test]
fn sync_remote_model_switch_never_erases_a_draft_that_the_stored_line_does_not_show() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);
    home.show(&draft_screen());
    assert!(!home.stored_line_has_text(), "the stored line must be the old one");

    let (typed, ended) = match home.start(SEQ) {
        Some(result) => (take_writes(&home.writes), Some(result)),
        None => home.step_until_typed_or_ended(),
    };

    assert_eq!(String::from_utf8_lossy(&typed), "", "Ctrl-U removes the draft");
    assert_eq!(ended, Some(refusal(ModelSwitchRefusal::TerminalInputNotEmpty)));
}

#[test]
fn sync_remote_model_switch_goes_out_when_only_the_stored_line_shows_text() {
    let mut home = CodexHome::that_read(&draft_screen(), true);
    home.show(&decode_codex_idle());
    assert!(home.stored_line_has_text(), "the stored line must be the old one");

    assert_eq!(home.start(SEQ), None, "the live line is empty");
    let (typed, ended) = home.step_until_typed_or_ended();

    assert_eq!(ended, None);
    assert_eq!(typed, COMMAND);
}

#[test]
fn sync_remote_model_switch_waits_for_a_line_that_empties_within_the_limit() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);
    home.show(&draft_screen());

    assert_eq!(home.start(SEQ), None);
    let from = Instant::now();
    while from.elapsed() < Duration::from_millis(400) {
        assert_eq!(home.app.step_model_switches(from + from.elapsed()), Vec::new());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        take_writes(&home.writes).is_empty(),
        "nothing goes out while the line has text"
    );
    home.show(&decode_codex_idle());

    let (typed, ended) = home.step_until_typed_or_ended();
    assert_eq!((typed.as_slice(), ended), (COMMAND, None));
}

#[test]
fn sync_remote_model_switch_reads_again_when_the_screen_changed_after_the_read() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(home.start(SEQ), None);
    let from = Instant::now();
    assert_eq!(home.app.step_model_switches(from), Vec::new());
    std::thread::sleep(Duration::from_millis(300));
    home.show(&draft_screen());

    // The answer of the worker says "empty" and is there. The draft came after it.
    assert_eq!(home.app.step_model_switches(from), Vec::new());
    assert!(
        take_writes(&home.writes).is_empty(),
        "an old answer must not let the command out"
    );

    let (typed, ended) = home.step_until_typed_or_ended();
    assert_eq!(typed, b"");
    assert_eq!(ended, Some(refusal(ModelSwitchRefusal::TerminalInputNotEmpty)));
}

#[test]
fn sync_remote_model_switch_takes_one_change_per_panel_while_the_line_is_read() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);

    assert_eq!(home.start(SEQ), None);
    assert_eq!(home.app.step_model_switches(Instant::now()), Vec::new());
    assert_eq!(home.start(SEQ + 1), Some(refusal(ModelSwitchRefusal::SwitchInFlight)));
    assert_eq!(home.app.sync.model_switches.len(), 1);

    let (typed, ended) = home.step_until_typed_or_ended();
    assert_eq!((typed.as_slice(), ended), (COMMAND, None), "one command, typed once");
}

#[test]
fn sync_remote_model_switch_refuses_an_agent_that_started_to_work_after_the_stored_read() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);
    home.show(&decode_fixture(CODEX_IDLE_FIXTURE));

    assert_eq!(home.start(SEQ), None);
    let (typed, ended) = home.step_until_typed_or_ended();
    assert_eq!(typed, b"");
    assert_eq!(ended, Some(refusal(ModelSwitchRefusal::AgentBusy)));
}

#[test]
fn sync_remote_model_switch_ends_without_a_key_when_stop_or_close_comes_during_the_read() {
    let mut home = CodexHome::that_read(&decode_codex_idle(), false);
    home.show(&draft_screen());
    let now = Instant::now();

    assert_eq!(home.start(SEQ), None);
    assert_eq!(home.app.step_model_switches(now), Vec::new());
    home.app.cancel_model_switch_for_panel(home.panel_id, now);
    assert!(home.app.sync.model_switches.is_empty());

    assert_eq!(home.start(SEQ + 1), None);
    assert_eq!(home.app.step_model_switches(now), Vec::new());
    home.app.board.close_panel(home.panel_id);
    let (typed, ended) = home.step_until_typed_or_ended();
    assert_eq!(typed, b"");
    assert_eq!(ended.map(|(outcome, _)| outcome), Some(SyncInputOutcome::TargetMissing));
}
