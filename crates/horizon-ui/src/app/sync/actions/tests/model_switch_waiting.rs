//! A model change that waits until the agent is done (SYNC-194).

use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncAgentModelWait, SyncAgentModelWaitState as WaitState, SyncInputOutcome, SyncMirrorHandle, SyncPublisher,
    SyncPublisherConfig, SyncSetAgentModelAction, SyncSetAgentModelWait,
};
use horizon_core::{ModelSwitchRefusal, PanelId, PanelKind};

use super::model_switch::{action, codex_catalog};
use super::model_switch_guards::{
    CODEX_IDLE_FIXTURE, CapturedWrites, add_capturing_home_panel, decode_codex_idle, decode_fixture, take_writes,
    wait_for_panel_conversation,
};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

const CODEX_DRAFT_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex-draft.txt");
const CODEX_PERMISSION_FIXTURE: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/codex-perm-command-open.txt");
const COMMAND_HIGH: &str = "\x15/model gpt-test --reasoning=high";
const COMMAND_LOW: &str = "\x15/model gpt-test --reasoning=low";
const WORKING_ROW: &str = "• Working (4s • esc to interrupt)\n";
/// Longer than the quiet time of an agent that is done.
const DONE_FOR_SURE: Duration = Duration::from_secs(3);
/// Longer than the pause between two tries.
const NEXT_TRY: Duration = Duration::from_secs(13);

type Answer = (SyncInputOutcome, String);

fn waiting() -> Answer {
    (SyncInputOutcome::Waiting, String::new())
}

fn delivered() -> Answer {
    (SyncInputOutcome::Delivered, String::new())
}

fn refused(reason: ModelSwitchRefusal) -> Answer {
    (SyncInputOutcome::Refused, reason.message().to_owned())
}

fn working_screen() -> Vec<u8> {
    decode_fixture(CODEX_IDLE_FIXTURE)
}

/// An idle agent that confirmed the change to `effort` on its last row.
fn changed_screen(effort: &str) -> Vec<u8> {
    decode_fixture(&CODEX_IDLE_FIXTURE.replace(
        WORKING_ROW,
        &format!("• Model changed to gpt-test {effort} for this session only\n"),
    ))
}

fn publisher() -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(
        "ws://127.0.0.1:1",
        "tok-0123456789abcdef0123456789abcdef",
        "home-dev",
        "home-1",
        "Home",
    );
    cfg.poll_interval = Duration::from_millis(5);
    SyncPublisher::start(cfg).expect("publisher")
}

struct Agent {
    id: PanelId,
    local_id: String,
    writes: CapturedWrites,
    handle: SyncMirrorHandle,
}

struct Home {
    app: HorizonApp,
    agent: Agent,
    /// How far the clock of the home is ahead of the real clock.
    ahead: Duration,
    _tmp: tempfile::TempDir,
}

impl Home {
    /// A home with a publisher whose hub is away, and with one agent that shows `screen`.
    fn with_agent(screen: &[u8]) -> Self {
        let (tmp, mut app) = test_app();
        app.sync.test_agent_catalogs = vec![codex_catalog()];
        app.sync.pub_sub.0 = Some(publisher());
        let agent = add_agent(&mut app, screen);
        Self {
            app,
            agent,
            ahead: Duration::ZERO,
            _tmp: tmp,
        }
    }

    fn choose(&mut self, effort: &str, wait: SyncSetAgentModelWait) -> Option<Answer> {
        let local_id = self.agent.local_id.clone();
        self.send(&SyncSetAgentModelAction {
            wait: wait as i32,
            ..action(&local_id, "gpt-test", effort)
        })
    }

    fn keep_current(&mut self) -> Option<Answer> {
        let local_id = self.agent.local_id.clone();
        self.send(&SyncSetAgentModelAction {
            wait: SyncSetAgentModelWait::KeepCurrent as i32,
            ..action(&local_id, "", "")
        })
    }

