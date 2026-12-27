//! **Clear context** (CONV-335): the form of the button, its reasons, the card, its keys and the focus after it.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{AgentKind, AgentState, ComposerAction, PermissionPrompt};
use horizon_core::{AgentProcessLife, ClearContextRefusal};

use super::super::clear_context::{CardScreen, clear_refusal};
use super::super::{ComposerOutput, ComposerProps, ComposerWidgetState, show};
use super::{key_event, key_release, sample_attachment, sample_question};
use crate::test_egui::DiscardTextures as _;

const DRAFT: &str = "keep this draft";
const HEIGHT: f32 = 420.0;

struct Bench {
    ctx: egui::Context,
    state: ComposerWidgetState,
    width: f32,
    accesskit: Vec<String>,
}

impl Bench {
    fn new() -> Self {
        Self::with_width(720.0)
    }

    fn with_width(width: f32) -> Self {
        let mut state = ComposerWidgetState::new();
        state.draft.set_text(DRAFT).expect("valid draft");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        Self {
            ctx,
            state,
            width,
            accesskit: Vec::new(),
        }
    }

    fn frame(&mut self, props: &ComposerProps<'_>, events: Vec<Event>) -> ComposerOutput {
        let mut result = ComposerOutput::default();
        let input = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, HEIGHT))),
            events,
            ..RawInput::default()
        };
        let state = &mut self.state;
        let output = self
            .ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.inner_margin(16))
                    .show(ui, |ui| {
                        let _ = ui.button("Before");
                        ui.add_space(190.0);
                        result = show(ui, state, props);
                    });
            })
            .discard_textures();
        self.accesskit = output
            .platform_output
            .accesskit_update
            .map(|update| {
                update
                    .nodes
                    .iter()
                    .filter_map(|(_, node)| node.label().or_else(|| node.value()).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        result
    }

    fn settle(&mut self, props: &ComposerProps<'_>) {
        for _ in 0..3 {
            assert_eq!(self.frame(props, Vec::new()).actions, vec![]);
        }
    }

    fn screen(&self) -> CardScreen {
        self.state.clear_card_screen()
    }

    fn click(&mut self, props: &ComposerProps<'_>, pos: Pos2) -> ComposerOutput {
        let _ = self.frame(props, vec![Event::PointerMoved(pos), button(pos, true)]);
        self.frame(props, vec![button(pos, false)])
    }

    fn key(&mut self, props: &ComposerProps<'_>, key: Key, modifiers: Modifiers) -> ComposerOutput {
        let output = self.frame(props, vec![key_event(key, modifiers)]);
        let released = self.frame(props, vec![key_release(key, modifiers)]);
        assert_eq!(released.actions, vec![], "a key release does nothing");
        output
    }

    fn open(&mut self, props: &ComposerProps<'_>) {
        self.settle(props);
        let at = self.screen().button.expect("Clear context shows").center();
        assert_eq!(self.click(props, at).actions, vec![], "the first click only asks");
        self.settle(props);
        assert!(self.screen().card.is_some(), "the card is open");
    }

    fn assert_closed_with_draft_and_focus(&mut self, props: &ComposerProps<'_>) {
        self.settle(props);
        assert!(self.screen().card.is_none(), "the card is closed");
        assert!(!self.state.popup_has_keys());
        assert_eq!(self.state.draft.text, DRAFT);
        assert!(self.state.has_focus(&self.ctx), "the message field has the keyboard");
        let _ = self.frame(props, vec![Event::Text("!".into())]);
        assert_eq!(self.state.draft.text.len(), DRAFT.len() + 1, "typing goes to the field");
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn claude() -> ComposerProps<'static> {
    agent(AgentKind::Claude)
}

fn agent(kind: AgentKind) -> ComposerProps<'static> {
    let mut props = ComposerProps::new("clear");
    props.agent_kind = Some(kind);
    props.agent_state = AgentState::Idle;
    props.active = true;
    props
}

#[test]
fn clear_context_button_shows_only_for_an_agent_with_a_known_command() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let mut bench = Bench::new();
        bench.settle(&agent(kind));
        assert!(bench.screen().button.is_some(), "{kind:?}");
        assert!(bench.accesskit.iter().any(|label| label == "Clear context"));
    }

    for kind in [Some(AgentKind::Agy), Some(AgentKind::Grok), None] {
        let mut bench = Bench::new();
        let mut props = claude();
        props.agent_kind = kind;
        bench.settle(&props);
        assert!(bench.screen().button.is_none(), "{kind:?} has no button");
        assert!(bench.accesskit.iter().all(|label| label != "Clear context"));
    }
}

