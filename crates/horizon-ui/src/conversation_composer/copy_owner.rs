//! Who gets the copy shortcut: the selected transcript text or the agent.

use egui::text_selection::LabelSelectionState;
use egui::{Event, ImeEvent, InputState, Key, Modifiers, PointerButton, Ui};

/// Whether a transcript selection owns the copy shortcut. egui keeps one label
/// selection per window, so this is also `true` for a selection in another
/// visible panel.
pub(crate) fn owns_copy_shortcut(ctx: &egui::Context) -> bool {
    ctx.plugin_or_default::<ChosenText>().lock().chosen || has_label_selection(ctx)
}

fn has_label_selection(ctx: &egui::Context) -> bool {
    ctx.plugin::<LabelSelectionState>().lock().has_selection()
}

/// Remembers that a person selected text and did not end that selection.
///
/// egui drops a selection when the label at one of its ends is not painted,
/// so a scroll or new text can remove it. The person did not do that, and on
/// Linux the next copy shortcut would then be an interrupt for the agent.
#[derive(Default)]
struct ChosenText {
    chosen: bool,
}

impl egui::Plugin for ChosenText {
    fn debug_name(&self) -> &'static str {
        "ConversationChosenText"
    }

    /// The composer consumes the keys that it handles, so read them before it does.
    fn on_begin_pass(&mut self, ui: &mut Ui) {
        if ui.input(|input| input.events.iter().any(starts_other_work)) {
            self.chosen = false;
        }
    }

    /// Runs after the pass of [`LabelSelectionState`], which egui registers first.
    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let selected = has_label_selection(ctx);
        let (selects, ends) = ctx.input(|input| {
            (
                selected && selects_text(input),
                input.pointer.primary_pressed() || (!selected && input.pointer.any_pressed()),
            )
        });
        self.chosen = selects || (self.chosen && !ends);
    }
}

/// egui also reports a selection for the caret of a plain click, so the pointer
/// action tells whether the person selected text. A drag with another button can
/// leave an old selection in place, so it does not count.
fn selects_text(input: &InputState) -> bool {
    let pointer = &input.pointer;
    let primary = pointer.primary_down() || pointer.primary_released();
    (primary && pointer.is_decidedly_dragging())
        || pointer.button_double_clicked(PointerButton::Primary)
        || pointer.button_triple_clicked(PointerButton::Primary)
        || (pointer.primary_clicked() && input.modifiers.shift)
}

/// Keys that scroll the transcript do not count. While the selected text stays
/// in view, egui still has the selection and the shortcut still copies it.
fn starts_other_work(event: &Event) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Paste(_)
            | Event::Ime(ImeEvent::Commit(_))
            | Event::Key {
                key: Key::Enter,
                pressed: true,
                ..
            }
            | Event::Key {
                key: Key::Escape,
                pressed: true,
                modifiers: Modifiers::NONE,
                ..
            }
    )
}
