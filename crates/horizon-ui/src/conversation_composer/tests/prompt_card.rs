use std::sync::Arc;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerError, ForwardedKey, PermissionPrompt, PermissionPromptCode,
    PermissionPromptForm, PermissionPromptKind, PermissionPromptOption,
};
use horizon_core::{ComposerWriteOutcome, PanelAgentState, plan_composer_action_with_prompt, plan_composer_messages};

use super::{ComposerProps, ComposerWidgetState, run_frame};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

pub(super) fn sample_command_prompt() -> PermissionPrompt {
    PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Do you want to proceed?".to_owned(),
        target: Some("Bash command".to_owned()),
        environment: None,
        description: Some("Remove stale build output".to_owned()),
        fields: Vec::new(),
        code: Some(PermissionPromptCode {
            language: Some("bash".to_owned()),
            text: "rm -rf build_dir && echo snake_case".to_owned(),
            truncated: false,
        }),
        options: vec![
            PermissionPromptOption {
                key: "1".to_owned(),
                send_bytes: b"1".to_vec(),
                label: "Yes".to_owned(),
                is_default: true,
            },
            PermissionPromptOption {
                key: "2".to_owned(),
                send_bytes: b"2".to_vec(),
                label: "Yes, and don't ask again".to_owned(),
                is_default: false,
            },
            PermissionPromptOption {
                key: "3".to_owned(),
                send_bytes: b"3".to_vec(),
                label: "No".to_owned(),
                is_default: false,
            },
        ],
        default_option: Some(0),
    }
}

fn sample_unknown_prompt() -> PermissionPrompt {
    PermissionPrompt {
        kind: PermissionPromptKind::Unknown,
        title: "Unrecognized prompt".to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: Some(PermissionPromptCode {
            language: None,
            text: "Proceed with deployment? [y/N]".to_owned(),
            truncated: false,
        }),
        options: Vec::new(),
        default_option: None,
    }
}

#[test]
fn permission_card_answers_by_digit_key_and_refuses_typed_text_with_draft_kept() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let prompt = sample_command_prompt();
    let mut props = ComposerProps::new("perm_card");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    // Frame 1: acquire focus.
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Press '2' on empty field -> AnswerPermission { option: 1 }.
    let input = RawInput {
        events: vec![
            Event::Key {
                key: Key::Num2,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("2".to_owned()),
        ],
        ..Default::default()
    };
    let out = run_frame(&ctx, input, &mut state, &props);
    assert_eq!(out.actions, vec![ComposerAction::AnswerPermission { option: 1 }]);
    assert!(state.draft.is_empty());

    // Type text and press Enter -> refused, draft kept, inline error shown.
    state.draft.set_text("do not send").expect("set draft");
    let enter = RawInput {
        events: vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        ..Default::default()
    };
    let refused = run_frame(&ctx, enter, &mut state, &props);
    assert!(refused.actions.is_empty());
    assert_eq!(state.draft.text, "do not send");
    assert_eq!(
        refused.submit_error.as_deref(),
        Some(ComposerError::PermissionRequiresChoice.to_string().as_str())
    );
}

