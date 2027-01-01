//! A canceled Enter must leave both drafts reachable, even when either is only files.

use std::collections::VecDeque;

use egui::{Align2, CursorIcon, Event, FontId, Id, Key, Role, Sense, Ui, WidgetInfo, vec2};
use horizon_conversation::{ComposerDraft, ComposerLimits};

use super::ComposerWidgetState;
use super::delivery::Target;
use super::input::{return_focus_to_composer, set_cursor_to_end};
use super::paint::CTRL_SIZE;
use super::submit::forget_undo;
use crate::theme;

/// These references belong to this editor alone. Never infer receipt from a canceled Enter.
#[derive(Clone, Debug)]
pub(super) struct UnsentDrafts(VecDeque<ComposerDraft>);

impl UnsentDrafts {
    pub(super) const fn new() -> Self {
        Self(VecDeque::new())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `outstanding` messages can still come back and need a place.
    pub(super) fn full(&self, outstanding: usize) -> bool {
        self.0.len() + outstanding >= ComposerLimits::MAX_HISTORY_ENTRIES
    }
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Previous,
    Next,
}

fn incoming_edit(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                Event::Paste(_) | Event::PasteImage(_) | Event::Ime(_) | Event::Text(_)
            )
        })
    })
}

impl ComposerWidgetState {
    /// Restore a previously submitted [`ComposerDraft`] (text and attachments)
    /// when the field is still empty so typed text is never lost silently.
    pub fn restore_draft_if_empty(&mut self, draft: ComposerDraft) {
        if self.draft.is_empty() && !draft.is_empty() {
            self.draft = draft;
            self.draft_replaced = true;
        }
    }

    /// Whether a text can come into the field without a change of a draft.
    pub(crate) fn field_is_free(&self) -> bool {
        self.draft.is_empty() && self.pending_attachments.is_empty() && !self.ime_composing && !self.waiting_for_paste()
    }

    /// The next typed character must follow the text that came back, and Undo
    /// must not bring the draft before it into the field.
    pub(super) fn place_caret_after_restored_text(&mut self, ctx: &egui::Context, text_edit_id: Id) {
        let replaced = std::mem::take(&mut self.draft_replaced);
        if replaced {
            forget_undo(ctx, text_edit_id);
        }
        if std::mem::take(&mut self.caret_to_end) || replaced {
            set_cursor_to_end(ctx, text_edit_id, &self.draft.text);
        }
    }

    pub(crate) fn keep_after_canceled_enter(&mut self, ctx: &egui::Context, pasting: bool, draft: ComposerDraft) {
        if draft.is_empty() {
            return;
        }
        // The delayed writer polls before the editor sees this frame's input.
        let editing = self.ime_composing || (self.has_focus(ctx) && incoming_edit(ctx));
        if editing
            || pasting
            || self.waiting_for_paste()
            || !self.pending_attachments.is_empty()
            || !self.draft.is_empty()
        {
            // Each submit reserves one place before the paste. No other event adds a draft.
            self.unsent.0.push_back(draft);
        } else {
            self.restore_draft_if_empty(draft);
        }
    }

    /// Give back the messages that the home of a mirrored panel refused, with its reason.
    /// `pasting` says that the system still brings the text of a paste.
    pub(crate) fn take_back_refused(&mut self, ctx: &egui::Context, pasting: bool, target: Option<Target<'_>>) {
        for refused in self.deliveries.take_refused(target) {
            if let Some(draft) = refused.draft {
                self.keep_after_canceled_enter(ctx, pasting, draft);
            }
            self.set_submit_error(refused.reason);
        }
    }

    pub(crate) fn has_unsent_drafts(&self) -> bool {
        !self.unsent.is_empty()
    }

    pub(super) fn draft_button(&self, enabled: bool) -> DraftButton {
        DraftButton {
            count: self.unsent.0.len(),
            empty: self.draft.is_empty(),
            enabled: enabled
                && !self.submit_pending
                && !self.ime_composing
                && !self.popup_has_keys()
                && !self.waiting_for_paste()
                && self.pending_attachments.is_empty()
                && !self.draft.has_pending_upload(),
        }
    }