#[test]
fn clear_context_button_is_directly_left_of_send_and_the_card_is_on_the_right_edge_of_the_composer() {
    let mut bench = Bench::new();
    let props = claude();
    bench.open(&props);
    let screen = bench.screen();
    let (clear, send) = (
        screen.button.expect("button"),
        bench.state.last_send_button_screen_rect.expect("send"),
    );
    assert!(send.left() - clear.right() > 0.0 && send.left() - clear.right() <= 6.0);
    assert!(clear.width() > 60.0, "a wide row shows the text");
    assert!((clear.height() - send.height()).abs() < 0.1);

    let (card, composer) = (screen.card.expect("card"), screen.composer.expect("composer"));
    assert!((card.right() - composer.right()).abs() <= 1.0, "{card:?} {composer:?}");
    assert!(card.bottom() < composer.top());
    let (cancel, confirm) = (screen.cancel.expect("cancel"), screen.clear.expect("clear"));
    assert!(cancel.right() < confirm.left());
    for text in [
        "Clear context?",
        "The agent forgets this conversation.",
        "You can still read it here.",
        "Cancel",
    ] {
        assert!(bench.accesskit.iter().any(|label| label == text), "{text}");
    }
}

/// Codex erases the messages, and without its hooks Horizon cannot keep those of Claude Code.
#[test]
fn clear_context_card_and_button_say_what_happens_to_the_messages() {
    const KEPT: &str = "You can still read it here.";
    const LOST: &str = "The messages also disappear here.";
    let mut without_hooks = claude();
    without_hooks.clear_facts.runs_no_hooks = true;
    for (props, shown, other) in [
        (claude(), KEPT, LOST),
        (agent(AgentKind::Codex), LOST, KEPT),
        (without_hooks, LOST, KEPT),
    ] {
        let kind = props.agent_kind;
        let mut bench = Bench::new();
        bench.open(&props);
        let has = |text: &str| bench.accesskit.iter().any(|label| label.contains(text));
        assert!(has("The agent forgets this conversation."), "{kind:?}");
        assert!(has(shown) && !has(other), "{kind:?}: {:?}", bench.accesskit);
        let tooltip = super::super::clear_context::clear_effect(&props);
        assert_eq!(tooltip, format!("The agent forgets this conversation. {shown}"));
    }
}

#[test]
fn clear_context_confirm_sends_one_action_and_keeps_the_draft() {
    let mut bench = Bench::new();
    bench.state.draft.attachments.push(sample_attachment("harbour.png"));
    let props = claude();
    bench.open(&props);
    let at = bench.screen().clear.expect("clear").center();
    let output = bench.click(&props, at);
    assert_eq!(output.actions, vec![ComposerAction::ClearContext]);
    assert!(
        output.model_picker_active,
        "the host keeps this frame from the terminal"
    );
    assert_eq!(bench.state.draft.attachments.len(), 1);
    bench.assert_closed_with_draft_and_focus(&props);
}

#[test]
fn clear_context_cancel_and_escape_close_the_card_and_give_the_field_its_focus() {
    for escape in [false, true] {
        let mut bench = Bench::new();
        let props = claude();
        bench.open(&props);
        let output = if escape {
            bench.key(&props, Key::Escape, Modifiers::NONE)
        } else {
            let at = bench.screen().cancel.expect("cancel").center();
            bench.click(&props, at)
        };
        assert_eq!(output.actions, vec![]);
        bench.assert_closed_with_draft_and_focus(&props);
    }
}

#[test]
fn clear_context_enter_alone_cancels_and_a_held_enter_does_not_send_the_draft() {
    let mut bench = Bench::new();
    let props = claude();
    bench.open(&props);
    // egui marks the second press without a release as a repeat.
    for _ in 0..6 {
        let output = bench.frame(&props, vec![key_event(Key::Enter, Modifiers::NONE)]);
        assert_eq!(output.actions, vec![]);
    }
    let _ = bench.frame(&props, vec![key_release(Key::Enter, Modifiers::NONE)]);
    assert!(bench.screen().card.is_none());
    assert_eq!(bench.state.draft.text, DRAFT);

    let sent = bench.frame(&props, vec![key_event(Key::Enter, Modifiers::NONE)]);
    assert!(
        matches!(sent.actions.as_slice(), [ComposerAction::Submit { text, .. }] if text == DRAFT),
        "a new Enter sends as before"
    );
}

