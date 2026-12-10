//! egui harness tests for the anchored shared-design model picker popup:
//! opening from the model chip, keyboard navigation (arrows, Enter, Esc,
//! Left/Right/Backspace across Effort and More models sub-pages), selection,
//! unchanged selection, outside-click dismissal, focus restoration, draft
//! preservation, blocked-state notices, narrow/edge viewport clamping, rapid
//! toggling, and light/dark theme rendering.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{AgentKind, AgentState, ComposerAction, PermissionPrompt, Question, QuestionOption};
use horizon_core::ModelSwitchRefusal;
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};

use super::super::{ComposerOutput, ComposerProps, ComposerWidgetState, ModelChipState, ModelSelection};
use super::prompt_card::sample_command_prompt;
use super::{key_event, key_release, run_frame};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn sample_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 0,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "Opus 5.5".into(),
                description: "Deepest reasoning for complex tasks".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "xhigh".into(),
                    label: "Extra".into(),
                    badge: "High usage".into(),
                    badge_warning: true,
                }],
                effort_description: "Higher effort uses more tokens.".into(),
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: "Recommended".into(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "claude-haiku-4-5".into(),
                label: "Haiku 4.5".into(),
                description: "Lightweight".into(),
                efforts: Vec::new(),
                default_effort: String::new(),
                more: true,
                badge: "Legacy".into(),
                badge_warning: true,
                notice: "Older generation model".into(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

fn click_at_in(pos: Pos2, viewport: [f32; 2]) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(viewport[0], viewport[1]))),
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

fn click_at(pos: Pos2) -> RawInput {
    click_at_in(pos, [720.0, 520.0])
}

fn press_key(key: Key) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 520.0))),
        events: vec![key_event(key, Modifiers::NONE), key_release(key, Modifiers::NONE)],
        ..RawInput::default()
    }
}

fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut texts);
    }
    texts
}

fn collect_shape_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::epaint::Shape::Vec(shapes) => {
            for child in shapes {
                collect_shape_texts(child, out);
            }
        }
        _ => {}
    }
}

fn run_at_offset(
    ctx: &egui::Context,
    input: RawInput,
    viewport: [f32; 2],
    top_space: f32,
    left_space: f32,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Vec<String>) {
    let mut result = ComposerOutput::default();
    let mut raw = input;
    if raw.screen_rect.is_none() {
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(viewport[0], viewport[1])));
    }
    let full = ctx
        .run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(top_space);
                ui.horizontal(|ui| {
                    if left_space > 0.0 {
                        ui.add_space(left_space);
                    }
                    result = super::super::show(ui, state, props);
                });
            });
        })
        .discard_textures();
    let texts = collect_texts(&full);
    (result, texts)
}

fn assert_open_and_select_for_theme(theme: ResolvedTheme) {
    let _guard = with_theme(theme);
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("Keep this tide draft intact").expect("set draft");
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let chip = ModelChipState {
        model: "Opus 5.5".into(),
        effort: Some("Medium".into()),
        is_pending: false,
        is_failed: false,
    };
    let mut props = ComposerProps::new("picker_kbd");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    props.model_chip = Some(&chip);

    let (first, _) = run_at_offset(
        &ctx,
        RawInput::default(),
        [720.0, 520.0],
        360.0,
        0.0,
        &mut state,
        &props,
    );
    let chip_rect = first.model_chip_rect.expect("model chip rect");
    assert!(!state.model_picker_open());

    let (opened_out, _) = run_at_offset(
        &ctx,
        click_at(chip_rect.center()),
        [720.0, 520.0],
        360.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(
        state.model_picker_open(),
        "{theme:?}: chip click must open model picker"
    );
    assert!(opened_out.model_picker_active);
    let _ = run_at_offset(
        &ctx,
        RawInput::default(),
        [720.0, 520.0],
        360.0,
        0.0,
        &mut state,
        &props,
    );
    let popup_rect = state.model_picker_rect().expect("popup rect");
    assert!(
        popup_rect.bottom() <= chip_rect.top() + 2.0,
        "{theme:?}: popup must anchor above model chip"
    );

    let _ = run_at_offset(
        &ctx,
        press_key(Key::ArrowDown),
        [720.0, 520.0],
        360.0,
        0.0,
        &mut state,
        &props,
    );
    let (out, _) = run_at_offset(
        &ctx,
        press_key(Key::Enter),
        [720.0, 520.0],
        360.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(
        !state.model_picker_open(),
        "{theme:?}: Enter on model must close picker"
    );
    assert!(
        out.model_picker_active,
        "{theme:?}: close frame must keep picker active guard"
    );
    assert!(
        state.has_focus(&ctx),
        "{theme:?}: focus must return to the composer after choosing a model"
    );
    assert_eq!(state.draft.text, "Keep this tide draft intact");
    assert_eq!(
        out.actions,
        vec![ComposerAction::SelectModel {
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
        }]
    );
}

#[test]
fn model_picker_opens_from_chip_navigates_with_keyboard_preserves_draft_and_returns_focus_in_both_themes() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        assert_open_and_select_for_theme(theme);
    }
}