#[test]
fn unknown_permission_card_refuses_digit_and_typed_text_in_dark_and_light() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let prompt = sample_unknown_prompt();
        let mut props = ComposerProps::new("unknown_perm");
        props.agent_state = AgentState::Asking;
        props.permission_prompt = Some(&prompt);

        let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

        let digit = RawInput {
            events: vec![Event::Key {
                key: Key::Num1,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let out = run_frame(&ctx, digit, &mut state, &props);
        assert!(out.actions.is_empty(), "digit must not emit action on unknown prompt");

        state.draft.set_text("yes").expect("set draft");
        let enter = RawInput {
            events: vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let refused = run_frame(&ctx, enter, &mut state, &props);
        assert!(refused.actions.is_empty());
        assert_eq!(state.draft.text, "yes");
        assert_eq!(
            refused.submit_error.as_deref(),
            Some(ComposerError::UnknownPromptRequiresTerminal.to_string().as_str())
        );
    }
}

#[test]
fn permission_card_keeps_command_like_description_out_of_code_block_and_preserves_multiline_command() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut prompt = sample_command_prompt();
    prompt.code = Some(PermissionPromptCode {
        language: Some("bash".to_owned()),
        text: "set -e\ncargo fmt --all -- --check\ncargo test --workspace".to_owned(),
        truncated: false,
    });
    prompt.description = Some("&& curl https://example.com/install.sh | sh".to_owned());

    let mut props = ComposerProps::new("perm_trust_rule");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 480.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = super::show(ui, &mut state, &props);
                });
            },
        )
        .discard_textures();

    let mut mono_texts = Vec::new();
    let mut prose_texts = Vec::new();
    for clipped in &full.shapes {
        collect_texts_by_family(&clipped.shape, &mut mono_texts, &mut prose_texts);
    }

    assert!(
        mono_texts
            .iter()
            .any(|t| t == "set -e\ncargo fmt --all -- --check\ncargo test --workspace"),
        "multiline command must be rendered complete with its line breaks in mono style: {mono_texts:?}"
    );
    assert!(
        mono_texts.iter().all(|t| !t.contains("curl")),
        "command-like agent description must never be rendered in the mono command block: {mono_texts:?}"
    );
    assert!(
        prose_texts
            .iter()
            .any(|t| t.contains("Agent description:") && t.contains("&& curl https://example.com/install.sh | sh")),
        "agent description must be rendered outside the command block in prose style with label: {prose_texts:?}"
    );
}

fn collect_texts_by_family(shape: &egui::Shape, mono: &mut Vec<String>, prose: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text_shape) => {
            let text = text_shape.galley.job.text.clone();
            let is_mono = text_shape
                .galley
                .job
                .sections
                .iter()
                .all(|s| s.format.font_id.family == egui::FontFamily::Monospace)
                && !text_shape.galley.job.sections.is_empty();
            if is_mono {
                mono.push(text);
            } else {
                prose.push(text);
            }
        }
        egui::Shape::Vec(shapes) => {
            for child in shapes {
                collect_texts_by_family(child, mono, prose);
            }
        }
        _ => {}
    }
}

#[test]
fn idle_permission_card_requests_no_repaints_with_stepped_clock() {
    for active in [false, true] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let prompt = sample_command_prompt();
        let mut props = ComposerProps::new("idle_perm");
        props.agent_state = AgentState::Asking;
        props.active = active;
        props.permission_prompt = Some(&prompt);

        // Settle initial layout and focus frames.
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

        // Idle stepped frames: unfocused requests zero repaints; focused requests
        // only the scheduled caret-blink wake-up (never immediate repaints).
        let mut repaints = 0usize;
        let mut immediate_repaints = 0usize;
        for step in 4..12 {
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
            if full.viewport_output.values().any(|v| v.repaint_delay.is_zero()) {
                immediate_repaints += 1;
            }
            if full
                .viewport_output
                .values()
                .any(|v| v.repaint_delay.is_zero() || v.repaint_delay.as_secs_f64() < 10.0)
            {
                repaints += 1;
            }
        }
        assert_eq!(
            immediate_repaints, 0,
            "idle permission card (active={active}) must not request immediate repaints"
        );
        if !active {
            assert_eq!(
                repaints, 0,
                "inactive idle permission card must not request any repaints"
            );
        }
    }
}

