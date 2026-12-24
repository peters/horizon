use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{
    AgentState, ComposerAction, ComposerDraft, ComposerKey, KeyInput, PermissionPrompt, PermissionPromptCode,
    PermissionPromptForm, PermissionPromptKind, PermissionPromptOption, Question, QuestionCardForm, QuestionFocus,
    QuestionOption, QuestionReviewAnswer, resolve_key_action,
};
use horizon_core::{ComposerKeyClass, PanelAgentState, plan_composer_key_rule};

use super::{ComposerOutput, ComposerProps, ComposerWidgetState, run_frame, show};
use crate::test_egui::DiscardTextures as _;

struct KeyCase {
    name: &'static str,
    egui_key: Key,
    composer_key: ComposerKey,
    modifiers: Modifiers,
    text: Option<&'static str>,
    key_class: ComposerKeyClass,
}

struct StateCase<'a> {
    name: &'a str,
    agent_state: AgentState,
    alternate_screen: bool,
    question: Option<&'a Question>,
    permission_prompt: Option<&'a PermissionPrompt>,
    panel_state: PanelAgentState,
}

#[derive(Clone, Copy)]
enum SequenceMode {
    ParsedPermission,
    UnknownPermission,
    ChoiceOnlyQuestion,
}

fn sample_parsed_prompt() -> PermissionPrompt {
    PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Do you want to proceed?".to_owned(),
        target: Some("Bash command".to_owned()),
        environment: None,
        description: None,
        fields: Vec::new(),
        code: Some(PermissionPromptCode {
            language: Some("bash".to_owned()),
            text: "rm -rf build_dir".to_owned(),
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
            text: "Proceed? [y/N]".to_owned(),
            truncated: false,
        }),
        options: Vec::new(),
        default_option: None,
    }
}

fn sample_choice_only_question() -> Question {
    Question {
        title: "Pick a target".to_owned(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Linux".to_owned(),
                description: None,
                selected: true,
            },
            QuestionOption {
                label: "macOS".to_owned(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        allow_free_text: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

fn sample_free_text_question() -> Question {
    let mut q = sample_choice_only_question();
    q.allow_free_text = true;
    q
}

fn sample_multi_select_question() -> Question {
    let mut q = sample_choice_only_question();
    q.multi_select = true;
    q
}

fn sample_review_question() -> Question {
    let mut q = sample_choice_only_question();
    q.review = vec![QuestionReviewAnswer {
        question: "Target".to_owned(),
        answer: "Linux".to_owned(),
    }];
    q
}

fn key_input(key: Key, modifiers: Modifiers, text: Option<&str>) -> RawInput {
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
    // Each call represents a distinct tap. A missing release turns the next
    // press of the same key into an auto-repeat, even after editing the draft.
    events.push(Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    });
    RawInput {
        events,
        ..Default::default()
    }
}

fn arm_composer_focus(ctx: &egui::Context, state: &mut ComposerWidgetState, props: &ComposerProps<'_>) {
    // Frame 1 claims focus; frame 2 arms egui's focus-lock filter (`had_focus_last_frame == true`).
    let _ = run_frame(ctx, RawInput::default(), state, props);
    let armed = run_frame(ctx, RawInput::default(), state, props);
    assert!(armed.has_focus, "composer must hold focus after arming frames");
}

fn run_frame_collecting_texts(
    ctx: &egui::Context,
    raw_input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Vec<String>) {
    let mut result = ComposerOutput::default();
    let mut input = raw_input;
    if input.screen_rect.is_none() {
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(820.0, 480.0)));
    }
    let full = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                result = show(ui, state, props);
            });
        })
        .discard_textures();
    let mut texts = Vec::new();
    for clipped in &full.shapes {
        collect_texts(&clipped.shape, &mut texts);
    }
    (result, texts)
}

fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text_shape) => out.push(text_shape.galley.job.text.clone()),
        egui::Shape::Vec(shapes) => {
            for child in shapes {
                collect_texts(child, out);
            }
        }
        _ => {}
    }
}

