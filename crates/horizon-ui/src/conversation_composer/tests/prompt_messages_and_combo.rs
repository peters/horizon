use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{
    AgentKind, AgentState, AssetRef, ComposerAction, ComposerAttachment, ComposerError, PermissionPrompt,
    PermissionPromptKind,
};

use super::prompt_card::{collect_painted_texts, sample_command_prompt};
use super::{ComposerOutput, ComposerProps, ComposerWidgetState, show};
use crate::test_egui::DiscardTextures as _;

fn render_texts_and_output(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    events: Vec<Event>,
) -> (Vec<String>, ComposerOutput) {
    render_at_width(ctx, state, props, events, 760.0)
}

fn render_at_width(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    events: Vec<Event>,
    width: f32,
) -> (Vec<String>, ComposerOutput) {
    let mut output = ComposerOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 420.0))),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = show(ui, state, props);
                });
            },
        )
        .discard_textures();
    let mut texts = Vec::new();
    for clipped in &full.shapes {
        collect_painted_texts(&clipped.shape, &mut texts);
    }
    (texts, output)
}

#[test]
fn permission_card_shows_one_message_per_state_and_refusal_replaces_notice() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let prompt = sample_command_prompt();
    let mut props = ComposerProps::new("perm-single-message");
    props.agent_kind = Some(AgentKind::Claude);
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    let card_notice = "Option keys off while draft has text · clear draft to use keys or click an option";
    let empty_hint = "Choose an option above · Esc cancels";
    let refusal_text = ComposerError::PermissionRequiresChoice.to_string();

    // 1. Empty draft: action-row hint only, no card notice, no refusal.
    let (texts_empty, _) = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
    assert_eq!(texts_empty.iter().filter(|t| *t == empty_hint).count(), 1);
    assert!(texts_empty.iter().all(|t| !t.contains("Option keys off")));
    assert!(texts_empty.iter().all(|t| t != &refusal_text));

    // 2. Typed draft (no Enter yet): card notice ONLY (count = 1), no action-row hint, no refusal.
    let _ = render_texts_and_output(&ctx, &mut state, &props, vec![Event::Text("hold on".to_owned())]);
    let (texts_draft, _) = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
    assert_eq!(
        texts_draft.iter().filter(|t| *t == card_notice).count(),
        1,
        "expected exactly one card notice while draft has text, got: {texts_draft:?}"
    );
    assert_eq!(
        texts_draft.iter().filter(|t| t.contains("Option keys off")).count(),
        1,
        "hint must not repeat the card notice, got: {texts_draft:?}"
    );
    assert!(texts_draft.iter().all(|t| *t != empty_hint));
    assert!(texts_draft.iter().all(|t| t != &refusal_text));

    // 3. Refused Enter: red refusal line REPLACES card notice and action-row hint.
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let (texts_refused, refused_out) = render_texts_and_output(&ctx, &mut state, &props, vec![enter]);
    assert!(refused_out.actions.is_empty());
    assert_eq!(
        texts_refused.iter().filter(|t| *t == &refusal_text).count(),
        1,
        "expected red refusal line after refused Enter, got: {texts_refused:?}"
    );
    assert!(
        texts_refused.iter().all(|t| !t.contains("Option keys off")),
        "refusal line must replace card notice, not add to it: {texts_refused:?}"
    );
    assert!(texts_refused.iter().all(|t| *t != empty_hint));

    // 4. Editing the draft clears the refusal and restores the single card notice.
    let _ = render_texts_and_output(&ctx, &mut state, &props, vec![Event::Text("!".to_owned())]);
    let (texts_edited, _) = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
    assert!(texts_edited.iter().all(|t| t != &refusal_text));
    assert_eq!(texts_edited.iter().filter(|t| t.contains("Option keys off")).count(), 1);
}

