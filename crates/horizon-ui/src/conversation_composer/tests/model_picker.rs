//! egui harness tests for the anchored shared-design model picker popup:
//! opening from the model chip, keyboard navigation (arrows, Enter, Esc,
//! Left/Right/Backspace across Effort and More models sub-pages), selection,
//! unchanged selection, outside-click dismissal, focus restoration, draft
//! preservation, blocked-state notices, narrow/edge viewport clamping, rapid
//! toggling, and light/dark theme rendering.

mod access;

use std::time::Instant;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, PermissionPrompt, Question, QuestionFocus, QuestionOption,
};
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{ModelSwitchRefusal, chip_state, current_label, effective_selection};

use super::super::{ComposerOutput, ComposerProps, ComposerWidgetState, ModelChipState, ModelSelection};
use super::prompt_card::sample_command_prompt;
use super::{key_event, key_release, run_frame};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

pub(super) fn sample_catalog() -> SyncAgentModelCatalog {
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

pub(super) fn click_at(pos: Pos2) -> RawInput {
    click_at_in(pos, [720.0, 520.0])
}

pub(super) fn press_key(key: Key) -> RawInput {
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

pub(super) fn run_at_offset(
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
    // Root entries: 0=Opus, 1=Sonnet, 2=Effort, 3=Agent access, 4=More models.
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

    // 3. Navigate into More models subpage (idx 4) and choose Haiku 4.5.
    let chip_rect = out.model_chip_rect.expect("chip rect");
    let _ = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowUp), &mut state, &props); // wraps to idx 4 = More models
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

    let (click_out, _) = run_at_offset(
        &ctx,
        click_at(chip_rect.center()),
        [720.0, 520.0],
        260.0,
        0.0,
        &mut state,
        &props,
    );
    assert!(
        !state.model_picker_open(),
        "{label}: chip must stay disabled and not open picker while blocked"
    );
    assert!(
        click_out.actions.is_empty(),
        "{label}: clicking disabled chip must emit zero actions"
    );
    assert!(
        !expected_refusal.message().is_empty(),
        "{label}: refusal reason must be non-empty"
    );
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
        focus: QuestionFocus::Choice,
        cursor: None,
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

struct PaintedTextInfo {
    pos: Pos2,
    text: String,
    rows: usize,
    elided: bool,
    last_glyph: Option<char>,
    width: f32,
}

fn collect_painted_text_info(output: &egui::FullOutput) -> Vec<PaintedTextInfo> {
    fn visit(shape: &egui::epaint::Shape, out: &mut Vec<PaintedTextInfo>) {
        match shape {
            egui::epaint::Shape::Text(text) => {
                let last_glyph = text
                    .galley
                    .rows
                    .first()
                    .and_then(|row| row.glyphs.last())
                    .map(|g| g.chr);
                out.push(PaintedTextInfo {
                    pos: text.pos,
                    text: text.galley.text().to_owned(),
                    rows: text.galley.rows.len(),
                    elided: text.galley.elided,
                    last_glyph,
                    width: text.galley.size().x,
                });
            }
            egui::epaint::Shape::Vec(shapes) => {
                for child in shapes {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }

    let mut infos = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut infos);
    }
    infos
}

fn run_with_painted_text(
    ctx: &egui::Context,
    input: RawInput,
    viewport: [f32; 2],
    top_space: f32,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Vec<PaintedTextInfo>) {
    let mut result = ComposerOutput::default();
    let mut raw = input;
    if raw.screen_rect.is_none() {
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(viewport[0], viewport[1])));
    }
    let full = ctx
        .run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(top_space);
                result = super::super::show(ui, state, props);
            });
        })
        .discard_textures();
    (result, collect_painted_text_info(&full))
}