/// Exact key-consumption predicate of `origin/main`'s `conversation_composer/mod.rs`
/// for an empty draft on a focused, live composer.
fn origin_main_consumed_key(
    key: ComposerKey,
    modifiers: Modifiers,
    agent_state: AgentState,
    question: Option<&Question>,
) -> bool {
    let draft = ComposerDraft::new();
    let input = KeyInput {
        key,
        shift: modifiers.shift,
        ctrl: modifiers.ctrl,
        alt: modifiers.alt,
        command: modifiers.command,
        ime_composing: false,
        cursor_on_first_line: true,
        cursor_on_last_line: true,
    };
    match resolve_key_action(input, &draft, agent_state) {
        Some(ComposerAction::ForwardKey(_) | ComposerAction::Submit { .. } | ComposerAction::InsertNewline) => true,
        Some(ComposerAction::AnswerQuestion { option }) => question.is_some_and(|q| option < q.options.len()),
        _ => false,
    }
}

impl KeyCase {
    const fn new(
        name: &'static str,
        egui_key: Key,
        composer_key: ComposerKey,
        modifiers: Modifiers,
        text: Option<&'static str>,
        key_class: ComposerKeyClass,
    ) -> Self {
        Self {
            name,
            egui_key,
            composer_key,
            modifiers,
            text,
            key_class,
        }
    }
}

const CTRL_C_MODS: Modifiers = Modifiers {
    alt: false,
    ctrl: true,
    shift: false,
    mac_cmd: false,
    command: true,
};

const ALL_KEY_CASES: &[KeyCase] = &[
    KeyCase::new(
        "Enter",
        Key::Enter,
        ComposerKey::Enter,
        Modifiers::NONE,
        None,
        ComposerKeyClass::EnterEmpty,
    ),
    KeyCase::new(
        "Shift+Enter",
        Key::Enter,
        ComposerKey::Enter,
        Modifiers::SHIFT,
        None,
        ComposerKeyClass::ShiftEnterEmpty,
    ),
    KeyCase::new(
        "Escape",
        Key::Escape,
        ComposerKey::Escape,
        Modifiers::NONE,
        None,
        ComposerKeyClass::Esc,
    ),
    KeyCase::new(
        "Tab",
        Key::Tab,
        ComposerKey::Tab,
        Modifiers::NONE,
        None,
        ComposerKeyClass::Tab,
    ),
    KeyCase::new(
        "Shift+Tab",
        Key::Tab,
        ComposerKey::Tab,
        Modifiers::SHIFT,
        None,
        ComposerKeyClass::ShiftTab,
    ),
    KeyCase::new(
        "Space",
        Key::Space,
        ComposerKey::Char(' '),
        Modifiers::NONE,
        Some(" "),
        ComposerKeyClass::SpaceEmpty,
    ),
    KeyCase::new(
        "ArrowUp",
        Key::ArrowUp,
        ComposerKey::Up,
        Modifiers::NONE,
        None,
        ComposerKeyClass::ArrowUpDown,
    ),
    KeyCase::new(
        "ArrowDown",
        Key::ArrowDown,
        ComposerKey::Down,
        Modifiers::NONE,
        None,
        ComposerKeyClass::ArrowUpDown,
    ),
    KeyCase::new(
        "ArrowLeft",
        Key::ArrowLeft,
        ComposerKey::Left,
        Modifiers::NONE,
        None,
        ComposerKeyClass::ArrowLeftRight,
    ),
    KeyCase::new(
        "ArrowRight",
        Key::ArrowRight,
        ComposerKey::Right,
        Modifiers::NONE,
        None,
        ComposerKeyClass::ArrowLeftRight,
    ),
    KeyCase::new(
        "Ctrl+C",
        Key::C,
        ComposerKey::Char('c'),
        CTRL_C_MODS,
        None,
        ComposerKeyClass::CtrlC,
    ),
    KeyCase::new(
        "Num1",
        Key::Num1,
        ComposerKey::Char('1'),
        Modifiers::NONE,
        Some("1"),
        ComposerKeyClass::OptionKey,
    ),
    KeyCase::new(
        "Num2",
        Key::Num2,
        ComposerKey::Char('2'),
        Modifiers::NONE,
        Some("2"),
        ComposerKeyClass::OptionKey,
    ),
    KeyCase::new(
        "A",
        Key::A,
        ComposerKey::Char('a'),
        Modifiers::NONE,
        Some("a"),
        ComposerKeyClass::DraftEdit,
    ),
];