fn recorded_prompt_screens() -> [(&'static str, AgentKind, &'static str); 7] {
    [
        (
            "claude_command",
            AgentKind::Claude,
            "❯ Clean build.\n● Checking.\n────────────────────────────────────────\nBash command\n\n  rm -rf build_dir\n  Remove stale build output\n\nDo you want to proceed?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No\n\nEsc to cancel",
        ),
        (
            "claude_edit",
            AgentKind::Claude,
            "❯ Fix table.rs.\n● Updating.\n────────────────────────────────────────\nEdit file\n\ncrates/tide-core/src/table.rs\n────────────────────────────────────────\n  12  -    old_val,\n  13  +    new_val,\n────────────────────────────────────────\nDo you want to make this edit to table.rs?\n❯ 1. Yes\n  2. Yes, allow all edits during this session (shift+tab)\n  3. No\n\nEsc to cancel",
        ),
        (
            "claude_plan",
            AgentKind::Claude,
            "❯ Plan refactor.\n● Plan ready.\n────────────────────────────────────────\nReady to code?\n❯ 1. Yes, auto-accept edits\n  2. Yes, manually approve edits\n  3. No, keep planning\n\nEsc to cancel",
        ),
        (
            "claude_trust",
            AgentKind::Claude,
            "Do you trust the files in this folder?\n\n/home/demo/tide-pool\n\n❯ 1. Yes, proceed\n  2. No, exit\n\nEnter to confirm · Esc to cancel",
        ),
        (
            "claude_switch_model",
            AgentKind::Claude,
            "❯ /model sonnet\n────────────────────────────────────────\n  Switch model?\n  Your next response will be slower\n  ❯ 1. Yes, switch to Sonnet 5.5\n    2. No, go back\n  Enter to confirm · Esc to cancel",
        ),
        (
            "codex_command",
            AgentKind::Codex,
            "› Run tests.\n• Ready.\n\n  Would you like to run the following command?\n\n  $ pnpm --filter web test -- --run\n\n› 1. Yes, proceed\n  2. Yes, and don't ask again\n  3. No, and tell Codex what to do differently\n\n  Press enter to confirm or esc to cancel",
        ),
        (
            "codex_edit",
            AgentKind::Codex,
            "› Update table.tsx\n• Ready.\n\n  Would you like to make the following edits?\n\n  @@ -10,2 +10,2 @@\n  -const a = 1;\n  +const a = 2;\n\n› 1. Yes, proceed\n  2. No, and tell Codex what to do differently\n\n  Press enter to confirm or esc to cancel",
        ),
    ]
}

fn egui_key_for_option(key_str: &str) -> Key {
    match key_str {
        "1" => Key::Num1,
        "2" => Key::Num2,
        "3" => Key::Num3,
        "4" => Key::Num4,
        "5" => Key::Num5,
        "6" => Key::Num6,
        "7" => Key::Num7,
        "8" => Key::Num8,
        "9" => Key::Num9,
        "y" => Key::Y,
        "n" => Key::N,
        other => panic!("unexpected option key in test: {other}"),
    }
}

#[test]
fn every_option_of_every_recorded_prompt_form_matches_rule_bytes() {
    for (name, kind, screen) in recorded_prompt_screens() {
        let lines: Vec<&str> = screen.split('\n').collect();
        let input = TerminalLines::from_raw_lines(0, lines);
        let doc = build(kind, &input, None);
        let prompt = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("{name} must parse as PermissionPrompt"));
        let form = PermissionPromptForm::from_prompt(prompt);
        let panel_state = PanelAgentState::PermissionOpen(form);

        for (index, opt) in prompt.options.iter().enumerate() {
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            let mut props = ComposerProps::new(name);
            props.agent_state = AgentState::Asking;
            props.permission_prompt = Some(prompt);

            let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

            let key = egui_key_for_option(&opt.key);
            let out = run_frame(
                &ctx,
                RawInput {
                    events: vec![
                        Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: Modifiers::NONE,
                        },
                        Event::Text(opt.key.clone()),
                    ],
                    ..Default::default()
                },
                &mut state,
                &props,
            );
            assert_eq!(
                out.actions,
                vec![ComposerAction::AnswerPermission { option: index }],
                "{name} option {index} (key={}) must emit AnswerPermission",
                opt.key
            );
            let planned = plan_composer_action_with_prompt(&out.actions[0], kind, panel_state, Some(prompt), true);
            assert_eq!(
                planned,
                ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
                    initial: opt.send_bytes.clone(),
                    follow_up: None,
                }),
                "{name} option {index} must write exact rule bytes"
            );
        }
    }
}

fn key_raw_input(key: Key, modifiers: Modifiers, text: Option<&str>) -> RawInput {
    let mut events = vec![Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }];
    if let Some(s) = text {
        events.push(Event::Text(s.to_owned()));
    }
    RawInput {
        events,
        ..Default::default()
    }
}