#[test]
fn clear_context_tab_reaches_both_buttons_and_only_then_enter_confirms() {
    for (tabs, confirms) in [(1, true), (2, false), (3, true)] {
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
            let mut bench = Bench::new();
            let props = claude();
            bench.open(&props);
            for _ in 0..tabs {
                assert_eq!(bench.key(&props, Key::Tab, modifiers).actions, vec![]);
                assert!(bench.screen().card.is_some(), "Tab keeps the card open");
            }
            let output = bench.key(&props, Key::Enter, Modifiers::NONE);
            let expected = if confirms {
                vec![ComposerAction::ClearContext]
            } else {
                vec![]
            };
            assert_eq!(output.actions, expected, "{tabs} times Tab");
            bench.assert_closed_with_draft_and_focus(&props);
        }
    }
}

#[test]
fn clear_context_first_tab_directly_after_the_click_stays_in_the_card() {
    let mut bench = Bench::new();
    let props = claude();
    bench.settle(&props);
    let at = bench.screen().button.expect("button").center();
    let _ = bench.click(&props, at);
    let _ = bench.key(&props, Key::Tab, Modifiers::NONE);
    bench.settle(&props);
    assert!(bench.screen().card.is_some());
    let output = bench.key(&props, Key::Space, Modifiers::NONE);
    assert_eq!(output.actions, vec![ComposerAction::ClearContext]);
}

#[test]
fn clear_context_typing_behind_the_open_card_does_not_reach_the_draft() {
    let mut bench = Bench::new();
    let props = claude();
    bench.open(&props);
    let _ = bench.frame(
        &props,
        vec![key_event(Key::A, Modifiers::NONE), Event::Text("a".into())],
    );
    let _ = bench.frame(&props, vec![Event::Paste("pasted".into())]);
    assert_eq!(bench.state.draft.text, DRAFT);
}

#[test]
fn clear_context_second_click_and_a_press_outside_close_the_card() {
    for outside in [false, true] {
        let mut bench = Bench::new();
        let props = claude();
        bench.open(&props);
        let at = if outside {
            pos2(20.0, 120.0)
        } else {
            bench.screen().button.expect("button").center()
        };
        assert_eq!(bench.click(&props, at).actions, vec![]);
        if outside {
            // The press belongs to the place that the person pressed.
            bench.settle(&props);
            assert!(bench.screen().card.is_none(), "the card is closed");
            assert!(!bench.state.popup_has_keys());
            assert_eq!(bench.state.draft.text, DRAFT);
        } else {
            bench.assert_closed_with_draft_and_focus(&props);
        }
    }
}

fn permission() -> PermissionPrompt {
    super::prompt_card::sample_command_prompt()
}