fn live_state_cases<'a>(
    parsed_prompt: &'a PermissionPrompt,
    unknown_prompt: &'a PermissionPrompt,
    choice_q: &'a Question,
    free_q: &'a Question,
    multi_q: &'a Question,
    review_q: &'a Question,
) -> Vec<StateCase<'a>> {
    vec![
        StateCase {
            name: "WaitingForInput",
            agent_state: AgentState::Idle,
            alternate_screen: false,
            question: None,
            permission_prompt: None,
            panel_state: PanelAgentState::WaitingForInput,
        },
        StateCase {
            name: "Working",
            agent_state: AgentState::Working,
            alternate_screen: false,
            question: None,
            permission_prompt: None,
            panel_state: PanelAgentState::Working,
        },
        StateCase {
            name: "PermissionOpen(Parsed)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: None,
            permission_prompt: Some(parsed_prompt),
            panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(parsed_prompt)),
        },
        StateCase {
            name: "PermissionOpen(Unknown)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: None,
            permission_prompt: Some(unknown_prompt),
            panel_state: PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
        },
        StateCase {
            name: "QuestionOpen(SingleSelect choice-only)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: Some(choice_q),
            permission_prompt: None,
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::from_question(choice_q)),
        },
        StateCase {
            name: "QuestionOpen(SingleSelect free-text)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: Some(free_q),
            permission_prompt: None,
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::from_question(free_q)),
        },
        StateCase {
            name: "QuestionOpen(MultiSelect)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: Some(multi_q),
            permission_prompt: None,
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::from_question(multi_q)),
        },
        StateCase {
            name: "QuestionOpen(Review)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: Some(review_q),
            permission_prompt: None,
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::from_question(review_q)),
        },
        StateCase {
            name: "QuestionOpen(Fallback)",
            agent_state: AgentState::Asking,
            alternate_screen: false,
            question: None,
            permission_prompt: None,
            panel_state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        },
        StateCase {
            name: "AlternateScreen",
            agent_state: AgentState::Idle,
            alternate_screen: true,
            question: None,
            permission_prompt: None,
            panel_state: PanelAgentState::AlternateScreen,
        },
    ]
}

/// Run both the `origin/main` consumption rule and the new handler over the same
/// key list across every live composer state: every key that `origin/main`
/// consumed must remain consumed (never leaking into `state.draft.text`).
#[test]
fn every_key_consumed_on_origin_main_remains_consumed_in_new_handler() {
    let parsed_prompt = sample_parsed_prompt();
    let unknown_prompt = sample_unknown_prompt();
    let choice_q = sample_choice_only_question();
    let free_q = sample_free_text_question();
    let multi_q = sample_multi_select_question();
    let review_q = sample_review_question();

    let states = live_state_cases(&parsed_prompt, &unknown_prompt, &choice_q, &free_q, &multi_q, &review_q);

    for sc in &states {
        for kc in ALL_KEY_CASES {
            let old_consumed = origin_main_consumed_key(kc.composer_key, kc.modifiers, sc.agent_state, sc.question);
            let new_rule = plan_composer_key_rule(kc.key_class, sc.panel_state);

            if old_consumed {
                assert!(
                    new_rule.consume,
                    "regression vs origin/main: {} in {} was consumed on origin/main but new rule has consume=false ({new_rule:?})",
                    kc.name, sc.name
                );
            }

            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            let mut props = ComposerProps::new("cmp");
            props.agent_state = sc.agent_state;
            props.alternate_screen = sc.alternate_screen;
            props.question = sc.question;
            props.permission_prompt = sc.permission_prompt;

            arm_composer_focus(&ctx, &mut state, &props);
            let _ = run_frame(&ctx, key_input(kc.egui_key, kc.modifiers, kc.text), &mut state, &props);

            if !new_rule.may_change_draft {
                assert!(
                    state.draft.text.is_empty(),
                    "{} in {} has may_change_draft=false but mutated draft to {:?}",
                    kc.name,
                    sc.name,
                    state.draft.text
                );
            }
        }
    }
}

