//! Tests for the slash command popup and model control chip in the composer.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{AgentKind, AgentState, ComposerAction};

use super::model_picker::run_at_offset;
use super::{ComposerProps, ComposerWidgetState, run_frame};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn key_event(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn click_events(pos: Pos2) -> Vec<Event> {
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

fn command_picked_with_pointer(moves_after_open: bool, downs: usize) -> String {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("slash_pointer");
    props.agent_kind = Some(AgentKind::Claude);
    let mut send = |events: Vec<Event>| {
        let input = RawInput {
            events,
            ..Default::default()
        };
        let out = run_frame(&ctx, input, &mut state, &props);
        (out, state.draft.text.clone())
    };
    let _ = send(vec![]);
    let composer = send(vec![]).0.drop_rect.expect("composer rect");
    // The list opens below the composer here, with rows of 34 points.
    let first_row = Pos2::new(composer.left() + 40.0, composer.bottom() + 6.0 + 17.0);
    let _ = send(vec![Event::PointerMoved(first_row)]);
    let _ = send(vec![Event::Text("/".to_owned())]);
    let _ = send(vec![]);
    if moves_after_open {
        let _ = send(vec![Event::PointerMoved(first_row + vec2(0.0, 34.0))]);
    }
    for _ in 0..downs {
        let _ = send(vec![key_event(Key::ArrowDown)]);
    }
    let _ = send(vec![]);
    send(vec![key_event(Key::Enter)]).1
}

#[test]
fn a_resting_pointer_does_not_undo_the_arrow_keys_in_the_slash_popup() {
    assert_eq!(command_picked_with_pointer(false, 0), "/help");
    assert_eq!(
        command_picked_with_pointer(true, 0),
        "/status",
        "a moved pointer chooses"
    );
    assert_eq!(command_picked_with_pointer(false, 2), "/model");
}

#[test]
fn the_command_chosen_with_the_arrow_keys_stays_visible_in_a_short_space() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("slash_scroll");
    props.agent_kind = Some(AgentKind::Claude);
    let mut send = |events: Vec<Event>| {
        let input = RawInput {
            events,
            ..Default::default()
        };
        // Room for three rows above the composer.
        run_at_offset(&ctx, input, [720.0, 260.0], 120.0, 0.0, &mut state, &props).1
    };
    let _ = send(vec![]);
    let _ = send(vec![]);
    let _ = send(vec![Event::Text("/".to_owned())]);
    let texts = send(vec![]);
    let shown = |texts: &[String], name: &str| texts.iter().any(|text| text.trim() == name);
    assert!(shown(&texts, "/help"), "{texts:?}");
    assert!(!shown(&texts, "/rc"), "the list must need a scroll: {texts:?}");
    for _ in 0..4 {
        let _ = send(vec![key_event(Key::ArrowDown)]);
    }
    let texts = send(vec![]);
    assert!(shown(&texts, "/rc"), "the marked row is not painted: {texts:?}");
    assert!(!shown(&texts, "/help"), "{texts:?}");
}

#[test]
fn slash_popup_filters_navigates_with_up_down_and_enter_then_submits_on_second_enter() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("slash_nav");
    props.agent_kind = Some(AgentKind::Claude);

    // Claim initial focus.
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Type "/" -> popup opens with all Claude commands: /help, /status, /model, /effort, /rc.
    state.draft.set_text("/").expect("set draft");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(state.slash_popup_open());

    // ArrowDown twice -> selects index 2 ("/model"), ArrowUp once -> index 1 ("/status"),
    // ArrowDown once -> index 2 ("/model").
    let down = run_frame(
        &ctx,
        RawInput {
            events: vec![
                key_event(Key::ArrowDown),
                key_event(Key::ArrowDown),
                key_event(Key::ArrowUp),
                key_event(Key::ArrowDown),
            ],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert!(down.actions.is_empty(), "arrow navigation must not emit PTY actions");

    // Enter picks "/model" into the draft without submitting yet.
    let pick = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter)],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert!(pick.actions.is_empty(), "first Enter chooses command into draft");
    assert_eq!(state.draft.text, "/model");
    assert!(!state.slash_popup_open());

    // Second Enter sends "/model" by the normal submit rule.
    let send = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter)],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        send.actions,
        vec![ComposerAction::Submit {
            text: "/model".to_owned(),
            attachments: Vec::new(),
        }]
    );
}

