//! The model picker row for a running model that the model list does not
//! hold, and the wording when the agent reports no model name.

use egui::{Key, RawInput};
use horizon_conversation::AgentKind;

use super::super::model_picker::{MODEL_NOT_REPORTED_TEXT, RUNNING_MODEL_DETAIL_TEXT};
use super::super::{ComposerProps, ComposerWidgetState, ModelSelection};
use super::model_picker::{click_at, press_key, run_at_offset, sample_catalog};

const VIEWPORT: [f32; 2] = [720.0, 520.0];
const TOP_SPACE: f32 = 360.0;

fn frame(
    ctx: &egui::Context,
    input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (super::super::ComposerOutput, Vec<String>) {
    run_at_offset(ctx, input, VIEWPORT, TOP_SPACE, 0.0, state, props)
}

fn open_picker(ctx: &egui::Context, state: &mut ComposerWidgetState, props: &ComposerProps<'_>) -> Vec<String> {
    let (first, _) = frame(ctx, RawInput::default(), state, props);
    let chip_rect = first.model_chip_rect.expect("model chip rect");
    let _ = frame(ctx, click_at(chip_rect.center()), state, props);
    assert!(state.model_picker_open(), "the chip click must open the picker");
    let (_, texts) = frame(ctx, RawInput::default(), state, props);
    texts
}

fn count(texts: &[String], needle: &str) -> usize {
    texts.iter().filter(|text| text.contains(needle)).count()
}

#[test]
fn running_model_outside_the_list_gets_the_first_row_marked_current() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("Marker").expect("set draft");
    let catalog = sample_catalog();
    let selection = ModelSelection::default();
    let mut props = ComposerProps::new("picker_running");
    props.agent_kind = Some(AgentKind::Codex);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    props.model_label = Some("tern-9-mini · low");

    let texts = open_picker(&ctx, &mut state, &props);

    assert_eq!(
        count(&texts, "tern-9-mini"),
        2,
        "the chip and the first picker row must both name the running model: {texts:?}"
    );
    assert_eq!(count(&texts, RUNNING_MODEL_DETAIL_TEXT), 1, "{texts:?}");
    assert_eq!(count(&texts, MODEL_NOT_REPORTED_TEXT), 0, "{texts:?}");
    assert_eq!(count(&texts, "unknown"), 0, "{texts:?}");
    let running_at = texts
        .iter()
        .position(|text| text.contains(RUNNING_MODEL_DETAIL_TEXT))
        .expect("running row");
    let first_listed_at = texts
        .iter()
        .position(|text| text.contains("Opus 5.5"))
        .expect("first listed model");
    assert!(
        running_at < first_listed_at,
        "the running model row must come before the listed models: {texts:?}"
    );

    // The first row is the highlighted row. Enter on the running model changes nothing.
    let (out, _) = frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(
        !state.model_picker_open(),
        "Enter on the running model must close the picker"
    );
    assert!(
        out.actions.is_empty(),
        "the running model row must select nothing: {:?}",
        out.actions
    );
    assert_eq!(state.draft.text, "Marker");
    assert!(state.has_focus(&ctx), "focus must return to the composer");
}

#[test]
fn listed_model_gets_no_running_row() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let catalog = sample_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let mut props = ComposerProps::new("picker_listed");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    props.model_label = Some("Opus 5.5 · Medium");

    let texts = open_picker(&ctx, &mut state, &props);

    assert_eq!(count(&texts, RUNNING_MODEL_DETAIL_TEXT), 0, "{texts:?}");
    assert_eq!(count(&texts, MODEL_NOT_REPORTED_TEXT), 0, "{texts:?}");
}

#[test]
fn no_model_name_shows_model_not_reported_and_no_current_row() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let catalog = sample_catalog();
    let selection = ModelSelection::default();
    let mut props = ComposerProps::new("picker_unreported");
    props.agent_kind = Some(AgentKind::Codex);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);

    let texts = open_picker(&ctx, &mut state, &props);

    assert_eq!(count(&texts, MODEL_NOT_REPORTED_TEXT), 1, "{texts:?}");
    assert_eq!(count(&texts, RUNNING_MODEL_DETAIL_TEXT), 0, "{texts:?}");
    assert_eq!(count(&texts, "unknown"), 0, "{texts:?}");

    // No row is the current one. Enter on the first row goes on with that
    // model: it sends the choice or opens the effort page. Enter on a running
    // model row closes the picker with no action instead.
    let (out, _) = frame(&ctx, press_key(Key::Enter), &mut state, &props);
    assert!(
        state.model_picker_open() || !out.actions.is_empty(),
        "the first listed model must be selectable: {:?}",
        out.actions
    );
}