    fn send(&mut self, action: &SyncSetAgentModelAction) -> Option<Answer> {
        self.app.start_model_switch("away-1", 5, action)
    }

    /// A person stops the agent.
    fn stop(&mut self) {
        let now = Instant::now() + self.ahead;
        self.app.cancel_model_switch_for_panel(self.agent.id, now);
    }

    fn is_trying(&self) -> bool {
        self.app.sync.has_active_model_switch(self.agent.id)
    }

    /// The agent is done, but its input line has a text of a person. The first try runs and typed nothing.
    fn first_try_at_a_text(&mut self) {
        self.show(&decode_fixture(CODEX_DRAFT_FIXTURE));
        self.step(Duration::ZERO);
        self.step(DONE_FOR_SURE);
        self.step_until("the first try", |home| home.is_trying());
    }

    /// The agent draws `screen`, and the home reads it.
    fn show(&mut self, screen: &[u8]) {
        show(&mut self.app, &self.agent, screen);
    }

    fn step(&mut self, forward: Duration) {
        self.ahead += forward;
        self.app.advance_model_changes(None, Instant::now() + self.ahead);
    }

    /// Give the home `time` in small steps. The workers get real time to answer.
    fn pass(&mut self, time: Duration) {
        for _ in 0..time.as_millis() / 250 {
            self.step(Duration::from_millis(250));
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// Step in real time until `is_there`.
    fn step_until(&mut self, label: &str, mut is_there: impl FnMut(&mut Self) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !is_there(self) {
            assert!(
                Instant::now() < give_up,
                "timed out waiting for {label}: {:?}",
                self.published()
            );
            self.step(Duration::ZERO);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Step until the open input of the away device has its answer.
    fn answer(&mut self) -> Answer {
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < give_up, "timed out waiting for the answer");
            self.ahead += Duration::from_millis(50);
            let answers = self.app.step_model_switches(Instant::now() + self.ahead);
            if let Some((_, _, outcome, detail)) = answers.into_iter().next() {
                return (outcome, detail);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Draw `screen` on the terminal only: the home did not read it yet.
    fn draw_unread(&self, screen: &[u8]) {
        let panel = self.app.board.panel(self.agent.id);
        let terminal = panel.and_then(|panel| panel.terminal()).expect("terminal");
        terminal.feed_static_bytes(screen);
    }

    fn typed_next(&mut self) -> String {
        let mut typed = Vec::new();
        self.step_until("the next key", |home| {
            typed = take_writes(&home.agent.writes);
            !typed.is_empty()
        });
        String::from_utf8(typed).expect("utf-8")
    }

    fn typed(&self) -> String {
        String::from_utf8(take_writes(&self.agent.writes)).expect("utf-8")
    }

    fn published(&self) -> Option<SyncAgentModelWait> {
        self.app.sync.model_waits.published(self.agent.id)
    }

    fn state(&self) -> Option<WaitState> {
        self.published().map(|wait| wait.state())
    }

    /// Let the agent take the command of the change to `effort` and confirm it.
    fn complete(&mut self, command: &str, effort: &str) {
        assert_eq!(self.typed_next(), command);
        assert_eq!(self.state(), Some(WaitState::Changing));
        self.step(Duration::from_secs(2));
        assert_eq!(self.typed_next(), "\r");
        self.show(&changed_screen(effort));
        self.step_until("the end of the change", |home| {
            home.state() != Some(WaitState::Changing)
        });
        assert_eq!(self.state(), Some(WaitState::Done));
    }
}

fn add_agent(app: &mut HorizonApp, screen: &[u8]) -> Agent {
    let (id, local_id, writes, handle) = add_capturing_home_panel(app, PanelKind::Codex, screen);
    wait_for_panel_conversation(app, id, "the first screen", |c| c.current().is_some());
    Agent {
        id,
        local_id,
        writes,
        handle,
    }
}

/// Draw `screen` and wait until the conversation of the home is a read of it.
fn show(app: &mut HorizonApp, agent: &Agent, screen: &[u8]) {
    let before = app
        .board
        .panel(agent.id)
        .and_then(|panel| panel.conversation().current());
    let terminal = app
        .board
        .panel(agent.id)
        .and_then(|panel| panel.terminal())
        .expect("terminal");
    terminal.feed_static_bytes(screen);
    wait_for_panel_conversation(app, agent.id, "the next screen", |c| match (c.current(), &before) {
        (Some(now), Some(before)) => !std::sync::Arc::ptr_eq(&now, before),
        (now, _) => now.is_some(),
    });
}

#[test]
fn model_change_waits_for_a_working_agent_and_goes_out_when_it_is_done() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let published = home.published().expect("a change that waits");
    assert_eq!(
        (published.model_id.as_str(), published.effort.as_str()),
        ("gpt-test", "high")
    );
    assert_eq!(published.state(), WaitState::Waiting);

    home.pass(Duration::from_secs(60));
    assert_eq!(home.typed(), "", "the agent works");
    assert_eq!(home.published(), Some(published.clone()));

    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_HIGH, "high");
    assert_eq!(home.published().expect("done").change_id, published.change_id);

    // The model in use says it all after the first turn with the new model.
    home.pass(DONE_FOR_SURE);
    assert_eq!(home.state(), Some(WaitState::Done));
    home.show(&working_screen());
    home.step(Duration::ZERO);
    home.show(&changed_screen("high"));
    home.step(Duration::ZERO);
    assert_eq!(home.state(), Some(WaitState::Done), "each device shows the end");
    home.pass(Duration::from_secs(10));
    assert_eq!(home.published(), None);
    assert_eq!(home.typed(), "", "one change types one command");
}

#[test]
fn model_change_that_is_done_goes_away_when_the_agent_names_the_new_model() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_HIGH, "high");

    home.pass(Duration::from_secs(5));
    assert_eq!(home.state(), Some(WaitState::Done), "each device shows the end");
    home.pass(Duration::from_secs(10));
    assert_eq!(
        home.published(),
        None,
        "a turn that the home did not see is not necessary"
    );
}

#[test]
fn model_change_waits_when_its_job_finds_an_agent_at_work() {
    let mut home = Home::with_agent(&decode_codex_idle());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), None);
    home.draw_unread(&working_screen());
    assert_eq!(home.answer(), waiting());
    assert_eq!(home.state(), Some(WaitState::Waiting));
    assert_eq!(home.typed(), "", "the agent works");

    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_HIGH, "high");
}

