//! A model choice on the desktop trusts the live input line of the agent, not the last read of the conversation (CONV-313).
//!
//! The text of another input source, for example an away device, stands for a program that shows a new line.

use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use horizon_conversation::AgentKind;
use horizon_core::sync::AgentSettingsFile;
use horizon_core::{
    ModelPickerRequest, ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal, PanelAgentState, PanelId, PanelKind,
    decide_model_switch,
};

use super::super::{
    CapturedWrites, IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, click_at, find_text_rect, frame,
    key_press, take_writes, wait_for_conversation,
};
use super::catalog_for;
use crate::app::HorizonApp;

const COMMAND: &str = "\x15/model gpt-5.4-mini --reasoning=medium";
const COMPOSER_DRAFT: &str = "Keep this tide note.";

struct Desk {
    tmp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    panel_id: PanelId,
    writes: CapturedWrites,
}

impl Desk {
    /// A desktop whose last read of the conversation saw `screen`.
    fn that_read(kind: PanelKind, screen: &[u8], line_has_text: bool) -> Self {
        let (tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        app.sync.test_agent_catalogs = vec![catalog_for(kind)];
        let (panel_id, writes) = add_capturing_panel(&mut app, kind, screen, [40.0, 40.0], [820.0, 560.0]);
        wait_for_conversation(&ctx, &mut app, panel_id, "the stored input line", |conversation| {
            conversation.current().is_some() && conversation.input_field().is_non_empty() == line_has_text
        });
        let composer = app.panel_render_caches.conversation_composers.get_mut(&panel_id);
        composer
            .expect("composer")
            .draft
            .set_text(COMPOSER_DRAFT)
            .expect("set draft");
        let _ = take_writes(&writes);
        Self {
            tmp,
            ctx,
            app,
            panel_id,
            writes,
        }
    }

    fn show(&self, screen: &[u8]) {
        let panel = self.app.board.panel(self.panel_id).expect("panel");
        panel.terminal().expect("terminal").feed_static_bytes(screen);
    }

    fn stored_line_has_text(&self) -> bool {
        let panel = self.app.board.panel(self.panel_id).expect("panel");
        panel.conversation().input_field().is_non_empty()
    }

    fn composer(&self) -> &crate::conversation_composer::ComposerWidgetState {
        &self.app.panel_render_caches.conversation_composers[&self.panel_id]
    }

    /// Choose the second model in the painted picker, with `screen` in the terminal since the last frame.
    fn choose_while_the_terminal_shows(&mut self, screen: &[u8]) {
        let _ = frame(&self.ctx, &mut self.app, Vec::new());
        let chip = self.composer().last_model_chip_screen_rect().expect("model chip");
        let _ = click_at(&self.ctx, &mut self.app, chip.center());
        let _ = frame(&self.ctx, &mut self.app, Vec::new());
        assert!(self.composer().model_picker_open());
        let down = key_press(Key::ArrowDown, Modifiers::NONE);
        let _ = frame(&self.ctx, &mut self.app, vec![down]);
        assert_eq!(take_writes(&self.writes), Vec::<Vec<u8>>::new());

        let stored = self.stored_line_has_text();
        self.show(screen);
        let enter = key_press(Key::Enter, Modifiers::NONE);
        let _ = frame(&self.ctx, &mut self.app, vec![enter]);
        assert!(!self.composer().model_picker_open(), "Enter chooses the model");
        assert_eq!(
            self.stored_line_has_text(),
            stored,
            "the stored line must be the old one"
        );
        assert!(self.app.has_pending_model_switch(self.panel_id));
    }

    /// Paint frames until the change types or ends. Gives what the agent received.
    fn paint_until_typed_or_refused(&mut self) -> String {
        self.paint_until_typed_or_refused_with(|_| {})
    }

    /// The same, with `before_frame` before each frame.
    fn paint_until_typed_or_refused_with(&mut self, mut before_frame: impl FnMut(&Self)) -> String {
        let give_up = Instant::now() + Duration::from_secs(10);
        while Instant::now() < give_up {
            let typed = take_writes(&self.writes).concat();
            if !typed.is_empty() || self.composer().submit_error().is_some() {
                return String::from_utf8(typed).expect("the command is text");
            }
            before_frame(self);
            let _ = frame(&self.ctx, &mut self.app, Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the change neither typed nor ended");
    }

    /// The change ended, and the person can read the reason until the next thing that they do.
    fn assert_shows(&mut self, reason: ModelSwitchRefusal) {
        for _ in 0..10 {
            let output = frame(&self.ctx, &mut self.app, Vec::new());
            assert!(find_text_rect(&output, reason.message()).is_some(), "{reason:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(take_writes(&self.writes), Vec::<Vec<u8>>::new());
        assert!(!self.app.has_pending_model_switch(self.panel_id));
        assert_eq!(self.composer().draft.text, COMPOSER_DRAFT);
    }
}

/// A Codex that waits for input, with `text` in its input line.
fn codex_screen(text: &str) -> Vec<u8> {
    const WAITS: &str =
        include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex-draft.txt");
    const DRAFT: &str = "Unsent sample draft";
    const FOOTER: &str = "                                  100% context left";
    assert!(WAITS.contains(DRAFT) && WAITS.contains(FOOTER));
    let screen = WAITS
        .replace(DRAFT, text)
        .replace(FOOTER, "  gpt-5.4 medium · Context 84% left · /home/demo/tide-pool ·");
    format!("\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n")).into_bytes()
}

/// A Codex at work, with an empty input line.
fn codex_at_work() -> Vec<u8> {
    const REPLY: &str = "• The sample parcel is ready.";
    let idle = String::from_utf8(codex_screen("")).expect("text");
    assert!(idle.contains(REPLY));
    idle.replace(REPLY, "• Working (4s • esc to interrupt)").into_bytes()
}

/// The idle screen of Claude, with `text` in its input line.
fn claude_screen(text: &str) -> Vec<u8> {
    let idle = String::from_utf8(IDLE_CLAUDE_TRANSCRIPT.to_vec()).expect("text");
    assert_eq!(idle.matches("❯ \r\n").count(), 1);
    format!("\x1b[2J\x1b[H{}", idle.replace("❯ \r\n", &format!("❯ {text}\r\n"))).into_bytes()
}

#[test]
fn a_choice_never_erases_a_terminal_draft_that_the_last_read_does_not_show() {
    let mut desk = Desk::that_read(PanelKind::Codex, &codex_screen(""), false);

    desk.choose_while_the_terminal_shows(&codex_screen("Unsent tide question"));

    assert_eq!(desk.paint_until_typed_or_refused(), "", "Ctrl-U removes the draft");
    desk.assert_shows(ModelSwitchRefusal::TerminalInputNotEmpty);
}

#[test]
fn a_choice_goes_out_when_only_the_last_read_shows_text() {
    let mut desk = Desk::that_read(PanelKind::Codex, &codex_screen("Unsent tide question"), true);

    desk.choose_while_the_terminal_shows(&codex_screen(""));

    assert_eq!(desk.paint_until_typed_or_refused(), COMMAND);
    assert_eq!(desk.composer().submit_error(), None);
    assert_eq!(desk.composer().draft.text, COMPOSER_DRAFT);
}

#[test]
fn a_draft_that_comes_while_the_settings_are_read_stays() {
    let mut desk = Desk::that_read(PanelKind::Claude, &claude_screen(""), false);
    let settings = desk.tmp.path().join("agent-settings.json");
    std::fs::write(&settings, "{\"model\": \"opus\"}").expect("write settings");
    let catalog = catalog_for(PanelKind::Claude);
    let decision = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&catalog),
            model_id: "claude-sonnet-5-5",
            effort: "high",
            current_model_id: Some("claude-opus-5-5"),
            current_effort: Some("medium"),
            switch_in_flight: false,
            clearing_stopped_prompt: false,
        },
    });
    let ModelSwitchDecision::Switch { mut plan, .. } = decision else {
        panic!("expected a change, got {decision:?}");
    };
    plan.settings = Some(AgentSettingsFile::new(settings, &["model"]));

