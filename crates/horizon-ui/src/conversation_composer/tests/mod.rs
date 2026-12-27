mod answer_sign;
mod attachment_thumbnails;
mod card_space;
mod choice_confirm;
mod clear_context;
mod drops;
mod field_text;
mod focus_height;
mod frame_cost_draft;
mod history_steps;
mod key_sequences;
mod model_picker;
mod model_picker_focus;
mod model_picker_running;
mod option_wrap;
mod prompt_card;
mod prompt_messages_and_combo;
mod server_tool_card;
mod shortcuts;
mod slash_and_model;
mod space_order;
mod stop_control;

use egui::{Event, ImeEvent, Key, Modifiers, MouseWheelUnit, OutputCommand, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{
    AgentState, AssetRef, ComposerAction, ComposerAttachment, ComposerLimits, Question, QuestionFocus, QuestionOption,
};

use super::focus_height::MAX_FIELD_LINES;
use super::{ComposerDropRefusal, ComposerOutput, ComposerProps, ComposerWidgetState, DroppedFileOffer, paint, show};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn run_frame(
    ctx: &egui::Context,
    raw_input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> ComposerOutput {
    run_frame_with_commands(ctx, raw_input, state, props).0
}

fn run_frame_with_commands(
    ctx: &egui::Context,
    raw_input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Vec<OutputCommand>) {
    let mut result = ComposerOutput::default();
    let mut input = raw_input;
    if input.screen_rect.is_none() {
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0)));
    }
    let full = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                result = show(ui, state, props);
            });
        })
        .discard_textures();
    (result, full.platform_output.commands)
}

fn run_frame_with_sibling_buttons(
    ctx: &egui::Context,
    raw_input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Vec<OutputCommand>) {
    let mut result = ComposerOutput::default();
    let mut input = raw_input;
    if input.screen_rect.is_none() {
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0)));
    }
    let full = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = ui.button("Before");
                result = show(ui, state, props);
                let _ = ui.button("After");
            });
        })
        .discard_textures();
    (result, full.platform_output.commands)
}

fn run_two_composers(
    ctx: &egui::Context,
    raw_input: RawInput,
    state_a: &mut ComposerWidgetState,
    props_a: &ComposerProps<'_>,
    state_b: &mut ComposerWidgetState,
    props_b: &ComposerProps<'_>,
) -> (ComposerOutput, ComposerOutput) {
    let mut out_a = ComposerOutput::default();
    let mut out_b = ComposerOutput::default();
    let mut input = raw_input;
    if input.screen_rect.is_none() {
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0)));
    }
    let _ = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.columns(2, |cols| {
                    out_a = show(&mut cols[0], state_a, props_a);
                    out_b = show(&mut cols[1], state_b, props_b);
                });
            });
        })
        .discard_textures();
    (out_a, out_b)
}

fn sample_attachment(name: &str) -> ComposerAttachment {
    ComposerAttachment {
        asset: AssetRef::new(format!("/home/demo/{name}")),
        name: name.to_owned(),
        byte_size: 1024,
        is_image: true,
        upload_percent: None,
    }
}
fn key_event(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn key_release(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    }
}