#[test]
fn model_change_for_now_does_not_wait_when_its_job_finds_an_agent_at_work() {
    let mut home = Home::with_agent(&decode_codex_idle());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::Now), None);
    home.draw_unread(&working_screen());
    assert_eq!(home.answer().0, SyncInputOutcome::Refused);
    assert_eq!(home.published(), None);
    assert_eq!(home.typed(), "");
}

#[test]
fn model_change_of_an_idle_agent_is_refused_at_a_text_in_the_input_line() {
    let mut home = Home::with_agent(&decode_fixture(CODEX_DRAFT_FIXTURE));
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), None);
    assert_eq!(home.answer(), refused(ModelSwitchRefusal::TerminalInputNotEmpty));
    assert_eq!(home.published(), None);
    assert_eq!(home.typed(), "", "Ctrl-U removes the text");
}

#[test]
fn model_change_that_waits_types_nothing_in_a_short_pause_or_at_an_open_card() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    for _ in 0..3 {
        home.show(&decode_codex_idle());
        home.pass(Duration::from_millis(1_500));
        home.show(&working_screen());
        home.pass(Duration::from_secs(1));
    }
    assert_eq!(home.typed(), "", "a pause between two tool calls");

    home.show(&decode_fixture(CODEX_PERMISSION_FIXTURE));
    home.pass(Duration::from_secs(30));
    assert_eq!(home.typed(), "", "the agent asks for a permission");
    assert_eq!(home.state(), Some(WaitState::Waiting));
}