struct SequenceExpectation {
    mode_name: &'static str,
    opt0: Vec<ComposerAction>,
    opt1: Vec<ComposerAction>,
    has_options: bool,
}

fn expectation_for(mode: SequenceMode) -> SequenceExpectation {
    match mode {
        SequenceMode::ParsedPermission => SequenceExpectation {
            mode_name: "parsed_permission",
            opt0: vec![ComposerAction::AnswerPermission { option: 0 }],
            opt1: vec![ComposerAction::AnswerPermission { option: 1 }],
            has_options: true,
        },
        SequenceMode::UnknownPermission => SequenceExpectation {
            mode_name: "unknown_permission",
            opt0: Vec::new(),
            opt1: Vec::new(),
            has_options: false,
        },
        SequenceMode::ChoiceOnlyQuestion => SequenceExpectation {
            mode_name: "choice_only_question",
            opt0: vec![ComposerAction::AnswerQuestion { option: 0 }],
            opt1: vec![ComposerAction::AnswerQuestion { option: 1 }],
            has_options: true,
        },
    }
}

fn assert_space_then_one(props: &ComposerProps<'_>, exp: &SequenceExpectation) {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    arm_composer_focus(&ctx, &mut state, props);

    let space_out = run_frame(
        &ctx,
        key_input(Key::Space, Modifiers::NONE, Some(" ")),
        &mut state,
        props,
    );
    assert!(
        space_out.actions.is_empty(),
        "{}: Space must emit no action",
        exp.mode_name
    );
    assert!(
        state.draft.text.is_empty(),
        "{}: Space must not leak into draft, got {:?}",
        exp.mode_name,
        state.draft.text
    );

    let one_out = run_frame(
        &ctx,
        key_input(Key::Num1, Modifiers::NONE, Some("1")),
        &mut state,
        props,
    );
    assert_eq!(
        one_out.actions, exp.opt0,
        "{}: 1 after Space must still answer option 0",
        exp.mode_name
    );
    if exp.has_options {
        assert!(
            state.draft.text.is_empty(),
            "{}: option 1 must keep draft empty",
            exp.mode_name
        );
    }
}

fn assert_tab_then_two(props: &ComposerProps<'_>, exp: &SequenceExpectation) {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    arm_composer_focus(&ctx, &mut state, props);

    let tab_out = run_frame(&ctx, key_input(Key::Tab, Modifiers::NONE, None), &mut state, props);
    assert!(tab_out.has_focus, "{}: Tab must keep composer focus", exp.mode_name);
    assert!(tab_out.actions.is_empty(), "{}: Tab must emit no action", exp.mode_name);
    assert!(
        state.draft.text.is_empty(),
        "{}: Tab must not insert \\t into draft, got {:?}",
        exp.mode_name,
        state.draft.text
    );

    let two_out = run_frame(
        &ctx,
        key_input(Key::Num2, Modifiers::NONE, Some("2")),
        &mut state,
        props,
    );
    assert_eq!(
        two_out.actions, exp.opt1,
        "{}: 2 after Tab must still answer option 1",
        exp.mode_name
    );
    if exp.has_options {
        assert!(
            state.draft.text.is_empty(),
            "{}: option 2 must keep draft empty",
            exp.mode_name
        );
    }
}

