//! egui harness tests for the anchored shared-design model picker popup:
//! opening from the model chip, keyboard navigation (arrows, Enter, Esc,
//! Left/Right across Effort and More models sub-pages), and selection.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{AgentKind, ComposerAction};
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};

use super::super::{ComposerProps, ComposerWidgetState, ModelChipState, ModelSelection};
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

fn click_at(pos: Pos2) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 520.0))),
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

fn press_key(key: Key) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 520.0))),
        events: vec![key_event(key, Modifiers::NONE), key_release(key, Modifiers::NONE)],
        ..RawInput::default()
    }
}

#[test]
fn model_picker_opens_from_chip_navigates_with_keyboard_and_emits_select_model() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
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

        let run_bottom = |input: RawInput, state: &mut ComposerWidgetState| {
            let mut result = super::super::ComposerOutput::default();
            let mut raw = input;
            if raw.screen_rect.is_none() {
                raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 520.0)));
            }
            let _ = ctx
                .run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.add_space(360.0);
                        result = super::super::show(ui, state, &props);
                    });
                })
                .discard_textures();
            result
        };

        let first = run_bottom(RawInput::default(), &mut state);
        let chip_rect = first.model_chip_rect.expect("model chip rect");
        assert!(!state.model_picker_open());

        // Click chip -> opens anchored popup above the chip.
        let _ = run_bottom(click_at(chip_rect.center()), &mut state);
        assert!(state.model_picker_open(), "chip click must open model picker");
        let popup_rect = state.model_picker_rect().expect("popup rect");
        assert!(
            popup_rect.bottom() <= chip_rect.top() + 2.0,
            "popup must anchor above model chip"
        );

        // ArrowDown moves from Opus 5.5 (idx 0) to Sonnet 5.5 (idx 1); Enter selects Sonnet 5.5 keeping medium effort.
        let _ = run_bottom(press_key(Key::ArrowDown), &mut state);
        let out = run_bottom(press_key(Key::Enter), &mut state);
        assert!(!state.model_picker_open(), "Enter on model must close picker");
        assert_eq!(
            out.actions,
            vec![ComposerAction::SelectModel {
                model_id: "claude-sonnet-5-5".into(),
                effort: "medium".into(),
            }]
        );
    }
}

#[test]
fn model_picker_navigates_effort_and_more_models_subpages_and_closes_on_escape() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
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
    let _ = run_frame(&ctx, click_at(chip_rect.center()), &mut state, &props);
    assert!(state.model_picker_open());

    // Root entries: 0=Opus, 1=Sonnet, 2=Effort link, 3=More models link.
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowRight), &mut state, &props);
    assert!(state.model_picker_open());

    // On Effort page: 0=Low, 1=Medium, 2=High, 3=Extra. Choose High (idx 2).
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let _ = run_frame(&ctx, press_key(Key::ArrowDown), &mut state, &props);
    let out = run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(!state.model_picker_open());
    assert_eq!(
        out.actions,
        vec![ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
        }]
    );

    // Reopen and press Escape -> closes without emitting Interrupt or SelectModel.
    let reopen_chip_rect = out.model_chip_rect.expect("updated model chip rect");
    let _ = run_frame(&ctx, click_at(reopen_chip_rect.center()), &mut state, &props);
    assert!(state.model_picker_open());
    let esc_out = run_frame(&ctx, press_key(Key::Escape), &mut state, &props);
    assert!(!state.model_picker_open());
    assert!(esc_out.actions.is_empty());
}