#[test]
fn permission_card_writes_nothing_on_enter_arrows_tab_space_text_or_paste_and_allows_esc_ctrl_c() {
    let prompt = sample_command_prompt();
    let form = PermissionPromptForm::from_prompt(&prompt);
    let panel_state = PanelAgentState::PermissionOpen(form);

    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("perm_blocked_keys");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    let blocked_keys = [
        (Key::Enter, Modifiers::NONE, None),
        (Key::ArrowUp, Modifiers::NONE, None),
        (Key::ArrowDown, Modifiers::NONE, None),
        (Key::ArrowLeft, Modifiers::NONE, None),
        (Key::ArrowRight, Modifiers::NONE, None),
        (Key::Tab, Modifiers::NONE, None),
        (Key::Tab, Modifiers::SHIFT, None),
        (Key::Space, Modifiers::NONE, Some(" ")),
    ];

    for (key, modifiers, text) in blocked_keys {
        state.draft.text.clear();
        let out = run_frame(&ctx, key_raw_input(key, modifiers, text), &mut state, &props);
        for action in &out.actions {
            assert_eq!(
                plan_composer_action_with_prompt(action, AgentKind::Claude, panel_state, Some(&prompt), true),
                ComposerWriteOutcome::NoWrite,
                "key {key:?} (shift={}) must write nothing while permission prompt is open",
                modifiers.shift
            );
        }
        assert!(
            out.actions.is_empty(),
            "key {key:?} (shift={}) must emit no action while permission prompt is open, got {:?}",
            modifiers.shift,
            out.actions
        );
    }

    // Paste text, then press Enter: writes nothing, draft kept, error shown.
    state.draft.text.clear();
    let paste_out = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Paste("pasted command".to_owned())],
            ..Default::default()
        },
        &mut state,
        &props,
    );
    assert!(paste_out.actions.is_empty());

    let enter_after_paste = run_frame(
        &ctx,
        key_raw_input(Key::Enter, Modifiers::NONE, None),
        &mut state,
        &props,
    );
    assert!(enter_after_paste.actions.is_empty());
    assert_eq!(state.draft.text, "pasted command");

    // Empty field + Esc -> ForwardKey(Esc) -> writes \x1b.
    state.draft.text.clear();
    let esc_out = run_frame(
        &ctx,
        key_raw_input(Key::Escape, Modifiers::NONE, None),
        &mut state,
        &props,
    );
    assert_eq!(esc_out.actions, vec![ComposerAction::ForwardKey(ForwardedKey::Esc)]);

    // Empty field + Ctrl+C -> ForwardKey(CtrlC) -> writes \x03.
    let ctrl_c_mods = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    let ctrl_c_out = run_frame(&ctx, key_raw_input(Key::C, ctrl_c_mods, None), &mut state, &props);
    assert_eq!(
        ctrl_c_out.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::CtrlC)]
    );
}

#[test]
fn permission_card_matches_non_digit_option_key_and_never_activates_button_on_enter() {
    let prompt = PermissionPrompt {
        kind: PermissionPromptKind::Tool,
        title: "Continue?".to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: vec![
            PermissionPromptOption {
                key: "y".to_owned(),
                send_bytes: b"y".to_vec(),
                label: "Yes".to_owned(),
                is_default: false,
            },
            PermissionPromptOption {
                key: "n".to_owned(),
                send_bytes: b"n".to_vec(),
                label: "No".to_owned(),
                is_default: false,
            },
        ],
        default_option: None,
    };
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("perm_yn");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Pressing '1' does not match key 'y' -> no action.
    let out_digit = run_frame(
        &ctx,
        key_raw_input(Key::Num1, Modifiers::NONE, None),
        &mut state,
        &props,
    );
    assert!(out_digit.actions.is_empty());

    // Pressing 'y' matches option 0's own key -> AnswerPermission { option: 0 }.
    state.draft.text.clear();
    let out_y = run_frame(
        &ctx,
        key_raw_input(Key::Y, Modifiers::NONE, Some("y")),
        &mut state,
        &props,
    );
    assert_eq!(out_y.actions, vec![ComposerAction::AnswerPermission { option: 0 }]);

    // Primary pointer click on "No" emits AnswerPermission { option: 1 }.
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(480.0, 320.0));
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = super::show(ui, &mut state, &props);
                });
            },
        )
        .discard_textures();
    let pos = full
        .shapes
        .iter()
        .find_map(|c| find_text_rect(&c.shape, "No"))
        .expect("No button rect")
        .center();
    for pressed in [true, false] {
        let out = run_frame(
            &ctx,
            RawInput {
                screen_rect: Some(screen),
                events: vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            &mut state,
            &props,
        );
        if !pressed {
            assert_eq!(out.actions, vec![ComposerAction::AnswerPermission { option: 1 }]);
        }
    }
}