fn copied_texts(commands: &[OutputCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|cmd| match cmd {
            OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn sample_question() -> Question {
    Question {
        title: "Which harbours should the picker show first?".to_owned(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Nearest to the visitor".to_owned(),
                description: None,
                selected: true,
            },
            QuestionOption {
                label: "Alphabetical".to_owned(),
                description: None,
                selected: false,
            },
            QuestionOption {
                label: "Most viewed this week".to_owned(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

#[test]
fn field_grows_up_to_eight_lines_then_scrolls() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-grow");

    state.draft.set_text("one line").expect("valid");
    let one = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(!one.is_scrolling);

    state.draft.set_text("1\n2\n3\n4").expect("valid");
    let four = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(four.field_height > one.field_height);
    assert!(!four.is_scrolling);

    let twelve_lines = (1..=12).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
    state.draft.set_text(twelve_lines).expect("valid");
    let twelve = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let max_h = f32::from(u8::try_from(MAX_FIELD_LINES).expect("<= 8")) * props.field_text.line_height;
    assert!(twelve.field_height <= max_h);
    assert!(twelve.field_height > four.field_height);
    assert!(twelve.is_scrolling);
}

#[test]
fn stop_button_only_appears_while_working_and_emits_interrupt() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();

    let mut working_props = ComposerProps::new("panel-stop");
    working_props.agent_state = AgentState::Working;
    let first = run_frame(&ctx, RawInput::default(), &mut state, &working_props);
    assert!(first.stop_button_visible);
    let stop_center = first.primary_button_rect.expect("stop rect").center();

    let click_press = RawInput {
        events: vec![
            Event::PointerMoved(stop_center),
            Event::PointerButton {
                pos: stop_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        ..RawInput::default()
    };
    let _ = run_frame(&ctx, click_press, &mut state, &working_props);

    let click_release = RawInput {
        events: vec![Event::PointerButton {
            pos: stop_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        ..RawInput::default()
    };
    let clicked = run_frame(&ctx, click_release, &mut state, &working_props);
    assert_eq!(clicked.actions, vec![ComposerAction::Interrupt]);

    // When idle or asking, Stop button is not shown.
    let mut idle_props = ComposerProps::new("panel-stop");
    idle_props.agent_state = AgentState::Idle;
    let idle_out = run_frame(&ctx, RawInput::default(), &mut state, &idle_props);
    assert!(!idle_out.stop_button_visible);
}

#[test]
fn question_card_answers_with_digit_key_when_asking() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let question = sample_question();
    let mut props = ComposerProps::new("panel-ask");
    props.agent_state = AgentState::Asking;
    props.question = Some(&question);

    // Frame 1 claims focus; frame 2 arms egui's focus-lock filter (`had_focus_last_frame == true`).
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Num2, Modifiers::NONE), Event::Text("2".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(out.actions, vec![ComposerAction::AnswerQuestion { option: 1 }]);
    assert!(state.draft.text.is_empty(), "digit key must not leak into draft");
}

fn sample_mq_tab2_and_review() -> (Question, Question) {
    use horizon_conversation::{QuestionReviewAnswer, QuestionTab};

    let tab2 = Question {
        title: "Sky?".to_owned(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Clear".to_owned(),
                description: None,
                selected: true,
            },
            QuestionOption {
                label: "Foggy".to_owned(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        tabs: vec![
            QuestionTab {
                title: "Tide time".to_owned(),
                answered: true,
            },
            QuestionTab {
                title: "Weather".to_owned(),
                answered: false,
            },
        ],
        active_tab: Some(1),
        review: Vec::new(),
        allow_free_text: true,
        focus: QuestionFocus::Choice,
        cursor: None,
    };
    let review = Question {
        title: "Review your answers".to_owned(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Submit answers".to_owned(),
                description: Some("Tide time: Evening Weather: Foggy".to_owned()),
                selected: true,
            },
            QuestionOption {
                label: "Cancel".to_owned(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        tabs: vec![
            QuestionTab {
                title: "Tide time".to_owned(),
                answered: true,
            },
            QuestionTab {
                title: "Weather".to_owned(),
                answered: true,
            },
        ],
        active_tab: Some(2),
        review: vec![
            QuestionReviewAnswer {
                question: "Tide time".to_owned(),
                answer: "Evening".to_owned(),
            },
            QuestionReviewAnswer {
                question: "Weather".to_owned(),
                answer: "Foggy".to_owned(),
            },
        ],
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    };
    (tab2, review)
}

#[test]
fn multi_question_review_after_option_two_keeps_terminal_cursor_and_blocks_uncertain_enter() {
    use horizon_conversation::ForwardedKey;

    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let (tab2, review) = sample_mq_tab2_and_review();

    let mut props = ComposerProps::new("panel-mq-review");
    props.agent_state = AgentState::Asking;
    props.question = Some(&tab2);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let ans = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Num2, Modifiers::NONE), Event::Text("2".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(ans.actions, vec![ComposerAction::AnswerQuestion { option: 1 }]);

    props.question = Some(&review);
    let enter_out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(
        enter_out.actions,
        vec![ComposerAction::ForwardKey(ForwardedKey::Enter)],
        "Enter on review with proved cursor must forward Enter"
    );

    let mut uncertain_review = review.clone();
    for opt in &mut uncertain_review.options {
        opt.selected = false;
    }
    props.question = Some(&uncertain_review);
    let blocked_enter = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(
        blocked_enter.actions.is_empty(),
        "Enter must not be offered or forwarded when cursor row is uncertain: {:?}",
        blocked_enter.actions
    );
}

#[test]
fn disabled_state_blocks_input_and_ctrl_escape_releases_focus() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-focus");

    let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(first.has_focus);

    let released = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Escape, Modifiers::CTRL)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(released.focus_released);
    assert!(!released.has_focus);

    // Disabled panel ignores Enter even with text in draft.
    state.draft.set_text("hello").expect("valid");
    let mut ended = ComposerProps::new("panel-ended");
    ended.process_life = horizon_core::AgentProcessLife::Ended;
    let ended_out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &ended,
    );
    assert!(ended_out.actions.is_empty());
    assert!(!ended_out.has_focus);
}

#[test]
fn renders_in_night_and_day_themes_with_attachments_and_question() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("Compare these two tables.").expect("valid");
        state
            .draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new("/home/demo/tide.png"),
                name: "tide.png".to_owned(),
                byte_size: 4096,
                is_image: true,
                upload_percent: None,
            })
            .expect("valid");
        state
            .draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new("/home/demo/tides.pdf"),
                name: "tides.pdf".to_owned(),
                byte_size: 8192,
                is_image: false,
                upload_percent: Some(62),
            })
            .expect("valid");

        let question = sample_question();
        let mut props = ComposerProps::new("panel-theme");
        props.agent_state = AgentState::Asking;
        props.model_label = Some("Opus 5.5 · high");
        props.question = Some(&question);

        let out = run_frame(&ctx, RawInput::default(), &mut state, &props);
        assert!(out.field_height >= props.field_text.line_height);
    }
}

#[test]
fn multibyte_paste_and_ime_commit_enforce_byte_limit_at_char_boundary() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-multibyte");

    // Claim focus and arm focus-lock filter.
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Fill draft to MAX_DRAFT_BYTES - 2 using 3-byte characters + 1 ASCII byte.
    let mut near_limit = "日".repeat((ComposerLimits::MAX_DRAFT_BYTES - 2) / 3);
    while near_limit.len() < ComposerLimits::MAX_DRAFT_BYTES - 2 {
        near_limit.push('a');
    }
    assert_eq!(near_limit.len(), ComposerLimits::MAX_DRAFT_BYTES - 2);
    state.draft.set_text(near_limit).expect("fits in limit");

    // Paste a 3-byte char followed by ASCII: crossing the limit in the middle of '日'
    // must insert nothing rather than splitting the character or exceeding the byte limit.
    let paste_mid_char = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Paste("日a".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(state.draft.text.len(), ComposerLimits::MAX_DRAFT_BYTES - 2);
    assert!(paste_mid_char.submit_error.is_some());

    // Paste 2 ASCII bytes to hit the exact byte limit, then verify 1 more byte is blocked.
    let _ = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Paste("xy".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(state.draft.text.len(), ComposerLimits::MAX_DRAFT_BYTES);

    let typed_over = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Text("z".to_owned())],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert_eq!(state.draft.text.len(), ComposerLimits::MAX_DRAFT_BYTES);
    assert!(typed_over.submit_error.is_some());

    // Shift+Enter at the byte limit must not emit InsertNewline or exceed the limit.
    let newline_over = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::SHIFT)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(newline_over.actions.is_empty());
    assert_eq!(state.draft.text.len(), ComposerLimits::MAX_DRAFT_BYTES);
    assert!(newline_over.submit_error.is_some());

    // Fresh composer: paste 100,000 3-byte characters (300,000 bytes) via Paste and IME Commit.
    let mut state2 = ComposerWidgetState::new();
    let props2 = ComposerProps::new("panel-multibyte-2");
    let _ = run_frame(&ctx, RawInput::default(), &mut state2, &props2);
    let _ = run_frame(&ctx, RawInput::default(), &mut state2, &props2);
    let big_cjk = "日".repeat(100_000);
    let pasted_big = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Paste(big_cjk.clone())],
            ..RawInput::default()
        },
        &mut state2,
        &props2,
    );
    assert!(state2.draft.text.len() <= ComposerLimits::MAX_DRAFT_BYTES);
    assert_eq!(state2.draft.text.len(), (ComposerLimits::MAX_DRAFT_BYTES / 3) * 3);
    assert!(pasted_big.submit_error.is_some());

    // IME commit crossing the limit is also clamped in bytes.
    state2
        .draft
        .set_text("a".repeat(ComposerLimits::MAX_DRAFT_BYTES - 4))
        .expect("valid");
    let ime_out = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Ime(ImeEvent::Commit("日日".to_owned()))],
            ..RawInput::default()
        },
        &mut state2,
        &props2,
    );
    assert_eq!(state2.draft.text.len(), ComposerLimits::MAX_DRAFT_BYTES - 1);
    assert!(ime_out.submit_error.is_some());
}

