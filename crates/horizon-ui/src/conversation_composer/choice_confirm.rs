//! An option key for a choice that is not in full view. The first press
//! sends nothing: it scrolls the choice into view, marks it and shows a
//! hint. The second press of the same key, or `Enter`, answers. A click on a
//! visible choice answers at once.
//!
//! A choice is in full view only when its whole rectangle, with each line of
//! its wrapped label, is inside the visible part of the choices list.

use egui::{Align, Key, Modifiers, Rect, Ui};
use horizon_conversation::{AgentState, ComposerAction, ForwardedKey, PermissionPromptForm};
use horizon_core::{
    CardNoticeTone, ComposerKeyClass, ComposerKeyWrite, PanelAgentState, plan_composer_key_rule,
    plan_permission_option_bytes,
};

use super::card_space::{CardFrame, CardMeasure, CardNote, ChoiceRect, card_key};
use super::input::consume_key_event;
use super::{ComposerProps, ComposerWidgetState};

/// Frames in which a new mark scrolls its choice into view. The hint line
/// can make the list smaller in the frames after the mark, so one frame is
/// not always sufficient. A choice that is not in place after these frames
/// loses its mark.
const SETTLE_FRAMES: u8 = 8;

/// What one press of an option key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OptionKeyPlan {
    /// Answer the card with this choice.
    Answer,
    /// Send nothing. Scroll the choice into view and mark it. `taller` is
    /// true for a choice that is higher than the visible list.
    Mark { taller: bool },
}

/// The rule for one press of an option key. `choice` includes the first line
/// of the label and `list` is the visible part of the choices list, both from the
/// last frame. `marked` is true when this choice has the mark.
///
/// Until the card has been measured, there is no evidence that the person
/// can see the whole choice.
pub(super) fn plan_option_key(choice: Option<ChoiceRect>, list: Option<Rect>, marked: bool) -> OptionKeyPlan {
    let (Some(choice), Some(list)) = (choice, list) else {
        return OptionKeyPlan::Mark { taller: false };
    };
    let taller = is_taller(choice.outer, list);
    if choice.readable(list) && (in_full_view(choice.outer, list) || (marked && taller)) {
        OptionKeyPlan::Answer
    } else {
        OptionKeyPlan::Mark { taller }
    }
}

fn is_taller(choice: Rect, list: Rect) -> bool {
    choice.height() > list.height() + 0.5
}

/// Where the marked choice is in the list of one frame.
#[derive(Clone, Copy)]
struct MarkView {
    /// The scroll to the choice is complete.
    in_place: bool,
    /// The choice shows sufficiently to keep the mark.
    visible: bool,
}

fn in_full_view(choice: Rect, list: Rect) -> bool {
    choice.is_positive() && list.expand(0.5).contains_rect(choice)
}

/// Keys arrive before paint, clicks during paint. Check the visible label on
/// both sides of a resize or a wrapped note. Leave navigation and editing alone.
pub(super) fn keep_readable_answers(
    actions: &mut Vec<ComposerAction>,
    previous: Option<&CardMeasure>,
    current: &CardMeasure,
) {
    if actions.is_empty() || current.choice_rects.is_empty() {
        return;
    }
    actions.retain(|action| {
        let index = match *action {
            ComposerAction::AnswerQuestion { option } | ComposerAction::AnswerPermission { option } => {
                if previous.is_none() {
                    return false;
                }
                option
            }
            ComposerAction::ForwardKey(ForwardedKey::Enter)
                if current.enter_submits && previous.is_none_or(|before| before.enter_submits) =>
            {
                return true;
            }
            ComposerAction::ForwardKey(ForwardedKey::Enter | ForwardedKey::Space) => {
                let Some(selected) = current.selected else { return false };
                if previous.is_some_and(|before| before.selected != Some(selected)) {
                    return false;
                }
                selected
            }
            _ => return true,
        };
        current.label_shows(index) && previous.is_none_or(|before| before.label_shows(index))
    });
}

/// True for one click on a choice. The next question of a form can take the
/// place of the answered one between the two clicks of a double click. The
/// second click then belongs to the answered question, not to this choice.
pub(super) fn answers_choice(response: &egui::Response) -> bool {
    response.clicked() && !response.double_clicked() && !response.triple_clicked()
}

/// The choice that waits for its second key press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MarkedChoice {
    pub(super) index: usize,
    /// The key that the person pushes again.
    key: char,
    /// Identity of the card content that the mark belongs to.
    card_key: u64,
    /// The choice is higher than the visible list.
    taller: bool,
    /// Frames that scrolled the choice since the mark.
    settle_frames: u8,
    /// The choice was in view after the mark.
    seen: bool,
}

impl MarkedChoice {
    pub(super) fn settles(&self) -> bool {
        !self.seen
    }

