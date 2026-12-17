//! Each access hint comes from this frame. No navigation key should reach the agent.

use egui::{Key, RawInput};
use horizon_conversation::reader::input_field::AgentModeLabel;
use horizon_conversation::{AgentKind, AgentState, ComposerAction};

use super::{
    ComposerProps, ComposerWidgetState, ResolvedTheme, press_key, run_at_offset, sample_catalog, sample_command_prompt,
    with_theme,
};

const DRAFT: &str = "Keep the harbour note.";

fn page(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    key: Option<Key>,
) -> Vec<String> {
    let (out, texts) = run_at_offset(
        ctx,
        key.map_or_else(RawInput::default, press_key),
        [720.0, 520.0],
        360.0,
        0.0,
        state,
        props,
    );
    assert!(out.actions.is_empty(), "{key:?}: {:?}", out.actions);
    assert_eq!(state.draft.text, DRAFT);
    texts
}

fn open(ctx: &egui::Context, props: &ComposerProps<'_>) -> ComposerWidgetState {
    let mut state = ComposerWidgetState::new();
    state.draft.set_text(DRAFT).expect("draft");
    state.request_focus();
    page(ctx, &mut state, props, None);
    state.open_model_picker_for_test();
    for key in [Key::ArrowUp, Key::ArrowUp, Key::ArrowRight] {
        page(ctx, &mut state, props, Some(key));
    }
    let texts = page(ctx, &mut state, props, None);
    assert!(texts.iter().any(|text| text == "Access unknown"), "{texts:?}");
    state
}

#[test]
fn the_access_page_forgets_old_mode_labels_and_cancels_without_an_action() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let catalog = sample_catalog();
        let mut props = ComposerProps::new("access_mode");
        props.agent_kind = Some(AgentKind::Claude);
        props.model_catalog = Some(&catalog);
        props.terminal_mode = Some(AgentModeLabel::Plan);
        let mut state = open(&ctx, &props);
        let texts = page(&ctx, &mut state, &props, None);
        assert!(texts.iter().any(|text| text == "Terminal shows Plan."));
        props.terminal_mode = None;
        let texts = page(&ctx, &mut state, &props, None);
        assert!(texts.iter().any(|text| text == "Access unknown"));
        assert!(!texts.iter().any(|text| text.contains("Terminal shows")));
        page(&ctx, &mut state, &props, Some(Key::ArrowLeft));
        let texts = page(&ctx, &mut state, &props, None);
        assert!(texts.iter().any(|text| text == "Agent access"));
        page(&ctx, &mut state, &props, Some(Key::Escape));
        assert!(!state.model_picker_open());
    }
}

#[test]
fn enter_on_the_access_page_does_not_send_a_draft_when_the_panel_changes() {
    let catalog = sample_catalog();
    let prompt = sample_command_prompt();
    for change in ["read-only", "working", "approval", "busy", "lost catalog"] {
        let ctx = egui::Context::default();
        let mut props = ComposerProps::new("access_guard");
        props.agent_kind = Some(AgentKind::Claude);
        props.model_catalog = Some(&catalog);
        let mut state = open(&ctx, &props);
        match change {
            "read-only" => props.model_read_only = true,
            "working" => props.agent_state = AgentState::Working,
            "approval" => {
                props.agent_state = AgentState::Asking;
                props.permission_prompt = Some(&prompt);
            }
            "busy" => props.model_change_pending = true,
            _ => props.model_catalog = None,
        }
        page(&ctx, &mut state, &props, Some(Key::Enter));
        if change != "busy" {
            assert!(!state.model_picker_open(), "{change}");
        }
    }
}

#[test]
fn the_access_page_requires_one_enter_press_and_release_while_available() {
    let catalog = sample_catalog();
    for interrupted in [true, false] {
        let ctx = egui::Context::default();
        let mut props = ComposerProps::new("one_enter");
        props.agent_kind = Some(AgentKind::Claude);
        props.model_catalog = Some(&catalog);
        let mut state = open(&ctx, &props);
        if interrupted {
            let mut press = press_key(Key::Enter);
            let release = press.events.split_off(1);
            let out = super::run_frame(&ctx, press, &mut state, &props);
            assert_eq!(out.actions, Vec::<ComposerAction>::new());
            assert!(state.model_picker_open());
            props.model_change_pending = true;
            page(&ctx, &mut state, &props, None);
            props.model_change_pending = false;
            let lost = RawInput {
                events: release,
                ..RawInput::default()
            };
            let out = super::run_frame(&ctx, lost, &mut state, &props);
            assert_eq!(out.actions, Vec::<ComposerAction>::new());
            assert!(state.model_picker_open());
        }
        let out = super::run_frame(&ctx, press_key(Key::Enter), &mut state, &props);
        assert_eq!(out.actions, vec![ComposerAction::SwitchToTerminal]);
        assert!(!state.model_picker_open());
        assert_eq!(state.draft.text, DRAFT);
    }
}

#[test]
fn the_access_page_never_presents_a_label_for_another_program() {
    for kind in [AgentKind::Codex, AgentKind::Agy] {
        let ctx = egui::Context::default();
        let catalog = sample_catalog();
        let mut props = ComposerProps::new("other_program");
        props.agent_kind = Some(kind);
        props.model_catalog = Some(&catalog);
        props.terminal_mode = Some(AgentModeLabel::Manual);
        let mut state = open(&ctx, &props);
        let texts = page(&ctx, &mut state, &props, None);
        assert!(!texts.iter().any(|text| text.contains("Terminal shows")));
        assert!(!texts.iter().any(|text| text.contains("Shift+Tab")));
        assert_eq!(
            texts.iter().any(|text| text.contains("/permissions")),
            kind == AgentKind::Codex
        );
        page(&ctx, &mut state, &props, Some(Key::Escape));
        assert!(!state.model_picker_open());
    }
}