#[test]
fn model_change_that_waits_reads_the_live_screen_of_an_agent_that_seems_idle() {
    let mut home = Home::with_agent(&decode_codex_idle());
    let terminal = home.app.board.panel(home.agent.id).and_then(|panel| panel.terminal());
    terminal
        .expect("terminal")
        .feed_static_bytes("\x1b[40;1H\u{280b} Working (4s \u{2022} esc to interrupt)".as_bytes());

    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.pass(Duration::from_secs(10));
    assert_eq!(home.typed(), "");
}

#[test]
fn model_change_of_an_idle_agent_goes_out_at_once() {
    let mut home = Home::with_agent(&decode_codex_idle());
    assert_eq!(
        home.choose("high", SyncSetAgentModelWait::WhenDone),
        None,
        "the answer comes with the end"
    );
    assert_eq!(home.published(), None);
    assert_eq!(home.typed_next(), COMMAND_HIGH);
}

#[test]
fn model_change_for_now_refuses_a_working_agent_and_leaves_the_change_that_waits() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let before = home.published();
    assert_eq!(
        home.choose("low", SyncSetAgentModelWait::Now),
        Some(refused(ModelSwitchRefusal::AgentBusy))
    );
    assert_eq!(home.published(), before);

    home.show(&decode_codex_idle());
    assert_eq!(home.choose("low", SyncSetAgentModelWait::Now), None);
    assert_eq!(home.published(), None, "the newest choice is the only one");
    assert_eq!(home.typed_next(), COMMAND_LOW);
}

#[test]
fn model_change_that_waits_is_replaced_by_the_newest_choice() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let first = home.published().expect("first").change_id;
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let second = home.published().expect("second");
    assert_eq!(second.effort, "low");
    assert!(second.change_id > first);

    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_LOW, "low");
    home.pass(NEXT_TRY);
    assert_eq!(home.typed(), "", "the first choice never goes out");
}

#[test]
fn model_change_that_waits_ends_when_a_person_keeps_the_model_in_use() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.keep_current(), Some(delivered()), "nothing waits");
    assert_eq!(home.published(), None);

    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    assert_eq!(home.keep_current(), Some(delivered()));
    assert_eq!(home.state(), Some(WaitState::Kept));

    // The choice of the model in use says the same, also in the short time before the command goes out.
    home.show(&changed_screen("low"));
    home.step(Duration::ZERO);
    home.show(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&changed_screen("low"));
    home.step(Duration::ZERO);
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(delivered()));
    assert_eq!(home.state(), Some(WaitState::Kept));

    home.pass(NEXT_TRY);
    assert_eq!(home.typed(), "");
}

#[test]
fn model_change_cannot_be_kept_back_after_its_command_started() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.step_until("the start", |home| home.state() == Some(WaitState::Changing));

    assert_eq!(home.keep_current(), Some(refused(ModelSwitchRefusal::SwitchInFlight)));
    home.complete(COMMAND_HIGH, "high");
    assert_eq!(
        home.keep_current().map(|(outcome, _)| outcome),
        Some(SyncInputOutcome::Refused)
    );
    assert_eq!(home.state(), Some(WaitState::Done));
}

#[test]
fn model_change_refuses_the_choice_of_the_model_in_use_after_its_command_started() {
    let mut home = Home::with_agent(&working_screen());
    home.show(&changed_screen("low"));
    home.step(Duration::ZERO);
    home.show(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(delivered()));
    assert_eq!(home.state(), Some(WaitState::Kept), "the agent uses this model");

    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&changed_screen("low"));
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.step_until("the start", |home| home.state() == Some(WaitState::Changing));

    // The keys are on their way, so the home must not say that the agent keeps this model.
    let in_flight = Some(refused(ModelSwitchRefusal::SwitchInFlight));
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), in_flight);
    assert_eq!(home.choose("low", SyncSetAgentModelWait::Now), in_flight);
    assert_eq!(home.state(), Some(WaitState::Changing));
    home.complete(COMMAND_HIGH, "high");
    assert_eq!(home.typed(), "", "the refused choice types nothing");
}