#[test]
fn slash_popup_typed_filter_and_escape_writes_nothing() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("slash_filter_esc");
    props.agent_kind = Some(AgentKind::Claude);

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Typing "/ef" filters to ["/effort"].
    state.draft.set_text("/ef").expect("set draft");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(state.slash_popup_open());

    // Escape closes the popup, keeps the draft, and emits zero actions.
    let esc = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Escape)],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert!(esc.actions.is_empty(), "Escape must close popup and write nothing");
    assert_eq!(state.draft.text, "/ef");
    assert!(!state.slash_popup_open());

    // Typing another character reopens filtering if it matches; "/eff" matches "/effort".
    state.draft.set_text("/eff").expect("set draft");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(state.slash_popup_open());
    let pick = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter)],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert!(pick.actions.is_empty());
    assert_eq!(state.draft.text, "/effort");

    // For a kind with no recorded commands (Grok), "/" is plain text and Enter submits directly.
    let mut grok_state = ComposerWidgetState::new();
    let mut grok_props = ComposerProps::new("slash_grok");
    grok_props.agent_kind = Some(AgentKind::Grok);
    let _ = run_frame(&ctx, RawInput::default(), &mut grok_state, &grok_props);
    grok_state.draft.set_text("/custom").expect("set draft");
    let _ = run_frame(&ctx, RawInput::default(), &mut grok_state, &grok_props);
    assert!(!grok_state.slash_popup_open());
    let grok_send = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter)],
            ..Default::default()
        },
        &mut grok_state,
        &grok_props,
    );
    assert_eq!(
        grok_send.actions,
        vec![ComposerAction::Submit {
            text: "/custom".to_owned(),
            attachments: Vec::new(),
        }]
    );
}

#[test]
fn slash_popup_is_blocked_when_disallowed_or_not_idle() {
    let ctx = egui::Context::default();
    let cases = [
        (
            "permission_or_alt_screen",
            horizon_core::AgentProcessLife::Alive,
            AgentState::Idle,
            false,
        ),
        (
            "working",
            horizon_core::AgentProcessLife::Alive,
            AgentState::Working,
            true,
        ),
        (
            "asking",
            horizon_core::AgentProcessLife::Alive,
            AgentState::Asking,
            true,
        ),
        (
            "starting",
            horizon_core::AgentProcessLife::NotStarted,
            AgentState::Idle,
            true,
        ),
        ("exited", horizon_core::AgentProcessLife::Ended, AgentState::Idle, true),
    ];

    for (name, process_life, agent_state, slash_popup_allowed) in cases {
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("/").expect("set draft");
        let mut props = ComposerProps::new(name);
        props.agent_kind = Some(AgentKind::Claude);
        props.process_life = process_life;
        props.agent_state = agent_state;
        props.slash_popup_allowed = slash_popup_allowed;

        let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
        assert!(!state.slash_popup_open(), "slash popup must stay closed in case {name}");
    }
}

#[test]
fn model_chip_click_emits_open_model_picker_only_for_supported_kinds() {
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy, AgentKind::Pi] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("model_click_ok");
        props.agent_kind = Some(kind);
        props.model_label = Some("Opus 5.5 · medium");

        let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
        let chip_rect = first.model_chip_rect.expect("model chip rect");

        let clicked = run_frame(
            &ctx,
            RawInput {
                events: click_events(chip_rect.center()),
                ..Default::default()
            },
            &mut state,
            &props,
        );
        assert!(
            clicked.actions.is_empty(),
            "{kind:?} model chip without catalog must be disabled and emit zero actions"
        );
        assert!(
            !state.model_picker_open(),
            "{kind:?} model chip without catalog must not open picker"
        );

        // When no model name is on screen and no catalog is loaded, the chip is still disabled.
        let mut neutral_props = ComposerProps::new("model_neutral");
        neutral_props.agent_kind = Some(kind);
        neutral_props.model_label = None;
        let neutral = run_frame(&ctx, RawInput::default(), &mut state, &neutral_props);
        let neutral_rect = neutral
            .model_chip_rect
            .expect("supported kind without a visible model must still show the disabled chip");
        let neutral_clicked = run_frame(
            &ctx,
            RawInput {
                events: click_events(neutral_rect.center()),
                ..Default::default()
            },
            &mut state,
            &neutral_props,
        );
        assert!(
            neutral_clicked.actions.is_empty(),
            "{kind:?} neutral model control without catalog must emit zero actions"
        );
        assert!(!state.model_picker_open());
    }

    for kind in [AgentKind::OpenCode, AgentKind::KiloCode, AgentKind::Grok] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("model_click_ro");
        props.agent_kind = Some(kind);
        props.model_label = Some("sample-model");

        let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
        let chip_rect = first.model_chip_rect.expect("read-only model chip rect");

        let clicked = run_frame(
            &ctx,
            RawInput {
                events: click_events(chip_rect.center()),
                ..Default::default()
            },
            &mut state,
            &props,
        );
        assert!(
            clicked.actions.is_empty(),
            "{kind:?} read-only model chip must emit no action"
        );

        // Read-only kinds hide the chip when no model name is on screen.
        let mut empty_props = ComposerProps::new("model_empty_ro");
        empty_props.agent_kind = Some(kind);
        empty_props.model_label = None;
        let empty = run_frame(&ctx, RawInput::default(), &mut state, &empty_props);
        assert!(
            empty.model_chip_rect.is_none(),
            "{kind:?} read-only kind without visible model must hide chip"
        );
    }
}