    /// Read the choice and the list of this frame. While the mark is new,
    /// `taller` follows the list, because the hint line can make the list
    /// smaller than the choice. Returns `None` when the card does not have
    /// the choice.
    fn view(&mut self, measure: &CardMeasure) -> Option<MarkView> {
        let choice = measure.choice_rects.get(self.index)?.outer;
        let list = measure.choices.viewport?;
        if !self.seen {
            self.taller = is_taller(choice, list);
        }
        Some(if self.taller {
            // A choice that is higher than the list is in place when its
            // first line shows. A sliver of padding cannot arm the second press.
            let readable = measure.label_shows(self.index);
            MarkView {
                in_place: readable && (list.top() - 0.5..list.bottom()).contains(&choice.top()),
                visible: readable,
            }
        } else {
            let full = in_full_view(choice, list) && measure.label_shows(self.index);
            MarkView {
                in_place: full,
                visible: full,
            }
        })
    }

    fn hint(&self) -> String {
        if self.taller {
            format!("Press {} again to confirm. Scroll to read the whole choice.", self.key)
        } else {
            format!("Press {} again to confirm", self.key)
        }
    }
}

/// The mark as the card painter reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ChoiceMark {
    pub(super) index: usize,
    taller: bool,
    scroll: bool,
}

impl ChoiceMark {
    /// True when the choice `index` has the mark.
    pub(super) fn is_at(mark: Option<Self>, index: usize) -> bool {
        mark.is_some_and(|mark| mark.index == index)
    }

    /// Align the start even for a short label. The hint can shrink the list to
    /// exactly one row between measuring the choice and applying the scroll.
    pub(super) fn scroll_into_view(mark: Option<Self>, ui: &Ui, frame: CardFrame<'_>, mut rect: Rect, edge_gap: f32) {
        if mark.is_some_and(|mark| mark.scroll) && frame.choices_scroll() {
            // The scroll area adds this gap above an aligned target.
            rect.min.y += edge_gap.min(rect.height());
            ui.scroll_to_rect_animation(rect, Some(Align::Min), egui::style::ScrollAnimation::none());
        }
    }

    /// Space after the last choice while the marked choice is higher than a
    /// list of the height `list`. With this space, the list can scroll the
    /// start of its last choice to its top.
    pub(super) fn end_space(mark: Option<Self>, list: f32) -> Option<f32> {
        mark.filter(|mark| mark.taller && list.is_finite()).map(|_| list)
    }
}

fn plain(modifiers: Modifiers) -> bool {
    !modifiers.ctrl && !modifiers.alt && !modifiers.shift && !modifiers.command && !modifiers.mac_cmd
}

fn open_card_key(state: &ComposerWidgetState, props: &ComposerProps<'_>) -> u64 {
    let question = props.question.filter(|_| props.agent_state == AgentState::Asking);
    card_key(props.permission_prompt, question, state.question_block)
}

/// The action that answers the open card with `index`, when the card has
/// that choice and the choice can run.
fn answer_action(props: &ComposerProps<'_>, index: usize) -> Option<ComposerAction> {
    if props.model_change_pending {
        return None;
    }
    if let Some(prompt) = props.permission_prompt {
        let form = PermissionPromptForm::from_prompt(prompt);
        plan_permission_option_bytes(form, Some(prompt), index)?;
        return Some(ComposerAction::AnswerPermission { option: index });
    }
    let question = props.question.filter(|_| props.agent_state == AgentState::Asking)?;
    (index < question.options.len()).then_some(ComposerAction::AnswerQuestion { option: index })
}

impl ComposerWidgetState {
    /// Apply the rule to one press of the option key `key` for the choice
    /// `index`. Returns true when the key answers the card. If not, the
    /// choice has the mark and nothing goes to the agent.
    pub(super) fn option_key_answers(&mut self, props: &ComposerProps<'_>, index: usize, key: char) -> bool {
        let card_key = open_card_key(self, props);
        let marked = self
            .marked_choice
            .take()
            .is_some_and(|mark| mark.seen && mark.index == index && mark.key == key && mark.card_key == card_key);
        let measure = self.card_measure.as_ref().filter(|measure| measure.key == card_key);
        let choice = measure.and_then(|measure| measure.choice_rects.get(index).copied());
        let list = measure.and_then(|measure| measure.choices.viewport);
        match plan_option_key(choice, list, marked) {
            OptionKeyPlan::Answer => true,
            OptionKeyPlan::Mark { taller } => {
                self.marked_choice = Some(MarkedChoice {
                    index,
                    key,
                    card_key,
                    taller,
                    settle_frames: 0,
                    seen: false,
                });
                false
            }
        }
    }

    pub(super) fn marked_choice(&self) -> Option<&MarkedChoice> {
        self.marked_choice.as_ref()
    }

    pub(super) fn clear_marked_choice(&mut self) {
        self.marked_choice = None;
    }