    // The draft is there before the first key, but after the choice.
    desk.app.start_planned_local_model_switch(
        &desk.ctx,
        desk.panel_id,
        "claude-sonnet-5-5",
        "high",
        plan,
        Instant::now(),
    );
    let typed_at_once = take_writes(&desk.writes).concat();
    desk.show(&claude_screen("Unsent tide question"));

    assert_eq!(typed_at_once, b"", "the settings are read on a worker thread");
    assert_eq!(desk.paint_until_typed_or_refused(), "", "Ctrl-U removes the draft");
    desk.assert_shows(ModelSwitchRefusal::TerminalInputNotEmpty);
}

#[test]
fn a_choice_ends_with_the_reason_when_the_agent_starts_to_work() {
    let mut desk = Desk::that_read(PanelKind::Codex, &codex_screen(""), false);

    desk.choose_while_the_terminal_shows(&codex_at_work());

    assert_eq!(desk.paint_until_typed_or_refused(), "");
    desk.assert_shows(ModelSwitchRefusal::AgentBusy);
}

#[test]
fn a_choice_ends_with_the_reason_when_the_terminal_never_stands_still() {
    let mut desk = Desk::that_read(PanelKind::Codex, &codex_screen(""), false);

    desk.choose_while_the_terminal_shows(&codex_screen(""));

    assert_eq!(desk.paint_until_typed_or_refused_with(new_output), "");
    desk.assert_shows(ModelSwitchRefusal::AgentBusy);
}

#[test]
fn a_choice_waits_until_the_terminal_stands_still() {
    let mut desk = Desk::that_read(PanelKind::Codex, &codex_screen(""), false);
    let mut frames_with_output = 3;

    desk.choose_while_the_terminal_shows(&codex_screen(""));
    let typed = desk.paint_until_typed_or_refused_with(|desk| {
        if frames_with_output > 0 {
            frames_with_output -= 1;
            new_output(desk);
        }
    });

    assert_eq!((typed.as_str(), frames_with_output), (COMMAND, 0));
    assert_eq!(desk.composer().submit_error(), None);
}

/// Output that comes after the read of the worker, so the answer of that read is an old one.
fn new_output(desk: &Desk) {
    std::thread::sleep(Duration::from_millis(30));
    desk.show(&codex_screen(""));
}