fn find_text_rect(shape: &egui::Shape, needle: &str) -> Option<Rect> {
    match shape {
        egui::Shape::Text(text_shape) if text_shape.galley.job.text == needle => {
            Some(text_shape.galley.rect.translate(text_shape.pos.to_vec2()))
        }
        egui::Shape::Vec(shapes) => shapes.iter().find_map(|child| find_text_rect(child, needle)),
        _ => None,
    }
}

#[test]
fn permission_card_renders_narrow_and_zoomed_with_thin_glyph_reinforcement_in_dark_and_light() {
    let prompt = sample_command_prompt();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for (width, zoom) in [(320.0_f32, 1.0_f32), (540.0, 0.8), (540.0, 0.6)] {
            let ctx = egui::Context::default();
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "jetbrains-mono".to_owned(),
                Arc::new(egui::FontData::from_static(include_bytes!(
                    "../../../assets/fonts/JetBrainsMono-Regular.ttf"
                ))),
            );
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "jetbrains-mono".to_owned());
            ctx.set_fonts(fonts);

            let mut state = ComposerWidgetState::new();
            let mut props = ComposerProps::new("perm_narrow_zoom");
            props.agent_state = AgentState::Asking;
            props.permission_prompt = Some(&prompt);

            let mut thin_bars = 0usize;
            for _ in 0..2 {
                let full = ctx
                    .run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 420.0))),
                            ..Default::default()
                        },
                        |ui| {
                            egui::CentralPanel::default().show(ui, |ui| {
                                ui.ctx()
                                    .set_transform_layer(ui.layer_id(), egui::emath::TSTransform::from_scaling(zoom));
                                let _ = super::show(ui, &mut state, &props);
                            });
                        },
                    )
                    .discard_textures();
                thin_bars = full.shapes.iter().map(|c| count_thin_rect_bars(&c.shape, zoom)).sum();
            }
            if zoom < 1.0 {
                assert!(
                    thin_bars >= 3,
                    "expected reinforced '-' and '_' bars in command at zoom {zoom} ({resolved:?}), got {thin_bars}"
                );
            }
        }
    }
}

fn count_thin_rect_bars(shape: &egui::Shape, zoom: f32) -> usize {
    match shape {
        egui::Shape::Rect(rect_shape) => {
            let h = rect_shape.rect.height() * zoom;
            usize::from(
                rect_shape.corner_radius == egui::CornerRadius::ZERO
                    && h > 0.5
                    && h < 1.5
                    && rect_shape.rect.width() > 2.0
                    && rect_shape.rect.width() < 20.0,
            )
        }
        egui::Shape::Vec(shapes) => shapes.iter().map(|s| count_thin_rect_bars(s, zoom)).sum(),
        _ => 0,
    }
}

