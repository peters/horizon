//! Tests for the Stop control while working: visible with or without a draft,
//! Escape interrupts without losing a draft, exact interrupt bytes per agent
//! kind, and panel working-status fallback.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{AgentKind, AgentState, ComposerAction, ConversationDocument, QuestionFocus};
use horizon_core::{
    AgentStatus, ComposerWriteOutcome, InterruptDecision, InterruptPath, PanelAgentState, StopGuard,
    derive_agent_state_with_status, plan_composer_action,
};

use super::super::{ComposerProps, ComposerWidgetState};
use super::{key_event, key_release, run_frame};

fn click_at(pos: Pos2) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        events: vec![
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
        ],
        ..RawInput::default()
    }
}

#[test]
fn stop_button_is_visible_and_clickable_while_working_with_empty_or_draft_composer() {
    for draft_text in ["", "first line\nsecond line\nthird line"] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        if !draft_text.is_empty() {
            state.draft.set_text(draft_text).expect("valid draft");
        }
        let mut props = ComposerProps::new("stop_working");
        props.agent_kind = Some(AgentKind::Claude);
        props.agent_state = AgentState::Working;

        let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
        assert!(
            first.stop_button_visible,
            "Stop button must be visible while working (draft={draft_text:?})"
        );
        let stop_rect = first.primary_button_rect.expect("stop button rect");

        let clicked = run_frame(&ctx, click_at(stop_rect.center()), &mut state, &props);
        assert_eq!(clicked.actions, vec![ComposerAction::Interrupt]);
        assert_eq!(state.draft.text, draft_text, "clicking Stop must preserve draft text");
    }
}

#[test]
fn escape_interrupts_while_working_even_when_composer_holds_draft() {
    for draft_text in ["", "keep this draft while stopping"] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        if !draft_text.is_empty() {
            state.draft.set_text(draft_text).expect("valid draft");
        }
        let mut props = ComposerProps::new("esc_working");
        props.agent_kind = Some(AgentKind::Codex);
        props.agent_state = AgentState::Working;

        let warm = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            ..RawInput::default()
        };
        let _ = run_frame(&ctx, warm.clone(), &mut state, &props);
        let _ = run_frame(&ctx, warm, &mut state, &props);
        let input = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            events: vec![
                key_event(Key::Escape, Modifiers::NONE),
                key_release(Key::Escape, Modifiers::NONE),
            ],
            ..RawInput::default()
        };
        let out = run_frame(&ctx, input, &mut state, &props);
        assert_eq!(
            out.actions,
            vec![ComposerAction::Interrupt],
            "Esc must emit Interrupt while working (draft={draft_text:?})"
        );
        assert_eq!(state.draft.text, draft_text, "Esc while working must keep draft intact");
    }
}

#[test]
fn interrupt_sends_exact_bytes_per_agent_kind() {
    let cases = [
        (AgentKind::Claude, b"\x1b".as_slice()),
        (AgentKind::Codex, b"\x1b".as_slice()),
        (AgentKind::OpenCode, b"\x1b".as_slice()),
        (AgentKind::Agy, b"\x1b".as_slice()),
        (AgentKind::KiloCode, b"\x1b".as_slice()),
        (AgentKind::Pi, b"\x1b".as_slice()),
        (AgentKind::Grok, b"\x03".as_slice()),
    ];
    for (kind, expected) in cases {
        let outcome = plan_composer_action(&ComposerAction::Interrupt, kind, PanelAgentState::Working, true);
        match outcome {
            ComposerWriteOutcome::Write(plan) => {
                assert_eq!(plan.initial.as_slice(), expected, "wrong stop bytes for {kind:?}");
                assert!(plan.follow_up.is_none());
            }
            other => panic!("expected Write for {kind:?}, got {other:?}"),
        }
    }
}