    /// A key that did not change the mark clears it. A second press of the
    /// marked key answers, and the key of a different choice that is not in
    /// view moves the mark; the two change the mark themselves.
    pub(super) fn clear_mark_after_key(&mut self, before: Option<&MarkedChoice>) {
        if before.is_some() && self.marked_choice.as_ref() == before {
            self.marked_choice = None;
        }
    }

    /// `Escape` and `Enter` while a choice has the mark. `Escape` only
    /// clears the mark: the card stays open and the agent gets nothing.
    /// `Enter` answers with the marked choice. Returns true when the key is
    /// used here.
    pub(super) fn marked_choice_key(
        &mut self,
        ctx: &egui::Context,
        props: &ComposerProps<'_>,
        panel_state: PanelAgentState,
        key: Key,
        modifiers: Modifiers,
        actions: &mut Vec<ComposerAction>,
    ) -> bool {
        if !plain(modifiers) || self.ime_composing || !matches!(key, Key::Escape | Key::Enter) {
            return false;
        }
        let Some(mark) = self.marked_choice.take() else {
            return false;
        };
        consume_key_event(ctx, key);
        if key == Key::Escape
            || !mark.seen
            || mark.card_key != open_card_key(self, props)
            || !self.draft.is_empty_or_whitespace()
        {
            return true;
        }
        let rule = plan_composer_key_rule(ComposerKeyClass::OptionKey, panel_state);
        if rule.terminal_write == ComposerKeyWrite::Write
            && let Some(action) = answer_action(props, mark.index)
        {
            self.draft.text.clear();
            self.clear_submit_error();
            actions.push(action);
        }
        true
    }

    /// The mark for the card painter, `None` when the mark is not for the
    /// card with `card_key`.
    pub(super) fn choice_mark(&self, card_key: u64) -> Option<ChoiceMark> {
        self.marked_choice
            .as_ref()
            .filter(|mark| mark.card_key == card_key)
            .map(|mark| ChoiceMark {
                index: mark.index,
                taller: mark.taller,
                scroll: mark.settles(),
            })
    }

    /// The hint that replaces the note of the card while a choice has the
    /// mark.
    pub(super) fn marked_choice_hint(&self, card_key: u64, ui: &Ui, card_alone: bool) -> Option<String> {
        let mark = self.marked_choice.as_ref().filter(|mark| mark.card_key == card_key)?;
        let hint = mark.hint();
        // A second line can hide the mark after a short button has
        // scrolled into view. Keep both instructions on the card.
        if card_alone
            && mark.taller
            && self
                .card_measure
                .as_ref()
                .is_some_and(|card| card.key == card_key && card.wraps_warning(ui, &hint))
        {
            Some(format!("Scroll. Press {} again to confirm.", mark.key))
        } else {
            Some(hint)
        }
    }

    /// Clear the mark after the card of this frame: when the card content
    /// changed or the card closed, when the pointer was pressed, when the
    /// panel lost the keyboard focus, when the person scrolled the choice
    /// out of view, and when the choice did not come into view. There is no
    /// time limit.
    pub(super) fn settle_marked_choice(&mut self, ui: &Ui, card_key: u64) {
        let Some(mark) = self.marked_choice.as_mut() else {
            return;
        };
        let focused = self
            .last_text_edit_id
            .is_some_and(|id| ui.memory(|mem| mem.has_focus(id)));
        let pressed = ui.input(|input| input.pointer.any_pressed());
        let view = self
            .card_measure
            .as_ref()
            .filter(|measure| measure.key == mark.card_key)
            .and_then(|measure| mark.view(measure));
        // A mark whose choice did not come into place has no second press:
        // the mark clears, and the key starts again.
        let lost = match view {
            None => true,
            Some(view) if mark.seen => !view.visible,
            Some(view) => {
                mark.seen = view.in_place;
                !mark.seen && mark.settle_frames >= SETTLE_FRAMES
            }
        };
        if !focused || pressed || mark.card_key != card_key || lost {
            self.marked_choice = None;
            ui.ctx().request_repaint();
            return;
        }
        if mark.settles() {
            mark.settle_frames += 1;
            ui.ctx().request_repaint();
        }
    }
}

/// The note of the card: the hint of a marked choice, or `note`.
pub(super) fn note_or_hint<'a>(hint: Option<&'a str>, note: CardNote<'a>) -> CardNote<'a> {
    hint.map(|hint| (hint, CardNoticeTone::Warning)).or(note)
}

#[cfg(test)]
impl ComposerWidgetState {
    pub(super) fn marked_choice_index(&self) -> Option<usize> {
        self.marked_choice.as_ref().map(|mark| mark.index)
    }

    pub(super) fn marked_choice_hint_text(&self) -> Option<String> {
        self.marked_choice.as_ref().map(MarkedChoice::hint)
    }
}