#[test]
fn slash_popup_and_model_chip_render_in_narrow_panel_zoom_and_both_themes() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        for (width, zoom) in [(260.0_f32, 1.0_f32), (680.0_f32, 0.8_f32), (680.0_f32, 0.6_f32)] {
            let _theme = with_theme(theme);
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            state.draft.set_text("/").expect("set draft");
            let mut props = ComposerProps::new("narrow_zoom_theme");
            props.agent_kind = Some(AgentKind::Claude);
            props.model_label = Some("Gemini 4 Neon · high");

            let mut out = super::ComposerOutput::default();
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 420.0))),
                ..Default::default()
            };
            for _ in 0..2 {
                let _ = ctx
                    .run_ui(input.clone(), |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            ui.ctx()
                                .set_transform_layer(ui.layer_id(), egui::emath::TSTransform::from_scaling(zoom));
                            out = super::show(ui, &mut state, &props);
                        });
                    })
                    .discard_textures();
            }

            assert!(state.slash_popup_open());
            let send_rect = out.primary_button_rect.expect("send button rect");
            let chip_rect = out.model_chip_rect.expect("model chip rect");
            assert!(
                chip_rect.right() <= send_rect.left() + 1.0,
                "theme={theme:?} width={width} zoom={zoom}: model chip ({chip_rect:?}) must not overlap send button ({send_rect:?})"
            );
            assert!(
                send_rect.right() <= width + 1.0,
                "theme={theme:?} width={width} zoom={zoom}: send button ({send_rect:?}) must stay inside panel width {width}"
            );
        }
    }
}

#[test]
fn idle_slash_popup_does_not_rebuild_list_or_request_extra_repaints() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("/").expect("set draft");
    let mut props = ComposerProps::new("slash_idle_cache");
    props.agent_kind = Some(AgentKind::Claude);
    props.active = false;
    props.model_label = Some("Opus 5.5 · medium");

    // Settle initial frames.
    for step in 0..4 {
        let input = RawInput {
            time: Some(f64::from(step) * 0.2),
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            ..Default::default()
        };
        let _ = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = super::show(ui, &mut state, &props);
                });
            })
            .discard_textures();
    }

    let rebuilds_after_open = state.slash_rebuild_count();
    assert_eq!(rebuilds_after_open, 1, "popup list must build exactly once on open");

    let mut repaints = 0usize;
    for step in 4..14 {
        let input = RawInput {
            time: Some(f64::from(step) * 0.5),
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            ..Default::default()
        };
        let full = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = super::show(ui, &mut state, &props);
                });
            })
            .discard_textures();
        if full
            .viewport_output
            .values()
            .any(|v| v.repaint_delay.is_zero() || v.repaint_delay.as_secs_f64() < 10.0)
        {
            repaints += 1;
        }
    }

    assert_eq!(
        state.slash_rebuild_count(),
        rebuilds_after_open,
        "idle frames with slash popup open must perform zero per-frame list rebuilds"
    );
    assert_eq!(repaints, 0, "inactive idle slash popup must request zero repaints");
}

#[test]
fn text_after_a_click_on_the_slash_button_filters_the_commands() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("slash_button_caret");
    props.agent_kind = Some(AgentKind::Claude);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let ready = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(ready.has_focus);
    let click = RawInput {
        events: click_events(ready.slash_button_rect.expect("slash button").center()),
        ..Default::default()
    };
    let _ = run_frame(&ctx, click, &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert_eq!(state.draft.text, "/");
    assert!(state.slash_popup_open());

    let typed = RawInput {
        events: vec![Event::Text("mo".to_owned())],
        ..Default::default()
    };
    let _ = run_frame(&ctx, typed, &mut state, &props);
    assert_eq!(state.draft.text, "/mo");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(state.slash_popup_open());
}