#[test]
fn derive_agent_state_with_status_upgrades_idle_doc_when_panel_is_working() {
    let doc = ConversationDocument {
        revision: 1,
        blocks: Vec::new(),
        has_conversation_form: true,
        ..ConversationDocument::default()
    };
    assert_eq!(
        derive_agent_state_with_status(
            Some(&doc),
            horizon_core::AgentProcessLife::Alive,
            false,
            AgentStatus::Working
        ),
        PanelAgentState::Working
    );
    assert_eq!(
        derive_agent_state_with_status(
            Some(&doc),
            horizon_core::AgentProcessLife::Alive,
            false,
            AgentStatus::Idle
        ),
        PanelAgentState::WaitingForInput
    );
    assert_eq!(
        derive_agent_state_with_status(
            Some(&doc),
            horizon_core::AgentProcessLife::NotStarted,
            false,
            AgentStatus::Working
        ),
        PanelAgentState::Starting
    );
    assert_eq!(
        derive_agent_state_with_status(
            Some(&doc),
            horizon_core::AgentProcessLife::Ended,
            false,
            AgentStatus::Working
        ),
        PanelAgentState::Exited
    );
}

#[test]
fn starting_composer_shows_neutral_hint_refuses_send_and_requests_zero_idle_repaints() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("hello while starting").expect("valid draft");

    let mut props = ComposerProps::new("panel-starting-idle");
    props.agent_kind = Some(AgentKind::Claude);
    props.process_life = horizon_core::AgentProcessLife::NotStarted;
    props.active = true;

    // Attempting to submit with Enter in NotStarted emits zero actions and keeps the draft.
    let submit_out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(submit_out.actions.is_empty(), "NotStarted must refuse send");
    assert!(!submit_out.has_focus, "NotStarted composer must not take focus");
    assert_eq!(
        state.draft.text, "hello while starting",
        "NotStarted refusal must not mutate draft"
    );

    // Steady idle frames in NotStarted request zero repaints.
    state.draft.text.clear();
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    for idx in 0..10 {
        let mut full = ctx.run_ui(RawInput::default(), |ui| {
            let _ = crate::conversation_composer::show(ui, &mut state, &props);
        });
        full.textures_delta.clear();
        let repaint_delay = full
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |vo| vo.repaint_delay);
        assert_eq!(
            repaint_delay,
            std::time::Duration::MAX,
            "NotStarted steady frame {idx} must request zero repaints"
        );
    }
}

#[test]
fn post_stop_cooldown_paints_send_disabled_blocks_click_and_gates_enter_only_on_restore() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let _ = state.draft.set_text("restored prompt");

    // 1. Inside cooldown without prompt restore: Send click is blocked (painted disabled),
    //    while Enter still submits normally.
    let mut props = ComposerProps::new("stop_cooldown");
    props.agent_state = AgentState::Idle;
    props.send_click_blocked = true;
    props.enter_submit_blocked = false;
    let initial = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let send_rect = initial.primary_button_rect.expect("send button rect");
    let clicked = run_frame(&ctx, click_at(send_rect.center()), &mut state, &props);
    assert!(
        clicked.actions.is_empty(),
        "Send click must be blocked during post-Stop cooldown, got {:?}",
        clicked.actions
    );
    assert_eq!(state.draft.text, "restored prompt");

    // Enter is unaffected when text was not restored by Stop in the cooldown window.
    state.request_focus();
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let enter_input = RawInput {
        events: vec![
            key_event(Key::Enter, Modifiers::NONE),
            key_release(Key::Enter, Modifiers::NONE),
        ],
        ..RawInput::default()
    };
    let enter_out = run_frame(&ctx, enter_input, &mut state, &props);
    assert!(
        matches!(enter_out.actions.as_slice(), [ComposerAction::Submit { text, .. }] if text == "restored prompt"),
        "Enter must submit when prompt was not restored by Stop, got {:?}",
        enter_out.actions
    );

    // 2. Inside cooldown WITH prompt restored by Stop: both Send click AND Enter are blocked.
    let _ = state.draft.set_text("restored prompt");
    props.enter_submit_blocked = true;
    state.request_focus();
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let enter_blocked_input = RawInput {
        events: vec![
            key_event(Key::Enter, Modifiers::NONE),
            key_release(Key::Enter, Modifiers::NONE),
        ],
        ..RawInput::default()
    };
    let enter_blocked = run_frame(&ctx, enter_blocked_input, &mut state, &props);
    assert!(
        enter_blocked.actions.is_empty(),
        "Enter must be blocked while restored prompt is in post-Stop cooldown, got {:?}",
        enter_blocked.actions
    );
    assert_eq!(state.draft.text, "restored prompt");

    // 3. Any text edit by the person sets `user_edited_text`, which lifts the
    //    Send and Enter blocks of the per-panel StopGuard at once.
    let mut guard = StopGuard::new();
    let t0 = std::time::Instant::now();
    assert_eq!(
        guard.apply_interrupt(InterruptPath::ComposerWhileWorking, Some("Working…"), t0),
        InterruptDecision::WriteAsStop
    );
    guard.note_prompt_restored(t0 + std::time::Duration::from_millis(136));
    assert!(guard.is_send_button_disabled(t0 + std::time::Duration::from_millis(200)));
    assert!(guard.is_enter_submit_blocked(t0 + std::time::Duration::from_millis(200)));

    let edit_input = RawInput {
        events: vec![Event::Text("!".to_owned())],
        ..RawInput::default()
    };
    let edit_out = run_frame(&ctx, edit_input, &mut state, &props);
    assert!(
        edit_out.user_edited_text,
        "typing in the composer must report user_edited_text"
    );
    guard.note_user_text_edit();
    assert!(!guard.is_send_button_disabled(t0 + std::time::Duration::from_millis(200)));
    assert!(!guard.is_enter_submit_blocked(t0 + std::time::Duration::from_millis(200)));
    assert_eq!(
        guard.decide_interrupt(
            InterruptPath::ComposerWhileIdle,
            t0 + std::time::Duration::from_millis(200)
        ),
        InterruptDecision::Swallow,
        "a text edit must not end the Stop window for interrupt-like keys"
    );
}