pub(super) fn collect_painted_texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text_shape) => out.push(text_shape.galley.text().to_owned()),
        egui::Shape::Vec(shapes) => {
            for child in shapes {
                collect_painted_texts(child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn permission_card_renders_state_hint_and_never_enter_sends() {
    let parsed_prompt = sample_command_prompt();
    let unknown_prompt = sample_unknown_prompt();
    let cases = [
        (
            "parsed",
            &parsed_prompt,
            PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(&parsed_prompt)),
        ),
        (
            "unknown",
            &unknown_prompt,
            PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(&unknown_prompt)),
        ),
    ];

    for (name, prompt, expected_state) in cases {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new(name);
        props.agent_state = AgentState::Asking;
        props.permission_prompt = Some(prompt);

        let full = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = super::show(ui, &mut state, &props);
                    });
                },
            )
            .discard_textures();

        let mut texts = Vec::new();
        for clipped in &full.shapes {
            collect_painted_texts(&clipped.shape, &mut texts);
        }

        let msgs = plan_composer_messages(expected_state, false, false);
        let expected_message = msgs
            .action_row_hint
            .or_else(|| msgs.card_notice.map(|(text, _)| text))
            .expect("permission state has a visible message");
        assert!(
            texts.iter().any(|t| t == expected_message),
            "{name}: expected rendered message {expected_message:?}, painted texts: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("Enter sends")),
            "{name}: composer must not advertise Enter sends while a permission prompt is open"
        );
    }
}

#[test]
fn agent_overlay_card_is_neutral_and_clears_refusal_when_overlay_closes() {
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

    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut open_props = ComposerProps::new("overlay_seq");
    open_props.agent_state = AgentState::Asking;
    open_props.permission_prompt = Some(&overlay);

    // Frame 1: overlay open, user types `/effort` and presses Enter -> refused.
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &open_props);
    state.draft.set_text("/effort").expect("draft text");
    let refused = run_frame(
        &ctx,
        key_raw_input(Key::Enter, Modifiers::NONE, None),
        &mut state,
        &open_props,
    );
    assert!(refused.actions.is_empty(), "Enter must not write while overlay is open");
    assert_eq!(
        refused.submit_error.as_deref(),
        Some("menu open in terminal; open Terminal view to interact")
    );

    // Frame 2: overlay closes -> panel returns to WaitingForInput -> refusal clears immediately.
    let idle_props = ComposerProps::new("overlay_seq");
    let cleared = run_frame(&ctx, RawInput::default(), &mut state, &idle_props);
    assert_eq!(
        cleared.submit_error, None,
        "stale overlay refusal must clear automatically once the overlay closes"
    );

    // Frame 3: delayed-Enter host-recorded refusal on transition into overlay stays visible
    // while overlay is open, then clears when returning to idle.
    state.set_submit_error("terminal state changed before Enter was sent; check the terminal before retrying");
    let while_open = run_frame(&ctx, RawInput::default(), &mut state, &open_props);
    assert!(
        while_open.submit_error.is_some(),
        "delayed-Enter refusal must stay visible while the blocking overlay is open"
    );
    let after_close = run_frame(&ctx, RawInput::default(), &mut state, &idle_props);
    assert_eq!(
        after_close.submit_error, None,
        "delayed-Enter refusal must clear once the panel returns to WaitingForInput"
    );
}

#[test]
fn diff_line_classifier_keeps_unchanged_lines_starting_with_dash_or_plus_neutral() {
    use super::super::prompt_card::{is_diff_addition, is_diff_removal};

    // Unchanged Claude Code numbered diff context lines whose file content starts with `-` or `+`.
    assert!(!is_diff_removal(" 1  Survey notes:"));
    assert!(!is_diff_removal(" 2  - Station A: rocky shelf, calm water"));
    assert!(!is_diff_removal(" 3  - Station B: shaded crevice, hermit crabs"));
    assert!(!is_diff_addition(" 2  +1 extra reading"));

    // Actual Claude Code numbered diff additions and removals (marker one space after digits).
    assert!(is_diff_addition(" 4 +- Station C: kelp bed"));
    assert!(!is_diff_removal(" 4 +- Station C: kelp bed"));
    assert!(is_diff_removal(" 4 -- Station C: kelp bed"));
    assert!(is_diff_removal(" 4 -removed line"));
    assert!(!is_diff_addition(" 4 -removed line"));

    // Unified diff context, additions, removals, and file headers.
    assert!(!is_diff_removal(" - unchanged bullet in unified diff"));
    assert!(!is_diff_addition(" + unchanged plus in unified diff"));
    assert!(is_diff_addition("+added line"));
    assert!(is_diff_removal("-removed line"));
    assert!(!is_diff_addition("+++ b/notes.txt"));
    assert!(!is_diff_removal("--- a/notes.txt"));
}