fn primary_click_events(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn key_event(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

const EXPECTED_WORKING_NOTICE: &str = "Not queued. Wait for Send.";

#[test]
fn working_draft_has_the_same_notice_on_hover_and_enter_in_a_narrow_panel() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("working_narrow");
    props.agent_state = AgentState::Working;
    state.request_focus();
    let (texts, _) = render_at_width(&ctx, &mut state, &props, Vec::new(), 320.0);
    assert!(texts.iter().all(|text| !text.contains("Not queued")));
    let _ = render_at_width(&ctx, &mut state, &props, vec![Event::Text("Harbour".into())], 320.0);
    let draft = state.draft.clone();
    assert_eq!(draft.text, "Harbour");
    let (texts, before) = render_at_width(&ctx, &mut state, &props, Vec::new(), 320.0);
    assert!(before.has_focus && before.stop_button_visible);
    assert!(before.submit_error.is_none());
    assert!(texts.iter().all(|text| text != EXPECTED_WORKING_NOTICE));
    assert_eq!(
        texts
            .iter()
            .filter(|text| *text == "Not queued · Support unknown")
            .count(),
        1
    );
    assert_eq!(
        super::super::input::send_button_tooltip(false, true, props.process_life, true),
        EXPECTED_WORKING_NOTICE
    );
    let (texts, blocked) = render_at_width(&ctx, &mut state, &props, vec![key_event(Key::Enter)], 320.0);
    assert_eq!(blocked.submit_error.as_deref(), Some(EXPECTED_WORKING_NOTICE));
    assert_eq!(texts.iter().filter(|text| *text == EXPECTED_WORKING_NOTICE).count(), 1);
    assert_eq!(blocked.actions, [] as [ComposerAction; 0]);
    assert_eq!(state.draft, draft);
    assert_eq!(state.history.len(), 0);
}

#[test]
fn disabled_send_explains_the_draft_and_release_when_idle_never_submits() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("working_draft");
    props.agent_state = AgentState::Working;
    let render = |state: &mut ComposerWidgetState, props: &ComposerProps<'_>, events| {
        render_at_width(&ctx, state, props, events, 476.0)
    };
    state.draft.set_text("North").expect("draft");
    state
        .draft
        .push_attachment(ComposerAttachment {
            asset: AssetRef::new("route.png"),
            name: "route.png".into(),
            byte_size: 30,
            is_image: true,
            upload_percent: None,
        })
        .expect("picture");
    let draft = state.draft.clone();
    state.request_focus();
    let _ = render(&mut state, &props, Vec::new());
    let (texts, before) = render(&mut state, &props, Vec::new());
    assert!(before.has_focus && before.stop_button_visible);
    assert!(
        texts.iter().any(|text| text == "Not queued · Support unknown"),
        "{texts:?}"
    );
    let target = state.last_send_button_rect().expect("disabled Send").center();
    let mut events = primary_click_events(target);
    let release = events.pop().expect("release");
    let (_, pressed) = render(&mut state, &props, events);
    assert_eq!(pressed.actions, [] as [ComposerAction; 0]);
    let (texts, held) = render(&mut state, &props, Vec::new());
    assert!(held.has_focus && held.stop_button_visible);
    assert_eq!(held.actions, [] as [ComposerAction; 0]);
    assert_eq!(held.submit_error.as_deref(), Some(EXPECTED_WORKING_NOTICE));
    assert_eq!(texts.iter().filter(|text| *text == EXPECTED_WORKING_NOTICE).count(), 1);
    assert!(texts.iter().all(|text| text != "Not queued · Support unknown"));
    assert_eq!(state.draft, draft);
    assert_eq!(state.history.len(), 0);

    props.agent_state = AgentState::Idle;
    let (_, idle) = render(&mut state, &props, Vec::new());
    assert_eq!(idle.submit_error, None);
    assert_eq!(idle.actions, [] as [ComposerAction; 0]);
    let (_, released) = render(&mut state, &props, vec![release]);
    assert_eq!(released.actions, [] as [ComposerAction; 0]);
    assert_eq!(state.draft, draft);
    assert_eq!(state.history.len(), 0);
    let target = state.last_send_button_rect().expect("enabled Send").center();
    let (_, sent) = render(&mut state, &props, primary_click_events(target));
    assert_eq!(
        sent.actions,
        [ComposerAction::Submit {
            text: draft.text,
            attachments: vec![AssetRef::new("route.png")],
        }]
    );
    assert_eq!(state.history.len(), 1);
}

#[test]
fn release_after_a_new_press_while_working_cannot_reuse_an_old_press() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("working_again");
    state.draft.set_text("Harbour").expect("draft");
    let _ = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
    let _ = render_texts_and_output(&ctx, &mut state, &props, Vec::new());

    for next in [AgentState::Working, AgentState::Idle] {
        let target = state.last_send_button_rect().expect("Send").center();
        let mut press = primary_click_events(target);
        let release = press.pop().expect("release");
        let (_, down) = render_texts_and_output(&ctx, &mut state, &props, press);
        assert_eq!(down.actions, [] as [ComposerAction; 0]);
        props.agent_state = next;
        let (_, up) = render_texts_and_output(&ctx, &mut state, &props, vec![release]);
        assert_eq!(up.actions, [] as [ComposerAction; 0], "{next:?}");
        assert_eq!(state.draft.text, "Harbour");
        let _ = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
    }

    // One uninterrupted pointer gesture can also span an inactive frame.
    let target = state.last_send_button_rect().expect("Send").center();
    let mut press = primary_click_events(target);
    let release = press.pop().expect("release");
    let _ = render_texts_and_output(&ctx, &mut state, &props, press);
    for next in [AgentState::Working, AgentState::Idle] {
        props.agent_state = next;
        let (_, held) = render_texts_and_output(&ctx, &mut state, &props, Vec::new());
        assert_eq!(held.actions, [] as [ComposerAction; 0]);
    }
    let (_, released) = render_texts_and_output(&ctx, &mut state, &props, vec![release]);
    assert_eq!(released.actions, [] as [ComposerAction; 0]);
    assert_eq!(state.draft.text, "Harbour");
}