#[test]
fn clicking_stop_preserves_composer_focus_when_focused_and_does_not_steal_when_unfocused() {
    // 1. Focused composer stays focused across Stop pointer press and release.
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("stop_focus_keep");
    props.agent_kind = Some(AgentKind::Claude);
    props.agent_state = AgentState::Working;

    let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(first.has_focus, "composer must hold focus before Stop click");
    let stop_pos = first.primary_button_rect.expect("stop button rect").center();

    let press_input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        events: vec![
            Event::PointerMoved(stop_pos),
            Event::PointerButton {
                pos: stop_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        ..RawInput::default()
    };
    let pressed = run_frame(&ctx, press_input, &mut state, &props);
    assert!(pressed.has_focus, "composer must keep focus on Stop pointer press");

    let release_input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        events: vec![
            Event::PointerMoved(stop_pos),
            Event::PointerButton {
                pos: stop_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        ..RawInput::default()
    };
    let released = run_frame(&ctx, release_input, &mut state, &props);
    assert_eq!(released.actions, vec![ComposerAction::Interrupt]);
    assert!(released.has_focus, "composer must keep focus on Stop pointer release");

    // 2. Unfocused composer stays unfocused when Stop is clicked.
    state.release_focus(&ctx);
    let unfocused = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(!unfocused.has_focus, "composer must start unfocused");
    let unfocused_stop_pos = unfocused
        .primary_button_rect
        .expect("unfocused stop button rect")
        .center();
    let clicked = run_frame(&ctx, click_at(unfocused_stop_pos), &mut state, &props);
    assert_eq!(clicked.actions, vec![ComposerAction::Interrupt]);
    assert!(
        !clicked.has_focus,
        "clicking Stop when composer was unfocused must not steal focus"
    );
}

#[test]
fn starting_live_rest_and_ended_keep_exact_row_geometry_and_neutral_color() {
    use crate::conversation_composer::FieldText;
    use crate::conversation_view::style::text_layout;
    use crate::theme::{self, ResolvedTheme};

    for theme_mode in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = crate::test_egui::with_theme(theme_mode);
        let expected_dim = theme::FG_DIM();
        let error_red = theme::PALETTE_RED();

        for panel_width in [476.0_f32, 936.0_f32] {
            let layout = text_layout(panel_width, 1.0);
            let field_text = FieldText::for_body_size(layout.body_size, 1.0);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(layout.column_width, 400.0))),
                ..RawInput::default()
            };

            let render_state = |life: horizon_core::AgentProcessLife| {
                let ctx = egui::Context::default();
                ctx.set_visuals(theme::visuals_of(theme_mode));
                let mut state = ComposerWidgetState::new();
                state.release_focus(&ctx);
                let mut props = ComposerProps::new("panel-geometry-check");
                props.agent_kind = Some(AgentKind::Claude);
                props.process_life = life;
                props.active = false;
                props.model_label = Some("Opus 5.5 · high");
                props.panel_height = Some(400.0);
                props.field_text = field_text;
                let mut out = None;
                let mut full = ctx.run_ui(input.clone(), |ui| {
                    out = Some(crate::conversation_composer::show(ui, &mut state, &props));
                });
                full.textures_delta.clear();
                (out.expect("composer output"), full)
            };

            let (starting_out, starting_full) = render_state(horizon_core::AgentProcessLife::NotStarted);
            let (live_out, live_full) = render_state(horizon_core::AgentProcessLife::Alive);
            let (ended_out, _) = render_state(horizon_core::AgentProcessLife::Ended);

            // Exact row geometry parity across Starting, Live empty (at rest), and Ended.
            assert_eq!(starting_out.field_height, field_text.line_height);
            assert_eq!(starting_out.field_height, live_out.field_height);
            assert_eq!(starting_out.field_height, ended_out.field_height);
            assert_eq!(starting_out.drop_rect, live_out.drop_rect);
            assert_eq!(starting_out.drop_rect, ended_out.drop_rect);
            assert_eq!(starting_out.slash_button_rect, live_out.slash_button_rect);
            assert_eq!(starting_out.slash_button_rect, ended_out.slash_button_rect);
            assert_eq!(starting_out.model_chip_rect, live_out.model_chip_rect);
            assert_eq!(starting_out.model_chip_rect, ended_out.model_chip_rect);
            assert_eq!(starting_out.primary_button_rect, live_out.primary_button_rect);
            assert_eq!(starting_out.primary_button_rect, ended_out.primary_button_rect);

            let live_placeholder_color = live_full.shapes.iter().find_map(|clipped| {
                if let egui::Shape::Text(text) = &clipped.shape
                    && text.galley.text() == "Message the agent"
                {
                    Some(text.galley.job.sections[0].format.color)
                } else {
                    None
                }
            });
            let live_placeholder_color = live_placeholder_color.expect("live placeholder shape");

            // Starting placeholder uses neutral hint color at FieldText size (matching live hint),
            // and the disabled model chip uses neutral FG_DIM, never PALETTE_RED.
            let mut found_starting = false;
            let mut found_chip = false;
            for clipped in &starting_full.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    if text.galley.text() == "Starting the agent" {
                        found_starting = true;
                        let section = &text.galley.job.sections[0];
                        assert_eq!(section.format.font_id.size, field_text.size);
                        assert_eq!(section.format.color, live_placeholder_color);
                        assert_ne!(section.format.color, error_red);
                    } else if text.galley.text().starts_with("Opus 5.5") {
                        found_chip = true;
                        let section = &text.galley.job.sections[0];
                        assert_eq!(section.format.color, expected_dim);
                        assert_ne!(section.format.color, error_red);
                    }
                }
            }
            assert!(
                found_starting,
                "expected 'Starting the agent' placeholder at {panel_width} pt in {theme_mode:?}"
            );
            assert!(
                found_chip,
                "expected disabled model chip at {panel_width} pt in {theme_mode:?}"
            );
        }
    }
}