#[test]
fn model_picker_navigates_effort_and_more_models_subpages_and_handles_unchanged_and_dismissals() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("harbour note").expect("set draft");
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let mut props = ComposerProps::new("picker_subpages");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);

    let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let chip_rect = first.model_chip_rect.expect("model chip rect");

    // 1. Choosing the already-active model (idx 0 = Opus 5.5) closes with 0 actions and returns focus.
    let _ = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
    assert!(state.model_picker_open());
    let same_out = run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(
        same_out.actions.is_empty(),
        "already-active model must emit zero actions"
    );
    assert!(state.has_focus(&ctx));
    assert_eq!(state.draft.text, "harbour note");

    // 2. Navigate to Effort subpage, back with Backspace, then back into Effort and choose High.
    let chip_rect = same_out.model_chip_rect.expect("chip rect");
    let _ = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
    // Root entries: 0=Opus, 1=Sonnet, 2=Effort link, 3=More models link.
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowRight), &mut state, &props);
    assert!(state.model_picker_open());
    // Backspace returns to root without altering the composer draft.
    let _ = run_frame(&ctx, press_key(Key::Backspace), &mut state, &props);
    assert!(state.model_picker_open());
    assert_eq!(state.draft.text, "harbour note");

    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
    // On Effort page: 0=Low, 1=Medium, 2=High, 3=Extra. Choose High (idx 2).
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let out = run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(state.has_focus(&ctx));
    assert_eq!(
        out.actions,
        vec![ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
        }]
    );

    // 3. Navigate into More models subpage (idx 3) and choose Haiku 4.5.
    let chip_rect = out.model_chip_rect.expect("chip rect");
    let _ = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowUp), &mut state, &props); // wraps to idx 3 = More models
    let _ = run_frame(&ctx, press_key(Key::ArrowRight), &mut state, &props);
    let more_out = run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(!state.model_picker_open());
    assert_eq!(
        more_out.actions,
        vec![ComposerAction::SelectModel {
            model_id: "claude-haiku-4-5".into(),
            effort: String::new(),
        }]
    );

    // 4. Dismiss with Escape -> closes, emits zero actions, returns focus, preserves draft.
    let reopen_chip_rect = more_out.model_chip_rect.expect("updated model chip rect");
    let _ = run_frame(&ctx, click_at(reopen_chip_rect.center()), &mut state, &props);
    assert!(state.model_picker_open());
    let esc_out = run_frame(&ctx, press_key(Key::Escape), &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(esc_out.actions.is_empty());
    assert!(state.has_focus(&ctx));
    assert_eq!(state.draft.text, "harbour note");

    // 5. Dismiss by clicking outside -> closes, emits zero actions, returns focus, preserves draft.
    let reopen_chip_rect = esc_out.model_chip_rect.expect("updated model chip rect");
    let _ = run_frame(&ctx, click_at(reopen_chip_rect.center()), &mut state, &props);
    assert!(state.model_picker_open());
    let outside_out = run_frame(&ctx, click_at(pos2(700.0, 12.0)), &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(outside_out.actions.is_empty());
    assert!(state.has_focus(&ctx));
    assert_eq!(state.draft.text, "harbour note");
}

fn assert_blocked_picker_case(
    label: &str,
    agent_state: AgentState,
    perm: Option<&PermissionPrompt>,
    quest: Option<&Question>,
    catalog: &SyncAgentModelCatalog,
    selection: &ModelSelection,
    expected_refusal: ModelSwitchRefusal,
) {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new(label);
    props.agent_kind = Some(AgentKind::Claude);
    props.agent_state = agent_state;
    props.permission_prompt = perm;
    props.question = quest;
    props.model_catalog = Some(catalog);
    props.model_selection = Some(selection);

    let (first, _) = run_at_offset(
        &ctx,
        RawInput::default(),
        [720.0, 520.0],
        260.0,
        0.0,
        &mut state,
        &props,
    );
    let chip_rect = first.model_chip_rect.expect("model chip rect");

    let _ = run_at_offset(
        &ctx,
        click_at(chip_rect.center()),
        [720.0, 520.0],
        260.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(
        state.model_picker_open(),
        "{label}: chip must open picker to show refusal"
    );
    let (_, open_texts) = run_at_offset(
        &ctx,
        RawInput::default(),
        [720.0, 520.0],
        260.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(
        open_texts.iter().any(|t| t.contains(expected_refusal.message())),
        "{label}: expected block notice {:?} in {:?}",
        expected_refusal.message(),
        open_texts
    );

    let (esc_out, _) = run_at_offset(
        &ctx,
        press_key(Key::Escape),
        [720.0, 520.0],
        260.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(!state.model_picker_open(), "{label}: Esc must close picker");
    assert!(
        esc_out.actions.is_empty(),
        "{label}: Esc closing picker must emit zero actions"
    );
    assert!(state.has_focus(&ctx), "{label}: focus must return to composer");
}

#[test]
fn model_picker_shows_visible_block_notice_while_working_or_card_open_and_esc_does_not_interrupt() {
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let permission = sample_command_prompt();
    let question = Question {
        title: "Which tide station?".into(),
        prompt: None,
        options: vec![
            QuestionOption {
                label: "Bergen".into(),
                description: None,
                selected: false,
            },
            QuestionOption {
                label: "Tromso".into(),
                description: None,
                selected: false,
            },
        ],
        multi_select: false,
        allow_free_text: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
    };

    assert_blocked_picker_case(
        "working",
        AgentState::Working,
        None,
        None,
        &catalog,
        &selection,
        ModelSwitchRefusal::AgentBusy,
    );
    assert_blocked_picker_case(
        "permission",
        AgentState::Asking,
        Some(&permission),
        None,
        &catalog,
        &selection,
        ModelSwitchRefusal::PermissionOpen,
    );
    assert_blocked_picker_case(
        "question",
        AgentState::Asking,
        None,
        Some(&question),
        &catalog,
        &selection,
        ModelSwitchRefusal::QuestionOpen,
    );
}

#[test]
fn model_picker_clamps_inside_narrow_panel_and_near_window_edges() {
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };

    // 1. Narrow panel (280 x 420), chip near bottom -> popup stays strictly inside viewport horizontally & vertically.
    let narrow_vp = [280.0, 420.0];
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("narrow_edge");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    let (first, _) = run_at_offset(&ctx, RawInput::default(), narrow_vp, 280.0, 0.0, &mut state, &props);
    let chip_rect = first.model_chip_rect.expect("narrow chip rect");
    let _ = run_at_offset(
        &ctx,
        click_at_in(chip_rect.center(), narrow_vp),
        narrow_vp,
        280.0,
        0.0,
        &mut state,
        &props,
    );
    let _ = run_at_offset(&ctx, RawInput::default(), narrow_vp, 280.0, 0.0, &mut state, &props);
    let popup_rect = state.model_picker_rect().expect("narrow popup rect");
    assert!(popup_rect.left() >= 0.0, "left edge escaped: {popup_rect:?}");
    assert!(
        popup_rect.right() <= narrow_vp[0] + 1.0,
        "right edge escaped: {popup_rect:?}"
    );
    assert!(popup_rect.top() >= 0.0, "top edge escaped: {popup_rect:?}");
    assert!(
        popup_rect.bottom() <= narrow_vp[1] + 1.0,
        "bottom edge escaped: {popup_rect:?}"
    );

    // 2. Chip near top-right window edge -> popup flips below chip and clamps to right margin.
    let edge_vp = [640.0, 460.0];
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("top_right_edge");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    let (first, _) = run_at_offset(&ctx, RawInput::default(), edge_vp, 8.0, 380.0, &mut state, &props);
    let chip_rect = first.model_chip_rect.expect("edge chip rect");
    let _ = run_at_offset(
        &ctx,
        click_at_in(chip_rect.center(), edge_vp),
        edge_vp,
        8.0,
        380.0,
        &mut state,
        &props,
    );
    let _ = run_at_offset(&ctx, RawInput::default(), edge_vp, 8.0, 380.0, &mut state, &props);
    let popup_rect = state.model_picker_rect().expect("edge popup rect");
    assert!(
        popup_rect.top() >= chip_rect.bottom() - 2.0,
        "popup near top edge must flip below chip: chip={chip_rect:?} popup={popup_rect:?}"
    );
    assert!(
        popup_rect.right() <= edge_vp[0] + 1.0,
        "popup near right edge must stay inside viewport: {popup_rect:?}"
    );
}

#[test]
fn model_picker_survives_ten_rapid_opens_and_closes_without_actions_or_focus_loss() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("steady draft").expect("set draft");
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let mut props = ComposerProps::new("rapid_toggle");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);

    let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let mut chip_rect = first.model_chip_rect.expect("chip rect");

    for cycle in 0..10 {
        let open_out = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
        assert!(state.model_picker_open(), "cycle {cycle}: must open");
        assert!(open_out.actions.is_empty(), "cycle {cycle}: open must emit no actions");

        let close_input = match cycle % 3 {
            0 => press_key(Key::Escape),
            1 => click_at(pos2(700.0, 10.0)),
            _ => click_at(chip_rect.center()),
        };
        let close_out = run_frame(&ctx, close_input, &mut state, &props);
        assert!(!state.model_picker_open(), "cycle {cycle}: must close");
        assert!(
            close_out.actions.is_empty(),
            "cycle {cycle}: close must emit no actions"
        );
        assert!(state.has_focus(&ctx), "cycle {cycle}: focus must return to composer");
        assert_eq!(state.draft.text, "steady draft", "cycle {cycle}: draft must survive");
        chip_rect = close_out.model_chip_rect.expect("chip rect");
    }
}
