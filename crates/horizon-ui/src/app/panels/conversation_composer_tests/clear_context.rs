//! **Clear context** from the click to the terminal (CONV-335). The draft stays in each case.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AgentInputField, AssetRef, ComposerAction, ComposerAttachment};
use horizon_core::{
    ClearContextEnd, ClearContextRefusal, ClearContextUnsent, ModelSwitchRefusal, Panel, PanelAgentState, PanelContent,
    PanelId, PanelKind, Terminal, TerminalSpawnOptions,
};

use super::stop_recovery::{
    empty_claude_screen, permission_claude_screen, restored_fixture_bytes, working_claude_screen,
};
use super::{app_with_flag, click_at, find_text_rect, frame, key_press};
use crate::app::HorizonApp;
use crate::conversation_composer::ComposerWidgetState;

mod away;

fn recording_program(tmp: &tempfile::TempDir) -> TerminalSpawnOptions {
    let script = "stty -echo -icanon -icrnl; cat < /dev/tty > typed-input & \
         for _ in $(seq 6000); do if [ -f next-screen ]; then mv next-screen shown-screen; cat shown-screen; fi; \
         sleep 0.01; done";
    TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: Some(tmp.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 2_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: true,
    }
}

const DRAFT: &str = "Keep this tide note.";
const COMMAND: &[u8] = b"\x1b[200~/clear\x1b[201~";
/// The key that takes the command out of the line again.
const TAKE_BACK: &[u8] = b"\x15";
const WAITS_FOR_HOOK: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-358-clear-waits-for-hook.txt");
const LEFT_IN_FIELD: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-358-clear-left-in-field.txt");
/// The terminal text of the program that this test never sees as a draft.
const TERMINAL_TEXT: &str = "Unsent in the terminal";
const HANG_LIMIT: Duration = Duration::from_secs(30);

fn command_list() -> Vec<u8> {
    let screen =
        include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-358-clear-menu-100-columns.txt");
    restored_fixture_bytes(screen)
}

fn screen_with_line(text: &str) -> Vec<u8> {
    let screen = std::str::from_utf8(empty_claude_screen()).expect("text");
    screen.replace("❯\u{00A0}", &format!("❯\u{00A0}{text}")).into_bytes()
}

fn picture() -> ComposerAttachment {
    ComposerAttachment {
        asset: AssetRef::new("/home/demo/harbour.png"),
        name: "harbour.png".into(),
        byte_size: 1024,
        is_image: true,
        upload_percent: None,
    }
}

fn put_draft(composer: &mut ComposerWidgetState) {
    composer.draft.set_text(DRAFT).expect("draft");
    composer.draft.attachments.push(picture());
}

fn assert_draft(composer: &ComposerWidgetState) {
    assert_eq!(composer.draft.text, DRAFT);
    assert_eq!(composer.draft.attachments, vec![picture()]);
}

fn select_model() -> ComposerAction {
    ComposerAction::SelectModel {
        model_id: "claude-sonnet-5-5".into(),
        effort: "medium".into(),
    }
}

struct Desk {
    tmp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    panel_id: PanelId,
    /// The part of the input that a test already took.
    taken: usize,
}