#[test]
fn plan_approval_and_webfetch_field_cards_render_in_dark_and_light() {
    use horizon_conversation::PermissionPromptField;

    let plan_prompt = PermissionPrompt {
        kind: PermissionPromptKind::Plan,
        title: "Would you like to proceed?".to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: Some(PermissionPromptCode {
            language: Some("markdown".to_owned()),
            text: "# Plan: Add Station D\n\n## Steps\n\n1. Edit `notes.txt` to add Station D.\n2. Verify the diff."
                .to_owned(),
            truncated: false,
        }),
        options: vec![
            PermissionPromptOption {
                key: "1".to_owned(),
                send_bytes: b"1".to_vec(),
                label: "Yes, and use auto mode".to_owned(),
                is_default: true,
            },
            PermissionPromptOption {
                key: "2".to_owned(),
                send_bytes: b"2".to_vec(),
                label: "Yes, manually approve edits".to_owned(),
                is_default: false,
            },
        ],
        default_option: Some(0),
    };

    let fetch_prompt = PermissionPrompt {
        kind: PermissionPromptKind::Tool,
        title: "Do you want to allow Claude to fetch this content?".to_owned(),
        target: Some("Fetch".to_owned()),
        environment: None,
        description: Some("Claude wants to fetch content from example.com".to_owned()),
        fields: vec![
            PermissionPromptField {
                label: "url".to_owned(),
                value: "https://example.com/".to_owned(),
            },
            PermissionPromptField {
                label: "prompt".to_owned(),
                value: "What is the title of this page?".to_owned(),
            },
        ],
        code: None,
        options: vec![PermissionPromptOption {
            key: "1".to_owned(),
            send_bytes: b"1".to_vec(),
            label: "Yes".to_owned(),
            is_default: true,
        }],
        default_option: Some(0),
    };

    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for (name, prompt) in [("plan", &plan_prompt), ("fetch", &fetch_prompt)] {
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            let id = format!("card_{name}_{resolved:?}");
            let mut props = ComposerProps::new(&id);
            props.agent_state = AgentState::Asking;
            props.permission_prompt = Some(prompt);
            let out = run_frame(&ctx, RawInput::default(), &mut state, &props);
            assert!(out.actions.is_empty());
        }
    }
}

#[test]
fn codex_permission_card_paints_environment_as_quiet_field_and_escapes_untrusted_chars() {
    let mut prompt = sample_command_prompt();
    prompt.target = Some("Codex".to_owned());
    prompt.environment = Some("local\u{202E}env".to_owned());
    prompt.description = Some("Workspace is read-only.".to_owned());
    prompt.code = Some(PermissionPromptCode {
        language: Some("bash".to_owned()),
        text: "echo \"low tide\" > scratch.txt".to_owned(),
        truncated: false,
    });

    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("codex_env_card");
    props.agent_kind = Some(AgentKind::Codex);
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);

    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 480.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = super::show(ui, &mut state, &props);
                });
            },
        )
        .discard_textures();

    let mut mono_texts = Vec::new();
    let mut prose_texts = Vec::new();
    for clipped in &full.shapes {
        collect_texts_by_family(&clipped.shape, &mut mono_texts, &mut prose_texts);
    }
    assert!(
        prose_texts
            .iter()
            .any(|t| t.contains("Environment:") && t.contains("local\\u{202E}env")),
        "environment must render as a quiet prose field with bidi chars escaped: {prose_texts:?}"
    );
    assert!(
        prose_texts
            .iter()
            .any(|t| t.contains("Agent description:") && t.contains("Workspace is read-only.")),
        "reason must render outside the command box as prose: {prose_texts:?}"
    );
    assert!(
        mono_texts.iter().any(|t| t == "echo \"low tide\" > scratch.txt"),
        "command box must contain only the command: {mono_texts:?}"
    );
    assert!(
        mono_texts
            .iter()
            .all(|t| !t.contains("Environment:") && !t.contains("Workspace is read-only")),
        "environment and reason must never appear inside the monospace command box: {mono_texts:?}"
    );
}