fn waiting_card() -> horizon_conversation::Question {
    horizon_conversation::Question {
        title: "The agent asks 1 question".to_owned(),
        prompt: None,
        options: Vec::new(),
        multi_select: false,
        tabs: vec![horizon_conversation::QuestionTab {
            title: "Which color?".to_owned(),
            answered: false,
        }],
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

fn focused(events: Vec<Event>) -> RawInput {
    RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        events,
        ..RawInput::default()
    }
}

#[test]
fn stop_shows_behind_the_waiting_card_only_while_the_agent_works() {
    let question = waiting_card();
    for draft_text in ["", "Keep this draft"] {
        for works in [true, false] {
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            if !draft_text.is_empty() {
                state.draft.set_text(draft_text).expect("valid draft");
            }
            let mut props = ComposerProps::new("stop_behind_card");
            props.agent_kind = Some(AgentKind::Codex);
            props.agent_state = AgentState::Asking;
            props.question = Some(&question);
            props.stop_behind_card = works;

            let _ = run_frame(&ctx, focused(Vec::new()), &mut state, &props);
            let first = run_frame(&ctx, focused(Vec::new()), &mut state, &props);
            assert_eq!(first.stop_button_visible, works, "draft={draft_text:?}");
            let primary = first.primary_button_rect.expect("primary button");
            let clicked = run_frame(&ctx, click_at(primary.center()), &mut state, &props);
            if works {
                assert_eq!(clicked.actions, [ComposerAction::Interrupt], "draft={draft_text:?}");
            } else if draft_text.is_empty() {
                assert_eq!(clicked.actions, [], "an empty Send does nothing");
            } else {
                assert_eq!(
                    clicked.actions,
                    [ComposerAction::Submit {
                        text: draft_text.to_owned(),
                        attachments: Vec::new()
                    }]
                );
            }
            if works || draft_text.is_empty() {
                assert_eq!(state.draft.text, draft_text, "Stop must keep the draft");
            }
        }
    }
}

#[test]
fn escape_stops_behind_the_waiting_card_and_enter_still_sends() {
    let question = waiting_card();
    for draft_text in ["", "Keep this draft"] {
        for works in [true, false] {
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            if !draft_text.is_empty() {
                state.draft.set_text(draft_text).expect("valid draft");
            }
            let mut props = ComposerProps::new("esc_behind_card");
            props.agent_kind = Some(AgentKind::Codex);
            props.agent_state = AgentState::Asking;
            props.question = Some(&question);
            props.stop_behind_card = works;

            let _ = run_frame(&ctx, focused(Vec::new()), &mut state, &props);
            let _ = run_frame(&ctx, focused(Vec::new()), &mut state, &props);
            let escape = focused(vec![
                key_event(Key::Escape, Modifiers::NONE),
                key_release(Key::Escape, Modifiers::NONE),
            ]);
            let out = run_frame(&ctx, escape, &mut state, &props);
            // With no work to stop the key keeps its earlier path: it goes
            // to the program from an empty field and stays with a draft.
            let expected = match (works, draft_text.is_empty()) {
                (true, _) => vec![ComposerAction::Interrupt],
                (false, true) => vec![ComposerAction::ForwardKey(horizon_conversation::ForwardedKey::Esc)],
                (false, false) => Vec::new(),
            };
            assert_eq!(out.actions, expected, "works={works} draft={draft_text:?}");
            assert_eq!(state.draft.text, draft_text, "Escape must keep the draft");

            if !draft_text.is_empty() {
                let enter = focused(vec![key_event(Key::Enter, Modifiers::NONE)]);
                let sent = run_frame(&ctx, enter, &mut state, &props);
                assert_eq!(
                    sent.actions,
                    [ComposerAction::Submit {
                        text: draft_text.to_owned(),
                        attachments: Vec::new()
                    }],
                    "works={works}"
                );
            }
        }
    }
}

#[test]
fn typing_after_a_swap_continues_at_the_end_of_the_new_draft() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("swap_caret");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let text = |value: &str| RawInput {
        events: vec![Event::Text(value.to_owned())],
        ..RawInput::default()
    };
    let _ = run_frame(&ctx, text("ab"), &mut state, &props);
    state.recover_stopped_prompt("a long stopped message".to_owned(), None);
    assert_eq!(state.draft.text, "ab");
    state.swap_stashed_stopped_draft();
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert_eq!(state.draft.text, "a long stopped message");
    let _ = run_frame(&ctx, text("x"), &mut state, &props);
    assert_eq!(state.draft.text, "a long stopped messagex");
}

#[test]
fn undo_after_a_swap_does_not_bring_the_other_draft_back() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("swap_undo");
    let frame = |state: &mut ComposerWidgetState, time: f64, events: Vec<Event>| {
        let input = RawInput {
            time: Some(time),
            events,
            ..RawInput::default()
        };
        let _ = run_frame(&ctx, input, state, &props);
    };
    frame(&mut state, 0.0, vec![]);
    frame(&mut state, 0.1, vec![]);
    frame(&mut state, 0.2, vec![Event::Text("my draft".into())]);
    frame(&mut state, 1.5, vec![]);
    frame(&mut state, 3.0, vec![]);
    state.recover_stopped_prompt("a stopped message".to_owned(), None);
    state.swap_stashed_stopped_draft();
    frame(&mut state, 3.1, vec![]);
    let undo = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::COMMAND,
    };
    frame(&mut state, 3.2, vec![undo]);
    frame(&mut state, 3.3, vec![]);
    assert_eq!(state.draft.text, "a stopped message");
    assert_eq!(
        state.stashed_stopped_draft().map(|draft| draft.text.as_str()),
        Some("my draft")
    );
}