fn assert_text_and_backspace_then_one(props: &ComposerProps<'_>, exp: &SequenceExpectation) {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    arm_composer_focus(&ctx, &mut state, props);

    let (text_out, texts_with_draft) =
        run_frame_collecting_texts(&ctx, key_input(Key::A, Modifiers::NONE, Some("a")), &mut state, props);
    assert!(
        text_out.actions.is_empty(),
        "{}: typing 'a' emits no action",
        exp.mode_name
    );
    assert_eq!(state.draft.text, "a", "{}: typing 'a' updates draft", exp.mode_name);

    let (_, texts_after_draft) = run_frame_collecting_texts(&ctx, RawInput::default(), &mut state, props);
    let all_texts = [texts_with_draft, texts_after_draft].concat();
    if exp.has_options {
        assert!(
            all_texts
                .iter()
                .any(|t| t.contains("Option keys off while draft has text")),
            "{}: card/hint must visibly state that option keys are off when draft has text: {all_texts:?}",
            exp.mode_name
        );
    }

    let one_in_draft = run_frame(
        &ctx,
        key_input(Key::Num1, Modifiers::NONE, Some("1")),
        &mut state,
        props,
    );
    assert!(
        one_in_draft.actions.is_empty(),
        "{}: 1 while draft has text must not answer",
        exp.mode_name
    );
    assert_eq!(
        state.draft.text, "a1",
        "{}: 1 appends to non-empty draft",
        exp.mode_name
    );

    let _ = run_frame(
        &ctx,
        key_input(Key::Backspace, Modifiers::NONE, None),
        &mut state,
        props,
    );
    assert_eq!(state.draft.text, "a");
    let _ = run_frame(
        &ctx,
        key_input(Key::Backspace, Modifiers::NONE, None),
        &mut state,
        props,
    );
    assert!(
        state.draft.text.is_empty(),
        "{}: Backspace must empty draft",
        exp.mode_name
    );

    let (_, texts_after_clear) = run_frame_collecting_texts(&ctx, RawInput::default(), &mut state, props);
    assert!(
        texts_after_clear.iter().all(|t| !t.contains("Option keys off")),
        "{}: empty draft must clear the option-keys-off notice: {texts_after_clear:?}",
        exp.mode_name
    );

    let one_after_bs = run_frame(
        &ctx,
        key_input(Key::Num1, Modifiers::NONE, Some("1")),
        &mut state,
        props,
    );
    assert_eq!(
        one_after_bs.actions, exp.opt0,
        "{}: 1 after Backspace to empty must answer option 0",
        exp.mode_name
    );
}

fn assert_whitespace_paste_then_one(props: &ComposerProps<'_>, exp: &SequenceExpectation) {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    arm_composer_focus(&ctx, &mut state, props);

    let paste_out = run_frame(
        &ctx,
        RawInput {
            events: vec![Event::Paste("   \t\n ".to_owned())],
            ..Default::default()
        },
        &mut state,
        props,
    );
    assert!(
        paste_out.actions.is_empty(),
        "{}: whitespace paste emits no action",
        exp.mode_name
    );
    assert!(
        state.draft.text.is_empty(),
        "{}: whitespace paste must keep draft empty, got {:?}",
        exp.mode_name,
        state.draft.text
    );

    let one_out = run_frame(
        &ctx,
        key_input(Key::Num1, Modifiers::NONE, Some("1")),
        &mut state,
        props,
    );
    assert_eq!(
        one_out.actions, exp.opt0,
        "{}: 1 after whitespace paste must answer option 0",
        exp.mode_name
    );
}

fn run_key_sequences_for(mode: SequenceMode) {
    let parsed_prompt = sample_parsed_prompt();
    let unknown_prompt = sample_unknown_prompt();
    let choice_q = sample_choice_only_question();
    let exp = expectation_for(mode);

    let mut props = ComposerProps::new(exp.mode_name);
    props.agent_state = AgentState::Asking;
    match mode {
        SequenceMode::ParsedPermission => props.permission_prompt = Some(&parsed_prompt),
        SequenceMode::UnknownPermission => props.permission_prompt = Some(&unknown_prompt),
        SequenceMode::ChoiceOnlyQuestion => props.question = Some(&choice_q),
    }

    assert_space_then_one(&props, &exp);
    assert_tab_then_two(&props, &exp);
    assert_text_and_backspace_then_one(&props, &exp);
    assert_whitespace_paste_then_one(&props, &exp);
}

#[test]
fn key_sequences_parsed_permission_prompt() {
    run_key_sequences_for(SequenceMode::ParsedPermission);
}

#[test]
fn key_sequences_unknown_permission_prompt() {
    run_key_sequences_for(SequenceMode::UnknownPermission);
}

#[test]
fn key_sequences_choice_only_question() {
    run_key_sequences_for(SequenceMode::ChoiceOnlyQuestion);
}