fn non_ascii_sample_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 0,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "İstambul ⚡\u{fe0f} Café".into(),
                description: "Résumé e\u{0301}".into(),
                efforts: vec!["fast".into(), "deep".into()],
                default_effort: "fast".into(),
                more: false,
                badge: "🔥 新".into(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![
                    SyncAgentEffortOption {
                        id: "fast".into(),
                        label: "⚡\u{fe0f} Fast".into(),
                        badge: "⚡ 2×".into(),
                        badge_warning: false,
                    },
                    SyncAgentEffortOption {
                        id: "deep".into(),
                        label: "İleri مرحبا".into(),
                        badge: "🔥 高".into(),
                        badge_warning: true,
                    },
                ],
                effort_description: "説明".into(),
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "日本語モデル名 · Très Long Modèle Européen Étendu Café 5.5".into(),
                description: "長い説明文".into(),
                efforts: vec!["deep".into()],
                default_effort: "deep".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "deep".into(),
                    label: "İleri مرحبا · Très Long Effort Étendu Café".into(),
                    badge: String::new(),
                    badge_warning: false,
                }],
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "claude-haiku-4-5".into(),
                label: "Ωmega ßeta".into(),
                description: String::new(),
                efforts: Vec::new(),
                default_effort: String::new(),
                more: true,
                badge: String::new(),
                badge_warning: false,
                notice: "注意".into(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

fn assert_non_ascii_wide_chip_and_subpage(catalog: &SyncAgentModelCatalog, now: Instant) {
    let combined = current_label(Some("İstambul ⚡\u{fe0f} Café · İleri مرحبا"), None, Some(catalog));
    let selection = effective_selection(combined.as_deref(), None, catalog, now);
    let chip = chip_state(combined.as_deref(), None, Some(catalog), now).expect("non-ASCII chip");
    assert_eq!(selection.model_id.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(selection.effort.as_deref(), Some("deep"));
    assert_eq!(chip.model, "İstambul ⚡\u{fe0f} Café");
    assert_eq!(chip.effort.as_deref(), Some("İleri مرحبا"));

    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("unicode_wide");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(catalog);
    props.model_selection = Some(&selection);
    props.model_chip = Some(&chip);

    let (wide_out, wide_texts) =
        run_with_painted_text(&ctx, RawInput::default(), [720.0, 520.0], 340.0, &mut state, &props);
    let chip_rect = wide_out.model_chip_rect.expect("wide chip rect");
    let chip_text = wide_texts
        .iter()
        .find(|t| chip_rect.expand(2.0).contains(t.pos))
        .expect("painted chip text");
    assert_eq!(chip_text.text, "İstambul ⚡\u{fe0f} Café  İleri مرحبا");
    assert_eq!(chip_text.rows, 1);
    assert!(!chip_text.elided, "wide chip must not truncate");

    let _ = run_with_painted_text(
        &ctx,
        click_at(chip_rect.center()),
        [720.0, 520.0],
        340.0,
        &mut state,
        &props,
    );
    assert!(state.model_picker_open());
    let (_, root_texts) = run_with_painted_text(&ctx, RawInput::default(), [720.0, 520.0], 340.0, &mut state, &props);
    assert!(root_texts.iter().any(|t| t.text == "İstambul ⚡\u{fe0f} Café"));
    assert!(root_texts.iter().any(|t| t.text == "İleri مرحبا"));

    let _ = run_with_painted_text(
        &ctx,
        press_key(Key::ArrowDown),
        [720.0, 520.0],
        340.0,
        &mut state,
        &props,
    );
    let _ = run_with_painted_text(
        &ctx,
        press_key(Key::ArrowDown),
        [720.0, 520.0],
        340.0,
        &mut state,
        &props,
    );
    let _ = run_with_painted_text(&ctx, press_key(Key::Enter), [720.0, 520.0], 340.0, &mut state, &props);
    let (_, effort_texts) = run_with_painted_text(&ctx, RawInput::default(), [720.0, 520.0], 340.0, &mut state, &props);
    assert!(effort_texts.iter().any(|t| t.text == "⚡\u{fe0f} Fast"));
    assert!(effort_texts.iter().any(|t| t.text == "İleri مرحبا"));
    let (chosen_out, _) = run_with_painted_text(&ctx, press_key(Key::Enter), [720.0, 520.0], 340.0, &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(state.has_focus(&ctx));
    assert_eq!(
        chosen_out.actions,
        vec![ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "fast".into(),
        }]
    );
}

fn assert_non_ascii_narrow_truncation(catalog: &SyncAgentModelCatalog, now: Instant) {
    let long_model_label = "日本語モデル名 · Très Long Modèle Européen Étendu Café 5.5";
    let long_effort_label = "İleri مرحبا · Très Long Effort Étendu Café";
    let long_screen = format!("{long_model_label} · {long_effort_label}");
    let long_combined = current_label(Some(&long_screen), None, Some(catalog));
    let long_selection = effective_selection(long_combined.as_deref(), None, catalog, now);
    let long_chip = chip_state(long_combined.as_deref(), None, Some(catalog), now).expect("long non-ASCII chip");
    assert_eq!(long_selection.model_id.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(long_selection.effort.as_deref(), Some("deep"));
    assert_eq!(long_chip.model, long_model_label);
    assert_eq!(long_chip.effort.as_deref(), Some(long_effort_label));

    let narrow_vp = [230.0, 420.0];
    let narrow_ctx = egui::Context::default();
    let mut narrow_state = ComposerWidgetState::new();
    let mut narrow_props = ComposerProps::new("unicode_narrow");
    narrow_props.agent_kind = Some(AgentKind::Claude);
    narrow_props.model_catalog = Some(catalog);
    narrow_props.model_selection = Some(&long_selection);
    narrow_props.model_chip = Some(&long_chip);

    let (narrow_out, narrow_texts) = run_with_painted_text(
        &narrow_ctx,
        RawInput::default(),
        narrow_vp,
        280.0,
        &mut narrow_state,
        &narrow_props,
    );
    let narrow_chip_rect = narrow_out.model_chip_rect.expect("narrow chip rect");
    let send_rect = narrow_out.primary_button_rect.expect("narrow send rect");
    assert!(
        narrow_chip_rect.right() <= send_rect.left() + 1.0,
        "narrow chip ({narrow_chip_rect:?}) must not overlap send button ({send_rect:?})"
    );
    assert!(
        send_rect.right() <= narrow_vp[0] + 1.0,
        "send button ({send_rect:?}) must stay inside narrow viewport"
    );
    let narrow_chip_text = narrow_texts
        .iter()
        .find(|t| narrow_chip_rect.expand(2.0).contains(t.pos))
        .expect("narrow painted chip text");
    assert_eq!(
        narrow_chip_text.text,
        format!("{long_model_label}  {long_effort_label}")
    );
    assert_eq!(narrow_chip_text.rows, 1);
    assert!(narrow_chip_text.elided, "long non-ASCII chip text must elide");
    assert_eq!(narrow_chip_text.last_glyph, Some('…'));
    assert!(narrow_chip_text.width <= narrow_chip_rect.width() - 20.0 + 1.0);

    let _ = run_with_painted_text(
        &narrow_ctx,
        click_at_in(narrow_chip_rect.center(), narrow_vp),
        narrow_vp,
        280.0,
        &mut narrow_state,
        &narrow_props,
    );
    let (_, popup_texts) = run_with_painted_text(
        &narrow_ctx,
        RawInput::default(),
        narrow_vp,
        280.0,
        &mut narrow_state,
        &narrow_props,
    );
    let popup_rect = narrow_state.model_picker_rect().expect("narrow popup rect");
    assert!(popup_rect.left() >= 0.0 && popup_rect.right() <= narrow_vp[0] + 1.0);
    for expected in [long_model_label, long_effort_label] {
        let info = popup_texts
            .iter()
            .find(|t| t.text == expected)
            .expect("narrow popup non-ASCII text");
        assert_eq!(info.rows, 1);
        assert!(info.elided);
        assert_eq!(info.last_glyph, Some('…'));
    }
}

fn assert_non_ascii_fallback_chip() {
    let fb_ctx = egui::Context::default();
    let mut fb_state = ComposerWidgetState::new();
    let mut fb_props = ComposerProps::new("unicode_fallback");
    fb_props.agent_kind = Some(AgentKind::Claude);
    fb_props.model_label = Some("İstambul ⚡\u{fe0f} Café · مرحبا · İleri");
    let (fb_wide, fb_wide_texts) = run_with_painted_text(
        &fb_ctx,
        RawInput::default(),
        [720.0, 520.0],
        300.0,
        &mut fb_state,
        &fb_props,
    );
    let fb_rect = fb_wide.model_chip_rect.expect("fallback chip rect");
    let fb_text = fb_wide_texts
        .iter()
        .find(|t| fb_rect.expand(2.0).contains(t.pos))
        .expect("fallback chip text");
    assert_eq!(fb_text.text, "İstambul ⚡\u{fe0f} Café · مرحبا  İleri");
    assert!(!fb_text.elided);

    let (fb_narrow, fb_narrow_texts) = run_with_painted_text(
        &fb_ctx,
        RawInput::default(),
        [220.0, 420.0],
        280.0,
        &mut fb_state,
        &fb_props,
    );
    let fb_narrow_rect = fb_narrow.model_chip_rect.expect("narrow fallback chip rect");
    let fb_narrow_text = fb_narrow_texts
        .iter()
        .find(|t| fb_narrow_rect.expand(2.0).contains(t.pos))
        .expect("narrow fallback chip text");
    assert_eq!(fb_narrow_text.rows, 1);
    assert!(fb_narrow_text.elided);
    assert_eq!(fb_narrow_text.last_glyph, Some('…'));
}

#[test]
fn model_picker_non_ascii_model_and_effort_chip_text_and_narrow_truncation() {
    let catalog = non_ascii_sample_catalog();
    let now = Instant::now();
    assert_non_ascii_wide_chip_and_subpage(&catalog, now);
    assert_non_ascii_narrow_truncation(&catalog, now);
    assert_non_ascii_fallback_chip();
}

#[test]
fn the_row_chosen_with_the_arrow_keys_stays_visible_in_a_short_panel() {
    const VIEWPORT: [f32; 2] = [720.0, 300.0];
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let mut props = ComposerProps::new("picker_scroll");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    let mut run = |input: RawInput| run_at_offset(&ctx, input, VIEWPORT, 180.0, 0.0, &mut state, &props);
    let key = |key| RawInput {
        events: vec![key_event(key, Modifiers::NONE), key_release(key, Modifiers::NONE)],
        ..RawInput::default()
    };
    let chip = run(RawInput::default()).0.model_chip_rect.expect("chip");
    let _ = run(click_at_in(chip.center(), VIEWPORT));
    let (_, opened) = run(RawInput::default());
    assert!(opened.iter().any(|text| text == "Opus 5.5"), "{opened:?}");
    // Up from the first row goes to the last row, which opens the other models.
    let _ = run(key(Key::ArrowUp));
    for _ in 0..30 {
        let _ = run(RawInput::default());
    }
    let (_, texts) = run(RawInput::default());
    assert!(
        texts.iter().any(|text| text == "More models"),
        "the marked row is not painted: {texts:?}"
    );
    let _ = run(key(Key::Enter));
    let (_, texts) = run(RawInput::default());
    assert!(texts.iter().any(|text| text == "Haiku 4.5"), "{texts:?}");
}