#[test]
fn permission_prompt_disables_slash_and_model_controls_closes_open_popup_and_preserves_key_sequences() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let prompt = sample_command_prompt();

    // 1. Start idle with Claude + model label and open the slash popup.
    let mut idle_props = ComposerProps::new("perm-combo");
    idle_props.agent_kind = Some(AgentKind::Claude);
    idle_props.agent_state = AgentState::Idle;
    idle_props.model_label = Some("Opus 5.5 · medium");
    let _ = render_texts_and_output(&ctx, &mut state, &idle_props, Vec::new());
    let _ = render_texts_and_output(&ctx, &mut state, &idle_props, vec![Event::Text("/".to_owned())]);
    let _ = render_texts_and_output(&ctx, &mut state, &idle_props, Vec::new());
    assert!(
        state.slash_popup_open(),
        "precondition: slash popup must be open while WaitingForInput"
    );

    // 2. Permission prompt arrives -> previously open slash popup immediately closes.
    let mut perm_props = ComposerProps::new("perm-combo");
    perm_props.agent_kind = Some(AgentKind::Claude);
    perm_props.agent_state = AgentState::Asking;
    perm_props.model_label = Some("Opus 5.5 · medium");
    perm_props.permission_prompt = Some(&prompt);
    let (_, _) = render_texts_and_output(&ctx, &mut state, &perm_props, Vec::new());
    assert!(
        !state.slash_popup_open(),
        "open slash popup must close immediately when a permission prompt arrives"
    );

    // Clear draft to empty so we can verify `/`, slash button, model chip, Space, Tab, and option key.
    state.draft.text.clear();
    let (_, layout_out) = render_texts_and_output(&ctx, &mut state, &perm_props, Vec::new());
    let slash_rect = layout_out.slash_button_rect.expect("slash button rect");
    let model_rect = layout_out.model_chip_rect.expect("model chip rect");

    // 3. Clicking the disabled `/` button writes nothing, opens nothing, and leaves draft empty.
    let (_, slash_click_out) =
        render_texts_and_output(&ctx, &mut state, &perm_props, primary_click_events(slash_rect.center()));
    assert!(
        slash_click_out.actions.is_empty(),
        "disabled `/` button must write nothing"
    );
    assert!(!state.slash_popup_open(), "disabled `/` button must open nothing");
    assert!(state.draft.text.is_empty(), "disabled `/` button must not mutate draft");

    // 4. Clicking the disabled model chip writes nothing and opens nothing.
    let (_, model_click_out) =
        render_texts_and_output(&ctx, &mut state, &perm_props, primary_click_events(model_rect.center()));
    assert!(
        model_click_out.actions.is_empty(),
        "disabled model chip must emit no OpenModelPicker while permission prompt is open"
    );

    // 5. Pressing Space and Tab on empty draft with popup code present still leaves draft empty and writes nothing,
    //    followed by option key `1` answering option 0.
    state.request_focus();
    let _ = render_texts_and_output(&ctx, &mut state, &perm_props, Vec::new());
    for (key, text) in [(Key::Space, Some(" ")), (Key::Tab, None)] {
        let mut evs = vec![key_event(key)];
        if let Some(ch) = text {
            evs.push(Event::Text(ch.to_owned()));
        }
        let (_, out) = render_texts_and_output(&ctx, &mut state, &perm_props, evs);
        assert!(out.actions.is_empty(), "{key:?} must write nothing");
        assert!(state.draft.text.is_empty(), "{key:?} must leave draft empty");
    }

    let (_, opt_out) = render_texts_and_output(
        &ctx,
        &mut state,
        &perm_props,
        vec![key_event(Key::Num1), Event::Text("1".to_owned())],
    );
    assert_eq!(
        opt_out.actions,
        vec![ComposerAction::AnswerPermission { option: 0 }],
        "option key 1 must still answer after Space/Tab with popup code present"
    );

    // 6. Typing `/` key while permission prompt is open opens no popup and writes nothing.
    let (_, slash_key_out) = render_texts_and_output(
        &ctx,
        &mut state,
        &perm_props,
        vec![key_event(Key::Slash), Event::Text("/".to_owned())],
    );
    assert!(slash_key_out.actions.is_empty(), "`/` key must write nothing");
    assert!(
        !state.slash_popup_open(),
        "`/` key must open no popup while permission prompt is open"
    );
}