#[test]
fn esc_with_draft_text_closes_overlay_permission_and_question_while_keeping_draft() {
    let overlay = PermissionPrompt {
        kind: PermissionPromptKind::AgentOverlay,
        title: "Settings".to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: Vec::new(),
        default_option: None,
    };
    let parsed_prompt = sample_parsed_prompt();
    let unknown_prompt = sample_unknown_prompt();
    let choice_q = sample_choice_only_question();
    let fallback_q = Question {
        title: "Question".to_owned(),
        prompt: Some("Ask  Tide time   Weather   Submit".to_owned()),
        options: Vec::new(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    };

    let asking_cases: [(&str, Option<&PermissionPrompt>, Option<&Question>); 5] = [
        ("overlay", Some(&overlay), None),
        ("parsed_permission", Some(&parsed_prompt), None),
        ("unknown_permission", Some(&unknown_prompt), None),
        ("choice_question", None, Some(&choice_q)),
        ("fallback_question", None, Some(&fallback_q)),
    ];

    for (name, prompt, question) in asking_cases {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("unsent draft").expect("draft");
        state.request_focus();
        let id = format!("esc_draft_{name}");
        let mut props = ComposerProps::new(&id);
        props.agent_state = AgentState::Asking;
        props.permission_prompt = prompt;
        props.question = question;

        arm_composer_focus(&ctx, &mut state, &props);
        let out = run_frame(&ctx, key_input(Key::Escape, Modifiers::NONE, None), &mut state, &props);
        assert_eq!(
            out.actions,
            vec![ComposerAction::ForwardKey(horizon_conversation::ForwardedKey::Esc)],
            "{name}: Esc with draft text must close the open prompt/menu"
        );
        assert_eq!(
            state.draft.text, "unsent draft",
            "{name}: Esc must keep the composer draft intact"
        );
    }

    // Negative case: Idle with a non-empty draft keeps Esc local.
    {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("unsent draft").expect("draft");
        state.request_focus();
        let mut props = ComposerProps::new("esc_draft_neg_idle");
        props.agent_state = AgentState::Idle;

        arm_composer_focus(&ctx, &mut state, &props);
        let out = run_frame(&ctx, key_input(Key::Escape, Modifiers::NONE, None), &mut state, &props);
        assert!(
            out.actions.is_empty(),
            "idle: Esc with non-empty draft must not write to PTY when no prompt/menu is open"
        );
        assert_eq!(state.draft.text, "unsent draft");
    }

    // Working with a non-empty draft interrupts without losing the draft.
    {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("unsent draft").expect("draft");
        state.request_focus();
        let mut props = ComposerProps::new("esc_draft_working");
        props.agent_state = AgentState::Working;

        arm_composer_focus(&ctx, &mut state, &props);
        let out = run_frame(&ctx, key_input(Key::Escape, Modifiers::NONE, None), &mut state, &props);
        assert_eq!(
            out.actions,
            vec![ComposerAction::Interrupt],
            "working: Esc with non-empty draft must interrupt the running turn"
        );
        assert_eq!(state.draft.text, "unsent draft");
    }
}

#[test]
fn undo_after_a_send_does_not_bring_the_sent_message_back() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("undo_after_send");
    let mut send = |time: f64, events: Vec<Event>| {
        let input = RawInput {
            time: Some(time),
            events,
            ..RawInput::default()
        };
        let out = run_frame(&ctx, input, &mut state, &props);
        (out.actions, state.draft.text.clone())
    };
    let press = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let _ = send(0.0, vec![]);
    let _ = send(0.1, vec![]);
    let _ = send(0.2, vec![Event::Text("hello".into())]);
    let _ = send(1.0, vec![]);
    let _ = send(2.0, vec![]);
    let (actions, draft) = send(2.1, vec![press(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(actions[..], [ComposerAction::Submit { .. }]));
    assert_eq!(draft, "");
    let _ = send(2.2, vec![]);
    let _ = send(2.5, vec![press(Key::Z, Modifiers::CTRL | Modifiers::COMMAND)]);
    let (_, draft) = send(2.6, vec![]);
    assert_eq!(draft, "", "the sent message must not come back");
}