    pub(super) fn protect_draft_navigation(&mut self, ctx: &egui::Context, first: bool, last: bool) {
        if self.unsent.is_empty() || self.ime_composing {
            return;
        }
        let simultaneous = ctx.input(|i| {
            let plain = |target| {
                i.events.iter().any(|event| {
                    matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                    if *key == target && modifiers.is_none())
                })
            };
            plain(Key::Enter) && ((first && plain(Key::ArrowUp)) || (last && plain(Key::ArrowDown)))
        });
        if simultaneous {
            super::input::consume_key_event(ctx, Key::Enter);
            self.enter.wait_for_release = true;
        }
    }

    pub(super) fn rotate_unsent_drafts(&mut self, ctx: &egui::Context, text_edit_id: Id, direction: Direction) -> bool {
        if !self.draft_button(true).enabled || incoming_edit(ctx) {
            return false;
        }
        let drafts = &mut self.unsent.0;
        let next = match direction {
            Direction::Previous => drafts.pop_back(),
            Direction::Next => drafts.pop_front(),
        };
        let Some(next) = next else {
            return false;
        };
        let current = std::mem::replace(&mut self.draft, next);
        if !current.is_empty() {
            match direction {
                Direction::Previous => drafts.push_front(current),
                Direction::Next => drafts.push_back(current),
            }
        }
        self.clear_submit_error();
        forget_undo(ctx, text_edit_id);
        set_cursor_to_end(ctx, text_edit_id, &self.draft.text);
        return_focus_to_composer(ctx, self, text_edit_id);
        true
    }
}

#[derive(Clone, Copy)]
pub(super) struct DraftButton {
    count: usize,
    empty: bool,
    enabled: bool,
}

impl DraftButton {
    const COMPACT_ICON_WIDTH: f32 = 18.0;

    pub(super) fn icon_width(self, available: f32) -> f32 {
        if self.count == 0 {
            CTRL_SIZE
        } else {
            (available / 3.0).floor().clamp(Self::COMPACT_ICON_WIDTH, CTRL_SIZE)
        }
    }

    pub(super) fn minimum_width(self) -> f32 {
        if self.count == 0 { 0.0 } else { CTRL_SIZE }
    }

    pub(super) fn reserved_width(self) -> f32 {
        if self.count == 0 { 0.0 } else { 128.0 }
    }