impl Desk {
    /// A desktop with an agent in a real PTY. Its program shows each screen of [`Self::show`] and records its input.
    fn new(kind: PanelKind) -> Self {
        let (tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        app.sync.test_agent_catalogs = vec![super::model_switch_gate::claude_catalog("")];
        let terminal = Terminal::spawn(recording_program(&tmp)).expect("spawn PTY");
        let workspace = app.board.create_workspace("tide-pool");
        let panel_id = PanelId(1);
        let mut panel = Panel::from_content(panel_id, workspace, kind, PanelContent::Terminal(terminal));
        panel.layout.position = [40.0, 40.0];
        panel.layout.size = [900.0, 560.0];
        app.board.panels.push(panel);
        app.board
            .workspace_mut(workspace)
            .expect("workspace")
            .add_panel(panel_id);
        app.board.focus(panel_id);
        let mut desk = Self {
            tmp,
            ctx,
            app,
            panel_id,
            taken: 0,
        };
        desk.show(empty_claude_screen(), "plan mode on");
        let until = Instant::now() + HANG_LIMIT;
        while !desk
            .app
            .panel_render_caches
            .conversation_composers
            .contains_key(&panel_id)
            || (kind == PanelKind::Claude && !desk.waits_for_input())
        {
            assert!(Instant::now() < until, "the first read");
            let _ = desk.paint();
            std::thread::sleep(Duration::from_millis(5));
        }
        put_draft(desk.composer_mut());
        desk
    }

    fn waits_for_input(&self) -> bool {
        self.app.live_panel_agent_state(self.panel_id, Instant::now()) == Some(PanelAgentState::WaitingForInput)
            && self.app.board.panel(self.panel_id).is_some_and(|panel| {
                panel.conversation().current().is_some()
                    && *panel.conversation().input_field() == AgentInputField::Empty
            })
    }

    fn terminal(&self) -> &Terminal {
        let panel = self.app.board.panel(self.panel_id).expect("panel");
        panel.terminal().expect("terminal")
    }

    /// Let the program paint `screen`, and wait until the terminal shows `text`.
    fn show(&self, screen: &[u8], text: &str) {
        let written = self.tmp.path().join("written-screen");
        std::fs::write(&written, screen).expect("write screen");
        std::fs::rename(&written, self.tmp.path().join("next-screen")).expect("show screen");
        let until = Instant::now() + HANG_LIMIT;
        while !self.terminal().last_lines_text(40).contains(text) {
            assert!(Instant::now() < until, "the terminal never showed {text:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What the program got since the last call. An input takes a moment from the terminal to the file.
    fn take_input(&mut self) -> Vec<u8> {
        std::thread::sleep(Duration::from_millis(50));
        let input = std::fs::read(self.tmp.path().join("typed-input")).unwrap_or_default();
        let new = input[self.taken..].to_vec();
        self.taken = input.len();
        new
    }

    fn assert_no_input(&mut self, when: &str) {
        let input = self.take_input();
        assert!(input.is_empty(), "{when}: {:?}", String::from_utf8_lossy(&input));
    }

    fn composer(&self) -> &ComposerWidgetState {
        &self.app.panel_render_caches.conversation_composers[&self.panel_id]
    }

    fn composer_mut(&mut self) -> &mut ComposerWidgetState {
        let composers = &mut self.app.panel_render_caches.conversation_composers;
        composers.get_mut(&self.panel_id).expect("composer")
    }

    fn paint(&mut self) -> egui::FullOutput {
        frame(&self.ctx, &mut self.app, Vec::new())
    }

    /// Click the button and then **Clear context** in its card.
    fn clear_by_click(&mut self) {
        let _ = self.paint();
        let button = self.composer().clear_card_screen().button.expect("the button");
        let _ = click_at(&self.ctx, &mut self.app, button.center());
        let _ = self.paint();
        self.assert_no_input("the card asks first");
        // This panel started without its hooks, so the card does not promise the old messages.
        let shown = self.paint();
        assert!(find_text_rect(&shown, "The messages also disappear here.").is_some());
        let clear = self.composer().clear_card_screen().clear.expect("the card");
        let _ = click_at(&self.ctx, &mut self.app, clear.center());
    }

    /// An action from an older paint, which saw `painted`.
    fn act(&mut self, action: ComposerAction, painted: PanelAgentState) {
        self.app
            .execute_composer_actions(&self.ctx, self.panel_id, vec![action], painted);
    }

    fn clear_late(&mut self) {
        self.act(ComposerAction::ClearContext, PanelAgentState::WaitingForInput);
    }

    /// Paint until the terminal got `bytes` or the time is over.
    fn paint_until_typed(&mut self, bytes: &[u8]) {
        let until = Instant::now() + HANG_LIMIT;
        let mut typed = Vec::new();
        while typed != bytes {
            assert!(
                Instant::now() < until,
                "{:?}: {typed:?}",
                self.composer().submit_error()
            );
            let _ = self.paint();
            typed.extend(self.take_input());
        }
    }

    fn paint_until_state(&mut self, state: PanelAgentState) {
        let until = Instant::now() + HANG_LIMIT;
        while self.app.live_panel_agent_state(self.panel_id, Instant::now()) != Some(state) {
            assert!(Instant::now() < until, "the agent never was {state:?}");
            let _ = self.paint();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn shows_status(&self, text: &str) -> bool {
        let panel = self.app.board.panel(self.panel_id).expect("panel");
        let document = panel.conversation().current();
        horizon_core::active_status_text(document.as_deref()).is_some_and(|status| status.contains(text))
    }

    fn paint_until_ended(&mut self) {
        let until = Instant::now() + HANG_LIMIT;
        while self.app.is_clearing_context(self.panel_id) {
            assert!(Instant::now() < until, "the clear never ended");
            let _ = self.paint();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!self.composer().clear_running());
    }

    /// Nothing was typed, the reason shows, and the draft is there.
    fn assert_refused(&mut self, reason: ClearContextRefusal) {
        self.paint_until_ended();
        assert_eq!(self.composer().submit_error(), Some(reason.message()));
        self.assert_no_input(reason.message());
        assert_draft(self.composer());
    }
}

#[test]
fn clear_context_types_the_command_one_time_and_the_draft_stays() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_by_click();
    assert!(desk.app.is_clearing_context(desk.panel_id));
    desk.paint_until_typed(COMMAND);
    assert_draft(desk.composer());

    desk.show(&command_list(), "/clear");
    desk.paint_until_typed(b"\r");
    desk.paint_until_ended();
    assert_eq!(desk.composer().submit_error(), None);
    assert_draft(desk.composer());

    // The command is not the message of a person, so a later Stop has nothing to put back.
    assert!(!desk.app.stop_prompt_recoveries.contains_key(&desk.panel_id));
    desk.show(empty_claude_screen(), "Previous reply");
    for _ in 0..20 {
        let _ = desk.paint();
        std::thread::sleep(Duration::from_millis(5));
    }
    desk.assert_no_input("nothing goes out again");
    assert_draft(desk.composer());
}

#[test]
fn clear_context_from_an_older_paint_is_refused_when_the_agent_does_not_wait() {
    for (screen, text, reason) in [
        (
            working_claude_screen(),
            "esc to interrupt",
            ModelSwitchRefusal::AgentBusy,
        ),
        (
            permission_claude_screen(),
            "Esc to cancel",
            ModelSwitchRefusal::PermissionOpen,
        ),
    ] {
        let mut desk = Desk::new(PanelKind::Claude);
        desk.show(screen, text);
        desk.clear_late();
        desk.assert_refused(ClearContextRefusal::NotWaiting(reason));
    }
}

#[test]
fn clear_context_is_refused_for_each_known_state_that_is_not_waiting() {
    let mut desk = Desk::new(PanelKind::Claude);
    for (painted, reason) in [
        (PanelAgentState::Working, ModelSwitchRefusal::AgentBusy),
        (PanelAgentState::Starting, ModelSwitchRefusal::AgentStarting),
        (PanelAgentState::Exited, ModelSwitchRefusal::AgentExited),
    ] {
        desk.act(ComposerAction::ClearContext, painted);
        assert!(!desk.app.is_clearing_context(desk.panel_id), "{painted:?}");
        let message = ClearContextRefusal::NotWaiting(reason).message();
        assert_eq!(desk.composer().submit_error(), Some(message));
        desk.assert_no_input("nothing goes out");
        assert_draft(desk.composer());
    }
}

#[test]
fn clear_context_never_joins_a_text_in_the_terminal() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.show(&screen_with_line(TERMINAL_TEXT), TERMINAL_TEXT);
    desk.clear_late();
    desk.assert_refused(ClearContextRefusal::NotWaiting(
        ModelSwitchRefusal::TerminalInputNotEmpty,
    ));
}

#[test]
fn clear_context_waits_for_no_message_or_model_change_and_starts_nothing() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.composer_mut().draft = horizon_conversation::ComposerDraft::new();
    let _ = frame(
        &desk.ctx,
        &mut desk.app,
        vec![Event::Text("Read the tide table".into())],
    );
    let _ = frame(&desk.ctx, &mut desk.app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = desk.take_input();
    assert!(desk.app.delayed_composer_writes.has_pending_for_panel(desk.panel_id));
    put_draft(desk.composer_mut());
    desk.clear_late();
    let message = ClearContextRefusal::MessageOnItsWay.message();
    assert_eq!(desk.composer().submit_error(), Some(message));
    assert!(!desk.app.is_clearing_context(desk.panel_id));
    desk.assert_no_input("nothing goes out");
    assert_draft(desk.composer());

    let mut desk = Desk::new(PanelKind::Claude);
    desk.act(select_model(), PanelAgentState::WaitingForInput);
    assert!(desk.app.has_pending_model_switch(desk.panel_id));
    desk.clear_late();
    let message = ClearContextRefusal::ModelChangeRunning.message();
    assert_eq!(desk.composer().submit_error(), Some(message));
    assert!(!desk.app.is_clearing_context(desk.panel_id));
    assert_draft(desk.composer());
}

#[test]
fn clear_context_that_runs_refuses_a_message_a_model_and_a_second_clear() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    let running = ClearContextRefusal::AlreadyRunning.message();

    desk.clear_late();
    assert_eq!(desk.composer().submit_error(), Some(running));
    desk.composer_mut().clear_submit_error();

    desk.act(select_model(), PanelAgentState::WaitingForInput);
    assert!(!desk.app.has_pending_model_switch(desk.panel_id));
    assert_eq!(desk.composer().submit_error(), Some(running));
    desk.composer_mut().clear_submit_error();

    desk.composer_mut().request_focus();
    let _ = frame(&desk.ctx, &mut desk.app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(desk.composer().submit_error(), Some(running));
    assert_draft(desk.composer());
    // A widget that does not know of the clear lets the message out. The app gives it back.
    desk.composer_mut().set_clear_running(false);
    desk.composer_mut().clear_submit_error();
    let _ = frame(&desk.ctx, &mut desk.app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(desk.composer().submit_error(), Some(running));
    assert_draft(desk.composer());
    desk.assert_no_input("nothing goes out");
    assert!(desk.app.is_clearing_context(desk.panel_id));
}

#[test]
fn clear_context_gives_no_enter_to_a_prompt_that_opened_first_and_the_answer_goes_out() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    desk.show(permission_claude_screen(), "Esc to cancel");
    desk.paint_until_ended();
    desk.assert_no_input("nothing goes out");
    assert_draft(desk.composer());
}

#[test]
fn clear_context_ends_with_the_input_of_another_device_or_a_stop() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    let panel = desk.app.board.panel_mut(desk.panel_id).expect("panel");
    panel.write_input(b"x");
    desk.show(&command_list(), "/clear");
    desk.paint_until_ended();
    assert_eq!(desk.take_input(), b"x");
    let message = ClearContextUnsent::SomebodyTyped.message();
    assert_eq!(desk.composer().submit_error(), Some(message));
    assert_draft(desk.composer());

    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    desk.act(ComposerAction::Interrupt, PanelAgentState::Working);
    desk.assert_no_input("Stop writes no key");
    desk.show(&command_list(), "/clear");
    desk.paint_until_typed(TAKE_BACK);
    desk.show(empty_claude_screen(), "Previous reply");
    desk.paint_until_ended();
    desk.assert_no_input("no Enter and no second key");
    let message = ClearContextEnd::TakenBack.message().expect("a text");
    assert_eq!(desk.composer().submit_error(), Some(message));
    assert!(find_text_rect(&desk.paint(), message).is_some());
    assert_draft(desk.composer());
}

/// Escape in that time puts the command back into the line, and the next message joins it.
#[test]
fn clear_context_lets_no_stop_out_until_the_agent_ended_its_session() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    desk.show(&command_list(), "/clear");
    desk.paint_until_typed(b"\r");
    desk.paint_until_ended();
    for painted in [PanelAgentState::Working, PanelAgentState::WaitingForInput] {
        desk.act(ComposerAction::Interrupt, painted);
        desk.assert_no_input("directly after the Enter");
    }
    assert!(!desk.app.stop_prompt_recoveries.contains_key(&desk.panel_id));

    desk.show(&restored_fixture_bytes(WAITS_FOR_HOOK), "SessionEnd");
    std::thread::sleep(Duration::from_millis(1_100));
    desk.paint_until_state(PanelAgentState::Working);
    desk.composer_mut().clear_submit_error();
    desk.act(ComposerAction::Interrupt, PanelAgentState::Working);
    desk.assert_no_input("while the hook runs");
    let error = desk.composer().submit_error().expect("a reason").to_owned();
    assert!(error.contains("Stop has no effect now"), "{error}");
    assert_draft(desk.composer());

    // An ordinary turn stops as before.
    desk.show(working_claude_screen(), "esc to interrupt");
    let until = Instant::now() + HANG_LIMIT;
    while desk.shows_status("SessionEnd") {
        assert!(Instant::now() < until, "the hook never left");
        let _ = desk.paint();
        std::thread::sleep(Duration::from_millis(5));
    }
    desk.act(ComposerAction::Interrupt, PanelAgentState::Working);
    assert_eq!(desk.take_input(), b"\x1b");
}

/// The agent would read `/clear` and the message as one line, clear again and lose the message.
#[test]
fn clear_command_that_stands_in_the_terminal_joins_no_message() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.show(&restored_fixture_bytes(LEFT_IN_FIELD), "[name]");
    let until = Instant::now() + HANG_LIMIT;
    while desk.waits_for_input() {
        assert!(Instant::now() < until, "the line never showed the command");
        let _ = desk.paint();
        std::thread::sleep(Duration::from_millis(5));
    }
    desk.composer_mut().request_focus();
    let _ = frame(&desk.ctx, &mut desk.app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    for _ in 0..20 {
        let _ = desk.paint();
        std::thread::sleep(Duration::from_millis(5));
    }
    desk.assert_no_input("the message stays");
    assert!(desk.composer().submit_error().is_some());
    assert_draft(desk.composer());

    // The command of somebody else is a text too: no second one, and no key that removes it.
    let _ = desk.paint();
    let button = desk.composer().clear_card_screen().button.expect("the button");
    let _ = click_at(&desk.ctx, &mut desk.app, button.center());
    let _ = desk.paint();
    assert!(
        desk.composer().clear_card_screen().card.is_none(),
        "the click asks nothing"
    );
    desk.clear_late();
    desk.assert_refused(ClearContextRefusal::NotWaiting(
        ModelSwitchRefusal::TerminalInputNotEmpty,
    ));
}

#[test]
fn clear_context_of_a_panel_that_closes_or_starts_again_sends_no_enter() {
    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.paint_until_typed(COMMAND);
    desk.app.forget_clear_context(desk.panel_id);
    assert!(!desk.composer().clear_running());
    desk.show(&command_list(), "/clear");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(desk.take_input(), TAKE_BACK);

    let mut desk = Desk::new(PanelKind::Claude);
    desk.clear_late();
    desk.app.board.close_panel(desk.panel_id);
    let _ = desk.paint();
    assert!(!desk.app.is_clearing_context(desk.panel_id));
}

#[test]
fn clear_context_of_an_agent_without_a_proved_command_types_nothing() {
    for kind in [PanelKind::Grok, PanelKind::OpenCode] {
        let mut desk = Desk::new(kind);
        let _ = desk.paint();
        assert_eq!(desk.composer().clear_card_screen().button, None, "{kind:?}");
        desk.clear_late();
        desk.assert_refused(ClearContextRefusal::UnsupportedAgent);
    }
}