#[test]
fn failed_submit_preserves_draft_history_and_shows_error_reason() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-unplannable");

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    // Oversized text (one byte over limit) must not be cleared or added to history on Enter.
    let mut one_over = "日".repeat(ComposerLimits::MAX_DRAFT_BYTES / 3);
    one_over.push_str("ab");
    assert_eq!(one_over.len(), ComposerLimits::MAX_DRAFT_BYTES + 1);
    state.draft.text = one_over.clone();

    let out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(out.actions.is_empty());
    assert_eq!(state.draft.text, one_over);
    assert!(state.history.is_empty());
    assert!(
        out.submit_error
            .as_deref()
            .is_some_and(|msg| msg.contains("exceeds limit")),
        "expected byte-limit reason, got {:?}",
        out.submit_error
    );

    // Too many attachments also keeps draft and attachments intact and blocks extra drops.
    state.draft.text = "keep this draft".to_owned();
    for i in 0..=ComposerLimits::MAX_ATTACHMENTS {
        state.draft.attachments.push(sample_attachment(&format!("att{i}.png")));
    }
    let att_out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(att_out.actions.is_empty());
    assert_eq!(state.draft.text, "keep this draft");
    assert_eq!(state.draft.attachments.len(), ComposerLimits::MAX_ATTACHMENTS + 1);
    assert!(state.history.is_empty());
    assert!(
        att_out
            .submit_error
            .as_deref()
            .is_some_and(|msg| msg.contains("attachment count"))
    );

    // Pressing Up with empty history emits no HistoryPrev action.
    state.draft.attachments.clear();
    state.draft.set_text("hello").expect("valid");
    let up_out = run_frame(
        &ctx,
        RawInput {
            events: vec![key_event(Key::ArrowUp, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state,
        &props,
    );
    assert!(up_out.actions.is_empty());
}

#[test]
fn two_composers_do_not_leak_keys_or_text() {
    let ctx = egui::Context::default();
    let mut state_a = ComposerWidgetState::new();
    let mut state_b = ComposerWidgetState::new();
    let props_a = ComposerProps::new("panel-iso-a");
    let props_b = ComposerProps::new("panel-iso-b");
    state_b.release_focus(&ctx);

    let _ = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    let (init_a, init_b) = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(init_a.has_focus);
    assert!(!init_b.has_focus);

    // Typing and Enter go only to A; B remains untouched.
    let _ = run_two_composers(
        &ctx,
        RawInput {
            events: vec![Event::Text("only for A".to_owned())],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert_eq!(state_a.draft.text, "only for A");
    assert!(state_b.draft.text.is_empty());

    let (sub_a, sub_b) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert_eq!(
        sub_a.actions,
        vec![ComposerAction::Submit {
            text: "only for A".to_owned(),
            attachments: vec![],
        }]
    );
    assert!(sub_b.actions.is_empty());
}

#[test]
fn two_composers_do_not_leak_ime_preedit() {
    let ctx = egui::Context::default();
    let mut state_a = ComposerWidgetState::new();
    let mut state_b = ComposerWidgetState::new();
    let props_a = ComposerProps::new("panel-ime-a");
    let props_b = ComposerProps::new("panel-ime-b");
    state_b.release_focus(&ctx);

    let _ = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    let _ = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );

    // IME preedit while A is focused must not poison B's ime_composing state.
    state_a.draft.set_text("a draft").expect("valid");
    state_b.draft.set_text("b draft").expect("valid");
    let (ime_a, ime_b) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![
                Event::Ime(ImeEvent::Preedit {
                    text: "かんじ".to_owned(),
                    active_range_chars: None,
                }),
                key_event(Key::Enter, Modifiers::NONE),
            ],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(ime_a.actions.is_empty(), "IME preedit must block Enter on A");
    assert!(ime_b.actions.is_empty());
    assert!(!state_b.ime_composing, "unfocused B must not inherit A's IME preedit");

    // Move focus to B: B must submit cleanly and A's IME state must reset.
    state_a.release_focus(&ctx);
    state_b.request_focus();
    let _ = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    let _ = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(!state_a.ime_composing);

    let (after_a, after_b) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE)],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(after_a.actions.is_empty());
    assert_eq!(
        after_b.actions,
        vec![ComposerAction::Submit {
            text: "b draft".to_owned(),
            attachments: vec![],
        }]
    );
}

#[test]
fn two_composers_do_not_leak_scroll() {
    let ctx = egui::Context::default();
    let mut state_a = ComposerWidgetState::new();
    let mut state_b = ComposerWidgetState::new();
    let props_a = ComposerProps::new("panel-scroll-a");
    let props_b = ComposerProps::new("panel-scroll-b");
    state_b.release_focus(&ctx);

    let fourteen_lines = (1..=14).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
    state_a.draft.set_text(fourteen_lines.clone()).expect("valid");
    state_b.draft.set_text(fourteen_lines).expect("valid");
    let (pre_scroll_a, pre_scroll_b) = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(pre_scroll_a.is_scrolling);
    assert!(pre_scroll_b.is_scrolling);

    let scroll_pos = pre_scroll_a.drop_rect.expect("rect A").center();
    let (scrolled_a, scrolled_b) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![
                Event::PointerMoved(scroll_pos),
                Event::MouseWheel {
                    source: egui::MouseWheelSource::Unknown,
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -40.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(scrolled_a.scroll_offset_y > 0.0, "hovered composer A must scroll");
    assert_eq!(
        scrolled_b.scroll_offset_y, 0.0,
        "non-hovered composer B must not scroll"
    );
}