#[test]
fn model_change_that_waits_needs_the_hold_of_the_away_input() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.app.sync.pub_sub.0 = None;
    home.show(&decode_codex_idle());
    home.pass(Duration::from_secs(30));
    assert_eq!(home.typed(), "", "nothing holds the input of away devices back");
    assert_eq!(home.state(), Some(WaitState::Waiting));

    home.app.sync.pub_sub.0 = Some(publisher());
    assert_eq!(home.typed_next(), COMMAND_HIGH);

    // The hold ends between the command and its Enter.
    home.app.sync.pub_sub.0 = None;
    home.pass(NEXT_TRY);
    assert_eq!(home.typed(), "", "no Enter without the hold");
    let failed = home.published().expect("failed");
    assert_eq!(failed.state(), WaitState::Failed);
    assert_eq!(failed.detail, "model change write was blocked");
}

#[test]
fn model_change_that_waits_tries_again_after_a_text_in_the_input_line() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let before = home.published();
    home.first_try_at_a_text();
    for _ in 0..20 {
        assert_eq!(home.published(), before, "a try that types nothing is not a change");
        home.pass(Duration::from_millis(250));
    }
    assert!(!home.is_trying(), "the text of the person stops the try");
    assert_eq!(home.typed(), "", "Ctrl-U removes the text");

    home.show(&decode_codex_idle());
    home.step(NEXT_TRY);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_HIGH, "high");
}

#[test]
fn model_change_can_be_kept_back_until_its_first_key() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.first_try_at_a_text();
    assert_eq!(home.keep_current(), Some(delivered()));
    assert_eq!(home.state(), Some(WaitState::Kept));
    assert!(!home.is_trying());

    home.show(&decode_codex_idle());
    home.pass(NEXT_TRY);
    assert_eq!(home.typed(), "");
    assert_eq!(home.state(), Some(WaitState::Kept));
}

#[test]
fn model_change_that_waits_is_replaced_during_a_try_that_typed_nothing() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.first_try_at_a_text();
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_LOW, "low");
}

#[test]
fn model_change_that_waits_stays_after_a_stop_before_its_first_key() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.first_try_at_a_text();
    home.stop();
    assert_eq!(home.state(), Some(WaitState::Waiting));
    assert!(!home.is_trying());

    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_HIGH, "high");
}

#[test]
fn model_change_of_an_idle_agent_waits_after_a_stop_before_its_first_key() {
    let mut home = Home::with_agent(&decode_codex_idle());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), None);
    home.stop();
    assert_eq!(home.state(), Some(WaitState::Waiting));
    assert!(!home.is_trying());
}

#[test]
fn model_change_that_waits_fails_one_time_when_the_agent_does_not_confirm() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    assert_eq!(home.typed_next(), COMMAND_HIGH);
    home.step(Duration::from_secs(2));
    assert_eq!(home.typed_next(), "\r");

    home.pass(Duration::from_secs(60));
    let failed = home.published().expect("failed");
    assert_eq!(failed.state(), WaitState::Failed);
    assert_eq!(failed.detail, "the agent did not confirm the change");
    assert_eq!(home.typed(), "", "the same command is not typed again");
    assert_eq!(home.keep_current(), Some(delivered()));
    assert_eq!(home.published(), Some(failed), "the failure stays visible");
}

#[test]
fn model_change_that_waits_ends_with_its_agent_or_its_panel() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.agent.handle.set_exited(true);
    let _ = home.app.board.process_output();
    home.step(Duration::ZERO);
    let failed = home.published().expect("failed");
    assert_eq!(failed.state(), WaitState::Failed);
    assert_eq!(failed.detail, ModelSwitchRefusal::AgentExited.message());
    assert_eq!(
        home.choose("high", SyncSetAgentModelWait::WhenDone),
        Some(refused(ModelSwitchRefusal::AgentExited))
    );

    home.app.board.close_panel(home.agent.id);
    home.step(Duration::ZERO);
    assert_eq!(home.published(), None);
    assert_eq!(home.typed(), "");
}