#[test]
fn clear_context_button_is_off_with_a_reason_in_every_other_state() {
    let prompt = permission();
    let question = sample_question();
    let mut cases: Vec<(&str, ComposerProps<'_>)> = Vec::new();
    let mut working = claude();
    working.agent_state = AgentState::Working;
    cases.push(("working", working));
    let mut asking = claude();
    asking.agent_state = AgentState::Asking;
    asking.question = Some(&question);
    cases.push(("question", asking));
    let mut unread_question = claude();
    unread_question.agent_state = AgentState::Asking;
    cases.push(("question without a card", unread_question));
    let mut permission = claude();
    permission.permission_prompt = Some(&prompt);
    cases.push(("permission", permission));
    let mut screen = claude();
    screen.alternate_screen = true;
    cases.push(("full-screen program", screen));
    let mut changing = claude();
    changing.model_change_pending = true;
    cases.push(("model change", changing));
    let mut read_only = claude();
    read_only.model_read_only = true;
    cases.push(("read only", read_only));
    let mut terminal_text = claude();
    terminal_text.clear_facts.terminal_has_text = true;
    cases.push(("text in the terminal", terminal_text));
    let mut ended = claude();
    ended.process_life = AgentProcessLife::Ended;
    cases.push(("ended", ended));

    for (name, props) in cases {
        let mut bench = Bench::new();
        assert!(clear_refusal(&bench.state, &props).is_some(), "{name} has a reason");
        for _ in 0..3 {
            let _ = bench.frame(&props, Vec::new());
        }
        let Some(rect) = bench.screen().button else { continue };
        let output = bench.click(&props, rect.center());
        assert!(!output.actions.contains(&ComposerAction::ClearContext), "{name}");
        assert!(!bench.state.popup_has_keys(), "{name}: the click opens nothing");
        assert_eq!(bench.state.draft.text, DRAFT, "{name}");
    }
}

#[test]
fn clear_context_card_closes_when_the_agent_starts_to_work_or_ask() {
    let prompt = permission();
    let question = sample_question();
    let mut working = claude();
    working.agent_state = AgentState::Working;
    let mut asking = claude();
    asking.agent_state = AgentState::Asking;
    asking.question = Some(&question);
    let mut permission = claude();
    permission.permission_prompt = Some(&prompt);
    let mut inactive = claude();
    inactive.active = false;
    for (name, props) in [
        ("working", working),
        ("asking", asking),
        ("permission", permission),
        ("inactive", inactive),
    ] {
        let mut bench = Bench::new();
        bench.open(&claude());
        let confirm = bench.screen().clear.expect("clear").center();
        // The state changes in the same frame as the click on the confirm button.
        let output = bench.frame(
            &props,
            vec![
                Event::PointerMoved(confirm),
                button(confirm, true),
                button(confirm, false),
            ],
        );
        assert!(!output.actions.contains(&ComposerAction::ClearContext), "{name}");
        assert!(!bench.state.popup_has_keys(), "{name}: the card closed");
        assert_eq!(bench.state.draft.text, DRAFT, "{name}");
    }
}

#[test]
fn clear_context_on_its_way_turns_the_button_off_and_holds_a_new_message() {
    let mut bench = Bench::new();
    let props = claude();
    bench.settle(&props);
    bench.state.set_clear_running(true);
    assert_eq!(
        clear_refusal(&bench.state, &props),
        Some(ClearContextRefusal::AlreadyRunning)
    );
    let output = bench.key(&props, Key::Enter, Modifiers::NONE);
    assert_eq!(output.actions, vec![]);
    assert_eq!(bench.state.draft.text, DRAFT, "the message stays in the field");
    assert_eq!(
        bench.state.submit_error(),
        Some(ClearContextRefusal::AlreadyRunning.message())
    );

    bench.state.set_clear_running(false);
    let output = bench.key(&props, Key::Enter, Modifiers::NONE);
    assert!(matches!(output.actions.as_slice(), [ComposerAction::Submit { .. }]));
}

/// Every width from the narrowest panel to a wide one, with one and two primary buttons, with and without pictures.
#[test]
fn clear_context_button_never_takes_the_space_of_the_other_controls() {
    let mut forms = std::collections::BTreeSet::new();
    let mut counts = 0;
    for working in [false, true] {
        for pictures in [0, 3] {
            let mut width = 244.0;
            while width <= 752.0 {
                let mut bench = Bench::with_width(width);
                for index in 0..pictures {
                    bench
                        .state
                        .draft
                        .attachments
                        .push(sample_attachment(&format!("{index}.png")));
                }
                let mut props = claude();
                if working {
                    props.agent_state = AgentState::Working;
                }
                // With pictures, the body is as short as needed for the count in the action row.
                for step in (6..=20_u8).rev() {
                    props.panel_height = (pictures > 0).then(|| f32::from(step) * 10.0);
                    for _ in 0..3 {
                        let _ = bench.frame(&props, Vec::new());
                    }
                    if pictures == 0 || bench.state.tray_mode == super::super::space_order::TrayMode::Count {
                        break;
                    }
                }
                let case = format!("width {width}, working {working}, {pictures} pictures");
                let composer = bench.screen().composer.expect("composer");
                let send = bench.state.last_send_button_screen_rect.expect("send");
                assert!((send.width() - 34.0).abs() < 0.1, "{case}: Send keeps its width");
                let mut row = vec![send];
                row.extend(bench.state.last_stop_button_screen_rect);
                row.extend(bench.state.last_tray_count_screen_rect);
                row.extend(bench.state.last_model_chip_screen_rect);
                if let Some(clear) = bench.screen().button {
                    forms.insert(if clear.width() > 28.5 { "label" } else { "icon" });
                    assert!(clear.width() >= 27.9, "{case}");
                    row.push(clear);
                } else {
                    forms.insert("hidden");
                }
                row.sort_by(|a, b| a.left().total_cmp(&b.left()));
                for pair in row.windows(2) {
                    assert!(pair[0].right() <= pair[1].left() + 0.1, "{case}: {row:?}");
                }
                assert!(row[row.len() - 1].right() <= composer.right(), "{case}: {row:?}");
                assert!(row[0].left() >= composer.left(), "{case}: {row:?}");
                if bench.state.tray_mode == super::super::space_order::TrayMode::Count {
                    counts += 1;
                    assert!(
                        bench.state.last_tray_count_screen_rect.is_some(),
                        "{case}: the count shows"
                    );
                }
                width += 12.0;
            }
        }
    }
    assert!(forms.contains("label") && forms.contains("icon"), "{forms:?}");
    assert!(counts > 0, "some rows show the count");
}