    pub(super) fn show(self, ui: &mut Ui, space: f32) -> bool {
        if self.count == 0 || space < Self::COMPACT_ICON_WIDTH {
            return false;
        }
        let label = if self.empty { "Restore draft" } else { "Swap drafts" };
        let color = if self.enabled { theme::ACCENT() } else { theme::FG_DIM() };
        let font = FontId::proportional(11.5);
        let full = format!("{label} ({})", self.count);
        let compact = if self.empty { "Restore" } else { "Swap" };
        let galley = [full.as_str(), compact, "↔"]
            .into_iter()
            .map(|s| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), color))
            .find(|g| g.size().x + 6.0 <= space);
        let Some(galley) = galley else {
            return false;
        };
        let width = (galley.size().x + 8.0).max(CTRL_SIZE).min(space);
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let (_, rect) = ui.allocate_space(vec2(width, CTRL_SIZE));
        let response = ui.interact(rect, ui.make_persistent_id("unsent_drafts"), sense);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, self.enabled, &full));
        if ui.is_rect_visible(rect) {
            if self.enabled && response.hovered() {
                ui.painter().rect_filled(rect, 5.0, theme::BG_ELEVATED());
            }
            ui.painter().galley(
                Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size()).min,
                galley,
                color,
            );
        }
        let response = if self.enabled {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        response
            .on_hover_ui(|ui| {
                ui.label(format!(
                    "{full}. Up and Down switch whole drafts. Check Terminal before sending."
                ));
            })
            .clicked()
            && self.enabled
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, Id};
    use horizon_conversation::{AssetRef, ComposerAttachment, ComposerDraft, ComposerLimits};

    use super::{ComposerWidgetState, Direction};
    use crate::conversation_composer::commit_submit;

    fn draft(label: &str) -> ComposerDraft {
        let mut draft = ComposerDraft::new();
        draft.set_text(label).expect("short");
        draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new(format!("{label}.png")),
                name: format!("{label}.png"),
                byte_size: 28,
                is_image: true,
                upload_percent: None,
            })
            .expect("one picture");
        draft
    }

    #[test]
    fn text_arriving_in_the_cancellation_frame_gets_its_own_field() {
        let ctx = Context::default();
        let mut state = ComposerWidgetState::new();
        let id = Id::unique("field");
        state.last_text_edit_id = Some(id);
        ctx.memory_mut(|mem| mem.request_focus(id));
        ctx.input_mut(|input| input.events.push(egui::Event::Text("East".to_owned())));
        state.keep_after_canceled_enter(&ctx, false, draft("North"));
        assert!(state.draft.is_empty());
        assert!(!state.rotate_unsent_drafts(&ctx, id, Direction::Next));
        ctx.input_mut(|input| input.events.clear());
        state.draft.set_text("East").expect("second message");
        assert!(state.rotate_unsent_drafts(&ctx, id, Direction::Next));
        assert_eq!(state.draft, draft("North"));
        assert_eq!(state.unsent.0[0].text, "East");
        assert_eq!(state.unsent.0[0].attachments.len(), 0);
    }

    #[test]
    fn canceled_enter_does_not_mix_an_earlier_picture_with_an_incoming_paste() {
        let ctx = Context::default();
        let mut state = ComposerWidgetState::new();
        state.expect_attachment(&ctx, 17);
        state.keep_after_canceled_enter(&ctx, false, draft("North"));
        assert!(state.draft.is_empty());
        assert!(!state.draft_button(true).enabled);
        assert!(state.finish_attachment(17));
        state.draft = draft("East");
        state.update_submit_hold(None, true);
        assert!(!state.draft_button(true).enabled);
        state.update_submit_hold(None, false);
        assert!(state.draft_button(true).enabled);
        assert!(state.rotate_unsent_drafts(&ctx, Id::unique("field"), Direction::Next));
        assert_eq!(state.draft, draft("North"));
        assert_eq!(state.unsent.0[0], draft("East"));
    }

    #[test]
    fn a_stopped_prompt_and_identical_unsent_drafts_keep_separate_places() {
        let ctx = Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft = draft("East");
        state.recover_stopped_prompt("South".to_owned(), Some(draft("South")));
        state.keep_after_canceled_enter(&ctx, false, draft("North"));
        state.keep_after_canceled_enter(&ctx, false, draft("North"));
        for name in ["North", "North", "East"] {
            assert!(state.rotate_unsent_drafts(&ctx, Id::unique("field"), Direction::Next));
            assert_eq!(state.draft, draft(name));
            assert_eq!(state.stashed_stopped_draft(), Some(&draft("South")));
            assert_eq!(state.unsent.0.len(), 2);
        }
        state.draft = ComposerDraft::new();
        assert!(state.rotate_unsent_drafts(&ctx, Id::unique("field"), Direction::Next));
        assert_eq!(state.draft, draft("North"));
        assert_eq!(state.unsent.0.len(), 1);
    }

    #[test]
    fn when_draft_storage_is_full_no_paste_can_evict_a_picture() {
        let ctx = Context::default();
        let mut state = ComposerWidgetState::new();
        state.draft = draft("East");
        for i in 0..ComposerLimits::MAX_HISTORY_ENTRIES {
            state.keep_after_canceled_enter(&ctx, false, draft(&i.to_string()));
        }
        state.update_submit_hold(None, false);
        let mut actions = Vec::new();
        commit_submit(&mut state, &mut actions);
        assert_eq!(actions.len(), 0);
        assert_eq!(state.history.len(), 0);
        assert_eq!(state.draft, draft("East"));
        assert!(state.unsent.full(0));
        state.draft = ComposerDraft::new();
        assert!(state.rotate_unsent_drafts(&ctx, Id::unique("field"), Direction::Next));
        assert_eq!(state.draft, draft("0"));
        state.update_submit_hold(None, false);
        commit_submit(&mut state, &mut actions);
        assert_eq!(actions.len(), 1);
    }
}