#[test]
fn model_change_that_the_agent_does_not_have_is_refused_at_once() {
    let mut home = Home::with_agent(&working_screen());
    let local_id = home.agent.local_id.clone();
    for (model, effort, reason) in [
        ("gpt-other", "high", ModelSwitchRefusal::UnknownModel),
        ("gpt-test", "ultra", ModelSwitchRefusal::UnknownEffort),
    ] {
        let unknown = SyncSetAgentModelAction {
            wait: SyncSetAgentModelWait::WhenDone as i32,
            ..action(&local_id, model, effort)
        };
        assert_eq!(home.send(&unknown), Some(refused(reason)));
        assert_eq!(home.published(), None);
    }
}

#[test]
fn model_change_that_waits_stays_after_a_stop_and_a_try_ends_with_it() {
    let mut home = Home::with_agent(&working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    home.stop();
    assert_eq!(home.state(), Some(WaitState::Waiting), "a stopped agent is done too");

    home.show(&decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    assert_eq!(home.typed_next(), COMMAND_HIGH);
    home.stop();
    home.pass(NEXT_TRY);
    assert_eq!(home.typed(), "", "no Enter after the stop");
    assert_eq!(home.state(), Some(WaitState::Failed));
}

#[test]
fn model_changes_that_wait_for_two_agents_go_out_one_after_the_other() {
    let mut home = Home::with_agent(&working_screen());
    let other = add_agent(&mut home.app, &working_screen());
    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    let first = std::mem::replace(&mut home.agent, other);
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(waiting()));

    // The first agent is done and takes its command. The other one is done before the confirmation.
    show(&mut home.app, &first, &decode_codex_idle());
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.step_until("the first command", |_| !take_writes(&first.writes).is_empty());
    home.show(&decode_codex_idle());
    home.pass(Duration::from_secs(4));
    assert_eq!(home.typed(), "", "one change at a time");
    assert_eq!(home.state(), Some(WaitState::Waiting));

    show(&mut home.app, &first, &changed_screen("high"));
    home.step(Duration::ZERO);
    home.step(DONE_FOR_SURE);
    home.complete(COMMAND_LOW, "low");
    let first_wait = home.app.sync.model_waits.published(first.id).expect("the first change");
    assert_eq!(first_wait.state(), WaitState::Done);
}

#[test]
fn model_change_that_waits_is_published_one_time_per_state() {
    let mut home = Home::with_agent(&working_screen());
    home.app.sync.pub_sub.0 = None;
    let now = Instant::now();
    let local_id = home.agent.local_id.clone();
    let next = |home: &mut Home| {
        let catalog = home.app.next_sync_catalog_at(now)?;
        let panel = catalog.panels.iter().find(|panel| panel.summary.panel_id == local_id);
        Some(
            panel
                .expect("panel")
                .summary
                .agent_model_wait
                .as_ref()
                .map(SyncAgentModelWait::state),
        )
    };
    assert_eq!(next(&mut home), Some(None));
    assert_eq!(next(&mut home), None);

    assert_eq!(home.choose("high", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    assert_eq!(next(&mut home), Some(Some(WaitState::Waiting)));
    assert_eq!(next(&mut home), None, "a steady state publishes nothing");
    assert_eq!(home.choose("low", SyncSetAgentModelWait::WhenDone), Some(waiting()));
    assert_eq!(next(&mut home), Some(Some(WaitState::Waiting)), "another change");
    assert_eq!(home.keep_current(), Some(delivered()));
    assert_eq!(next(&mut home), Some(Some(WaitState::Kept)));
    assert_eq!(next(&mut home), None);
}