#[test]
fn empty_field_never_shows_refusal_and_refused_send_clears_on_state_draft_or_send() {
    let ctx = egui::Context::default();
    let perm = sample_command_prompt();
    let overlay = PermissionPrompt {
        kind: PermissionPromptKind::AgentOverlay,
        title: "Select model".to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: Vec::new(),
        default_option: None,
    };
    let refusal_busy = EXPECTED_WORKING_NOTICE.to_owned();

    // 1. Empty field with no send attempt: zero refusal text in every composer state.
    let states: Vec<(&str, ComposerProps<'_>)> = vec![
        ("WaitingForInput", ComposerProps::new("empty_idle")),
        ("Working", {
            let mut p = ComposerProps::new("empty_work");
            p.agent_state = AgentState::Working;
            p
        }),
        ("PermissionOpen", {
            let mut p = ComposerProps::new("empty_perm");
            p.agent_state = AgentState::Asking;
            p.permission_prompt = Some(&perm);
            p
        }),
        ("OverlayOpen", {
            let mut p = ComposerProps::new("empty_overlay");
            p.agent_state = AgentState::Asking;
            p.permission_prompt = Some(&overlay);
            p
        }),
        ("AlternateScreen", {
            let mut p = ComposerProps::new("empty_alt");
            p.alternate_screen = true;
            p
        }),
        ("Starting", {
            let mut p = ComposerProps::new("empty_starting");
            p.process_life = horizon_core::AgentProcessLife::NotStarted;
            p
        }),
        ("Exited", {
            let mut p = ComposerProps::new("empty_exited");
            p.process_life = horizon_core::AgentProcessLife::Ended;
            p
        }),
    ];
    for (label, props) in &states {
        let mut state = ComposerWidgetState::new();
        let (texts, out) = render_texts_and_output(&ctx, &mut state, props, Vec::new());
        assert_eq!(out.submit_error, None, "{label}: empty field must have no submit_error");
        assert!(
            texts.iter().all(|t| t != &refusal_busy),
            "{label}: empty field must not render busy refusal: {texts:?}"
        );
    }

    // 2. Stale send refusal recorded on an empty field is ignored and never painted.
    let mut empty_state = ComposerWidgetState::new();
    empty_state.set_send_refusal(&refusal_busy, horizon_core::PanelAgentState::Working);
    let (texts_empty, out_empty) =
        render_texts_and_output(&ctx, &mut empty_state, &ComposerProps::new("empty_stale"), Vec::new());
    assert_eq!(out_empty.submit_error, None);
    assert!(texts_empty.iter().all(|t| t != &refusal_busy));

    // 3. Refused Enter while Working with a draft shows refusal, then clears on state change.
    let mut work_props = ComposerProps::new("refusal_lifecycle");
    work_props.agent_state = AgentState::Working;
    let idle_props = ComposerProps::new("refusal_lifecycle");
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("Check tide-pool").expect("draft");
    let _ = render_texts_and_output(&ctx, &mut state, &work_props, Vec::new());
    let (texts_refused, out_refused) =
        render_texts_and_output(&ctx, &mut state, &work_props, vec![key_event(Key::Enter)]);
    assert_eq!(out_refused.submit_error.as_deref(), Some(refusal_busy.as_str()));
    assert!(texts_refused.iter().any(|t| t == &refusal_busy));

    // Transition Working -> WaitingForInput clears refusal immediately.
    let (texts_idle, out_idle) = render_texts_and_output(&ctx, &mut state, &idle_props, Vec::new());
    assert_eq!(out_idle.submit_error, None);
    assert!(texts_idle.iter().all(|t| t != &refusal_busy));

    // 4. Refused Enter while Working clears as soon as the user edits the draft.
    let _ = render_texts_and_output(&ctx, &mut state, &work_props, vec![key_event(Key::Enter)]);
    assert_eq!(state.submit_error(), Some(refusal_busy.as_str()));
    let (texts_edited, out_edited) =
        render_texts_and_output(&ctx, &mut state, &work_props, vec![Event::Text("!".to_owned())]);
    assert_eq!(out_edited.submit_error, None);
    assert!(texts_edited.iter().all(|t| t != &refusal_busy));

    // 5. Refused Enter while Working clears when state becomes Idle and user sends.
    let _ = render_texts_and_output(&ctx, &mut state, &work_props, vec![key_event(Key::Enter)]);
    assert_eq!(state.submit_error(), Some(refusal_busy.as_str()));
    let (_, out_sent) = render_texts_and_output(&ctx, &mut state, &idle_props, vec![key_event(Key::Enter)]);
    assert_eq!(out_sent.submit_error, None);
    assert!(
        out_sent
            .actions
            .iter()
            .any(|a| matches!(a, ComposerAction::Submit { .. })),
        "send must succeed once idle"
    );
}
