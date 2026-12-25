//! The two parts of an open card that give up height in a short panel: the
//! card body (description and command preview) and the choices list. Each
//! part scrolls inside the height that the space order (`space_order.rs`)
//! gives it. The card title, the card buttons and the card note keep their
//! height. The panel height, and not the space order, limits the lines of a
//! long title.
//!
//! When the panel body does not hold the smallest card together with the
//! smallest composer, the card has the body alone and the composer is not
//! shown (`SpacePlan::card_owns_body`).

pub(crate) mod answer_sign;
mod answered;

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use egui::scroll_area::ScrollBarVisibility;
use egui::style::{ScrollAnimation, ScrollStyle};
use egui::{Align, FontId, Id, Rect, RichText, ScrollArea, Sense, Ui, Vec2};

use horizon_conversation::{BlockId, ComposerAction, ComposerDraft, PermissionPrompt, Question, QuestionCardForm};
use horizon_core::CardNoticeTone;

use crate::theme;

use super::card_text::{card_scale, card_size};
use super::choice_confirm::ChoiceMark;
use super::paint::SECTION_GAP;
use super::space_order::{Flex, SpacePlan};
pub(super) use answer_sign::CardAnswers;
pub(super) use answered::AnsweredCard;

/// The smallest card body at the default text size: one line of a command
/// preview in its box.
const CARD_BODY_LEAST: f32 = 34.0;

/// Heights that the space order gives to the card parts in this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardSpace {
    /// Largest height of the card body.
    pub body: f32,
    /// Largest height of the choices list.
    pub choices: f32,
}

impl Default for CardSpace {
    fn default() -> Self {
        Self {
            body: f32::INFINITY,
            choices: f32::INFINITY,
        }
    }
}

/// Content height and visible height of one card part.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct CardPart {
    /// Height of the full content.
    pub(super) want: f32,
    /// Height that the part had on screen.
    pub(super) shown: f32,
    /// The visible rectangle of the part.
    pub(super) viewport: Option<Rect>,
}

/// Track the first label line separately. An option can still intersect
/// the list through its padding, key badge or description alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ChoiceRect {
    pub(super) outer: Rect,
    pub(super) first_line: Rect,
}

impl ChoiceRect {
    pub(super) fn measured(outer: Rect, origin: egui::Pos2, label: &egui::Galley) -> Self {
        let first_line = label
            .rows
            .iter()
            .find(|row| row.glyphs.iter().any(|glyph| !glyph.chr.is_whitespace()))
            .map_or(Rect::NOTHING, |row| {
                Rect::from_min_size(origin + row.pos.to_vec2(), row.size)
            });
        Self { outer, first_line }
    }

    pub(super) fn readable(self, list: Rect) -> bool {
        self.first_line.is_positive() && list.expand(0.5).contains_rect(self.first_line)
    }
}

/// What the open card measured in the last frame. The next frame gives
/// these heights to the space order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CardMeasure {
    pub(super) body: CardPart,
    pub(super) choices: CardPart,
    /// Height of the choice that stays visible when the list is smallest.
    pub(super) choice_least: f32,
    /// The choice that the card showed as selected.
    pub(super) selected: Option<usize>,
    /// Enter submits the ticked options and does not choose one.
    pub(super) enter_submits: bool,
    /// Rectangle of each choice, in the order of the options.
    pub(super) choice_rects: Vec<ChoiceRect>,
    /// Height to restore when estimating the card next to the editor.
    compact_savings: f32,
    /// Scale of the card text that these values were measured with.
    text_scale: f32,
    /// Identity of the card content that these values belong to.
    pub(super) key: u64,
    /// Height of the full card on screen.
    pub(super) height: f32,
    /// Height of the note below the choices, zero without a note.
    pub(super) note: f32,
    /// Width that the note wraps in.
    pub(super) note_width: f32,
    /// Text size of a note with the body tone on this card.
    pub(super) note_body_size: f32,
    /// Height of the parts that keep their height while the composer is
    /// shown: the frame, the title, the buttons and the note.
    pub(super) fixed_with_composer: f32,
    /// Height of the same parts while the card has the body alone.
    pub(super) fixed_alone: f32,
}

pub(super) struct ChoiceFrame {
    pub(super) frame: egui::Frame,
    pub(super) gap: f32,
    pub(super) joined_tabs: Option<egui::RichText>,
}

impl CardMeasure {
    /// A card that is not painted yet. Enter on a multi-select sends the
    /// ticked options, so it needs no choice in view.
    pub(super) fn for_question(multi_select: bool) -> Self {
        Self {
            enter_submits: multi_select,
            ..Self::default()
        }
    }

    /// Budget each step against the same regular frame. At half canvas
    /// zoom, the panel heading can use an extra 38 points. A passive tab
    /// summary may share the title row when smaller gaps alone cannot
    /// save the first label line. Interactive tabs keep their own row.
    pub(super) fn fit_choice_frame(
        &mut self,
        ui: &Ui,
        mut frame: egui::Frame,
        card: CardFrame<'_>,
        has_choices: bool,
        gaps: u8,
        passive_tabs: Option<egui::RichText>,
    ) -> ChoiceFrame {
        const GAP: f32 = 8.0;
        self.text_scale = card_scale(ui);
        if !card.compact || !has_choices {
            return ChoiceFrame {
                frame,
                gap: GAP,
                joined_tabs: None,
            };
        }
        let width = (ui.available_width() - frame.total_margin().sum().x).max(0.0);
        let margin = &mut frame.inner_margin;
        let savings = |inset, gap| f32::from(margin.top + margin.bottom - 2 * inset) + f32::from(gaps) * (GAP - gap);
        let compact = (4, 2.0);
        let tight = card
            .previous
            .is_some_and(|last| last.needs_label_room(card.space, savings(compact.0, compact.1)));
        let tabs = passive_tabs.filter(|_| tight || card.reply_in_bar);
        let (inset, gap) = if tight {
            (1, 1.0)
        } else if tabs.is_some() {
            (1, 2.0)
        } else {
            compact
        };
        self.compact_savings = savings(inset, gap)
            + tabs.as_ref().map_or(0.0, |text| {
                // A standalone summary can wrap. Restore its entire former
                // height when comparing against the uncompressed layout.
                let galley = egui::WidgetText::from(text.clone()).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Wrap),
                    width,
                    egui::TextStyle::Body,
                );
                galley.size().y + gap
            });
        margin.top = inset;
        margin.bottom = inset;
        ChoiceFrame {
            frame,
            gap,
            joined_tabs: tabs,
        }
    }

    /// A hint can wrap after pressing a key. Measure again on the next
    /// frame and restore the old savings before trying a different layout.
    pub(super) fn needs_compact_layout(&self, space: CardSpace) -> bool {
        self.needs_label_room(space, 0.0)
    }

    fn needs_label_room(&self, space: CardSpace, savings: f32) -> bool {
        let room = space.body + space.choices - self.compact_savings + savings;
        self.choice_rects.iter().any(|choice| {
            choice.first_line.is_positive() && choice.first_line.bottom() - choice.outer.top() + 2.0 > room
        })
    }

    pub(super) fn label_shows(&self, index: usize) -> bool {
        self.choice_rects
            .get(index)
            .zip(self.choices.viewport)
            .is_some_and(|(choice, list)| choice.readable(list))
    }

    /// The card body as a part of the space order.
    pub(super) fn body_flex(&self) -> Flex {
        Flex::new(self.body.want, self.body_least().min(self.body.want))
    }

    /// The smallest card body at the text scale of this card.
    pub(super) fn body_least(&self) -> f32 {
        CARD_BODY_LEAST * self.text_scale.max(1.0)
    }

    /// The choices list as a part of the space order.
    pub(super) fn choices_flex(&self) -> Flex {
        Flex::new(self.choices.want, self.choice_least.min(self.choices.want))
    }

    /// Height that the two parts had on screen.
    pub(super) fn shown(&self) -> f32 {
        self.body.shown + self.choices.shown
    }

    /// Record the heights of the fixed parts for the two forms of the
    /// surface. `with_composer` and `alone` are the notes of the two forms;
    /// the card showed one of them in this frame.
    pub(super) fn settle_fixed_heights(&mut self, ui: &Ui, with_composer: CardNote<'_>, alone: CardNote<'_>) {
        let without_note = (self.height - self.shown() - self.note).max(0.0);
        self.fixed_with_composer = without_note + self.compact_savings + self.note_height(ui, with_composer);
        self.fixed_alone = without_note + self.note_height(ui, alone);
    }

    pub(super) fn wraps_warning(&self, ui: &Ui, hint: &str) -> bool {
        let line = ui.fonts_mut(|fonts| fonts.row_height(&FontId::proportional(card_size(ui, NOTE_SIZE))));
        self.note_height(ui, Some((hint, CardNoticeTone::Warning))) > line + 0.5
    }

    /// Height of `note` on this card, zero without a note.
    fn note_height(&self, ui: &Ui, note: CardNote<'_>) -> f32 {
        note.map_or(0.0, |(text, tone)| {
            let (size, color) = note_style(tone, self.note_body_size);
            ui.painter()
                .layout(
                    text.to_owned(),
                    FontId::proportional(card_size(ui, size)),
                    color,
                    self.note_width,
                )
                .size()
                .y
        })
    }
}

/// The note below the choices of a card: its text and its tone.
pub(super) type CardNote<'a> = Option<(&'a str, CardNoticeTone)>;

/// The note of a question card that has the body alone.
const ALONE_QUESTION_NOTE: &str = "Make the panel taller to write an answer";
/// With a draft or an attachment the choice needs a click or a taller panel.
const ALONE_DRAFT_NOTE: &str = "Option keys off. Click or resize.";

/// The note of a card that has the body alone. The composer is not shown,
/// so the note does not name a key that changes the draft.
pub(super) fn alone_card_note(
    with_composer: CardNote<'_>,
    question_open: bool,
    option_keys_disabled: bool,
) -> CardNote<'_> {
    if option_keys_disabled {
        Some((ALONE_DRAFT_NOTE, CardNoticeTone::Warning))
    } else if question_open {
        Some((ALONE_QUESTION_NOTE, CardNoticeTone::Subtle))
    } else {
        with_composer
    }
}

/// Text size of a card note at the default text size.
const NOTE_SIZE: f32 = 11.5;

fn note_style(tone: CardNoticeTone, body_size: f32) -> (f32, egui::Color32) {
    match tone {
        CardNoticeTone::Subtle => (NOTE_SIZE, theme::FG_DIM()),
        CardNoticeTone::Body => (body_size, theme::FG_SOFT()),
        CardNoticeTone::Warning => (NOTE_SIZE, theme::PALETTE_YELLOW()),
    }
}

/// Show the note of the card and record its height in `measure`.
/// `body_size` is the text size of a note with the body tone.
pub(super) fn show_card_note(ui: &mut Ui, measure: &mut CardMeasure, note: CardNote<'_>, body_size: f32) {
    measure.note_width = ui.available_width();
    measure.note_body_size = body_size;
    if let Some((text, tone)) = note {
        let (size, color) = note_style(tone, body_size);
        measure.note = ui
            .label(RichText::new(text).size(card_size(ui, size)).color(color))
            .rect
            .height();
    }
}

/// Keep the keyboard focus of the draft field while the composer is not
/// shown. egui takes the focus from a widget that a frame does not show, and
/// the keys of the card act only while the field has the focus.
pub(super) fn keep_hidden_field_focus(ui: &Ui, text_edit_id: Id) {
    if ui.memory(|mem| mem.has_focus(text_edit_id)) {
        let rect = Rect::from_min_size(ui.cursor().min, Vec2::ZERO);
        ui.interact(rect, text_edit_id, Sense::focusable_noninteractive());
    }
}

/// The card heights of `plan`. Without a measured card the heights have no
/// limit, so a card that opens now shows its full content in its first frame.
pub(super) fn planned_card_space(measure: Option<&CardMeasure>, plan: &SpacePlan) -> CardSpace {
    measure.map_or_else(CardSpace::default, |_| CardSpace {
        body: plan.card_body,
        choices: plan.choices,
    })
}

/// Inputs of one card frame.
#[derive(Clone, Copy)]
pub(super) struct CardFrame<'a> {
    pub(super) compact: bool,
    pub(super) reply_in_bar: bool,
    /// The most lines of the card title.
    pub(super) title_rows: usize,
    pub(super) id_salt: &'a str,
    /// Identity of the card content. A new card starts at its first line.
    pub(super) key: u64,
    pub(super) space: CardSpace,
    /// The measure of the frame before, `None` for a card that opens now.
    pub(super) previous: Option<&'a CardMeasure>,
    /// The choice that waits for its second key press.
    pub(super) mark: Option<ChoiceMark>,
}

impl CardFrame<'_> {
    /// True when the choices list scrolls in this frame.
    pub(super) fn choices_scroll(&self) -> bool {
        self.previous
            .is_some_and(|previous| previous.choices.scrolls_in(self.space.choices))
    }
}

/// A scrollbar that is always visible while the part scrolls and that
/// takes no width from the content, so that the content does not wrap again
/// when the bar appears.
fn card_scroll_style() -> ScrollStyle {
    ScrollStyle {
        bar_width: 6.0,
        floating_width: 4.0,
        floating_allocated_width: 0.0,
        handle_min_length: 16.0,
        ..ScrollStyle::thin()
    }
}

impl CardPart {
    /// True when `max_height` does not hold the content of this part.
    fn scrolls_in(&self, max_height: f32) -> bool {
        max_height.is_nan() || max_height < self.want - 0.5
    }
}

/// Show one card part. The part scrolls only when the frame before measured
/// more content than `max_height` holds. If not, the part has the height of
/// its content, also when that content became larger in this frame.
fn show_card_part(
    ui: &mut Ui,
    id: Id,
    max_height: f32,
    previous: Option<CardPart>,
    add_contents: impl FnOnce(&mut Ui),
) -> CardPart {
    if !previous.is_some_and(|part| part.scrolls_in(max_height)) {
        let rect = ui.scope(add_contents).response.rect;
        return CardPart {
            want: rect.height(),
            shown: rect.height(),
            viewport: Some(rect.intersect(ui.clip_rect())),
        };
    }
    let max_height = if max_height.is_nan() { 0.0 } else { max_height.max(0.0) };
    let before = ui.spacing().scroll;
    ui.spacing_mut().scroll = card_scroll_style();
    let out = ScrollArea::vertical()
        .id_salt(id)
        .max_height(max_height)
        .min_scrolled_height(0.0)
        .auto_shrink([false, true])
        .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.spacing_mut().scroll = before;
            add_contents(ui);
        });
    ui.spacing_mut().scroll = before;
    CardPart {
        want: out.content_size.y,
        shown: out.inner_rect.height(),
        viewport: Some(out.inner_rect.intersect(ui.clip_rect())),
    }
}

/// Show the card body. It scrolls inside the height of the space order.
pub(super) fn show_card_body(ui: &mut Ui, frame: CardFrame<'_>, add_contents: impl FnOnce(&mut Ui)) -> CardPart {
    show_card_part(
        ui,
        Id::unique((frame.id_salt, frame.key, "card_body")),
        frame.space.body,
        frame.previous.map(|previous| previous.body),
        add_contents,
    )
}

/// Show the choices as one list. It scrolls inside the height of the space
/// order, with a visible scrollbar.
pub(super) fn show_card_choices(
    ui: &mut Ui,
    frame: CardFrame<'_>,
    add_contents: impl FnOnce(&mut Ui, f32),
) -> CardPart {
    // The scroll area reads this space when it scrolls to a target.
    let edge_gap = ui.spacing().item_spacing.y;
    let end_space = ChoiceMark::end_space(frame.mark, frame.space.choices).filter(|_| frame.choices_scroll());
    let mut part = show_card_part(
        ui,
        Id::unique((frame.id_salt, frame.key, "card_choices")),
        frame.space.choices,
        frame.previous.map(|previous| previous.choices),
        |ui| {
            add_contents(ui, edge_gap);
            if let Some(space) = end_space {
                ui.add_space(space);
            }
        },
    );
    // The space is not content: the card must not ask for more height.
    if let Some(space) = end_space {
        part.want = (part.want - space).max(0.0);
    }
    part
}

/// Keep the selected choice in view: scroll to it when the list starts to
/// scroll, when the list becomes smaller, when the selection moves and when
/// the choice gets a different size or place in the list (a different card
/// width wraps the labels again). A person can then scroll the list freely.
/// `earlier` holds the choices before the selected choice.
pub(super) fn keep_selected_choice_in_view(
    ui: &Ui,
    frame: CardFrame<'_>,
    selected: Option<usize>,
    rect: Rect,
    earlier: &[ChoiceRect],
) {
    let Some(previous) = frame.previous else {
        return;
    };
    let space = frame.space.choices;
    // A marked choice has the view until its key answers or the mark clears.
    if !frame.choices_scroll() || frame.mark.is_some() {
        return;
    }
    let started = previous.choices.shown >= previous.choices.want - 0.5;
    let smaller = space < previous.choices.shown - 0.5;
    let list_top = |rects: &[ChoiceRect], own: Rect| rects.first().map_or(own.min.y, |first| first.outer.min.y);
    let moved = selected
        .and_then(|index| previous.choice_rects.get(index))
        .is_some_and(|before| {
            let before = before.outer;
            let place_before = before.min.y - list_top(&previous.choice_rects, before);
            let place = rect.min.y - list_top(earlier, rect);
            (before.size() - rect.size()).abs().max_elem() > 0.5 || (place_before - place).abs() > 0.5
        });
    if started || smaller || moved || previous.selected != selected {
        // A choice that is higher than the list shows its start. A smaller
        // choice goes to the middle of the list, which is the exact position
        // when the list holds one choice.
        let align = if rect.height() > space {
            Align::Min
        } else {
            Align::Center
        };
        ui.scroll_to_rect_animation(rect, Some(align), ScrollAnimation::none());
    }
}

/// The choice that stays visible in the smallest list: the selected choice,
/// or the first choice.
pub(super) fn least_choice_height(rects: &[ChoiceRect], selected: Option<usize>) -> f32 {
    selected
        .and_then(|index| rects.get(index))
        .or_else(|| rects.first())
        .map_or(0.0, |choice| choice.outer.height())
}

/// The home can reuse the same block ID after a reconnect or restart.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct QuestionBlock {
    id: BlockId,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueuedWrite {
    /// A local click is waiting for the worker to finish reading this screen.
    Checking(super::queued_open::QuestionCheck),
    /// A second click must not advance the form before its first redraw.
    Opening(Instant),
    /// The program has not opened the form. Only a fresh click may retry.
    Retry,
    /// The subscriber could not accept this click.
    Blocked,
    /// Card present at the paste, to recheck before its delayed Enter.
    Message(u64),
}

/// Identity of the content and actions of the open card. A moved selection
/// keeps the scroll position. A replacement action must lose its mark even
/// when its label is unchanged.
pub(super) fn card_key(
    prompt: Option<&PermissionPrompt>,
    question: Option<&Question>,
    block: Option<QuestionBlock>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    if let Some(prompt) = prompt {
        (
            0_u8,
            prompt.kind,
            &prompt.title,
            &prompt.target,
            &prompt.description,
            &prompt.environment,
        )
            .hash(&mut hasher);
        prompt
            .code
            .as_ref()
            .map(|code| (&code.language, &code.text, code.truncated))
            .hash(&mut hasher);
        prompt.fields.len().hash(&mut hasher);
        for field in &prompt.fields {
            (&field.label, &field.value).hash(&mut hasher);
        }
        for option in &prompt.options {
            (&option.key, &option.label, &option.send_bytes).hash(&mut hasher);
        }
    } else if let Some(question) = question {
        if QuestionCardForm::from_question(question) == QuestionCardForm::Queued {
            // The changing second count does not identify a different group.
            (2_u8, block).hash(&mut hasher);
            for tab in &question.tabs {
                tab.title.hash(&mut hasher);
            }
            return hasher.finish();
        }
        (
            1_u8,
            block,
            &question.title,
            &question.prompt,
            question.active_tab,
            question.multi_select,
            question.allow_free_text,
        )
            .hash(&mut hasher);
        question.tabs.len().hash(&mut hasher);
        for tab in &question.tabs {
            (&tab.title, tab.answered).hash(&mut hasher);
        }
        question.review.len().hash(&mut hasher);
        for entry in &question.review {
            (&entry.question, &entry.answer).hash(&mut hasher);
        }
        for option in &question.options {
            (&option.label, &option.description).hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// True for a key that sends the draft or changes it. Such a key does
/// nothing while the composer is not shown: the person cannot see the draft.
pub(super) fn key_needs_shown_composer(
    action: Option<&ComposerAction>,
    plain_enter: bool,
    draft: &ComposerDraft,
) -> bool {
    match action {
        Some(
            ComposerAction::Submit { .. }
            | ComposerAction::InsertNewline
            | ComposerAction::HistoryPrev
            | ComposerAction::HistoryNext,
        ) => true,
        Some(_) => false,
        None => plain_enter && !draft.is_empty(),
    }
}

impl super::ComposerWidgetState {
    pub(crate) fn set_question_block(&mut self, block: Option<BlockId>, generation: u64) {
        let current = block.map(|id| QuestionBlock { id, generation });
        if current != self.question_block {
            self.last_queued_write = None;
        }
        self.question_block = current;
    }

    pub(crate) fn can_open_questions(&self, id: BlockId, generation: u64, question: &Question) -> bool {
        !self.opening_questions()
            && self.question_block == Some(QuestionBlock { id, generation })
            && self.last_card_shows(question)
    }

    /// True when the card that was painted last is the card of `question`.
    pub(crate) fn last_card_shows(&self, question: &Question) -> bool {
        self.card_measure
            .as_ref()
            .is_some_and(|card| card.key == card_key(None, Some(question), self.question_block))
    }

    pub(crate) fn question_generation(&self) -> Option<u64> {
        self.question_block.map(|block| block.generation)
    }

    pub(crate) fn note_queued_submit(&mut self) {
        self.last_queued_write = self.card_measure.as_ref().map(|card| QueuedWrite::Message(card.key));
    }

    pub(crate) fn same_group_as_submit(&self) -> bool {
        self.card_measure
            .as_ref()
            .is_some_and(|card| self.last_queued_write == Some(QueuedWrite::Message(card.key)))
    }

    pub(crate) fn note_question_open_result(&mut self, sent: bool, now: Instant) {
        // Allow the 500 ms delivery window plus one redraw margin. An
        // accepted key is not proof that the program opened the form.
        self.last_queued_write = Some(if sent {
            QueuedWrite::Opening(now + Duration::from_secs(1))
        } else {
            QueuedWrite::Blocked
        });
    }

    pub(crate) fn refresh_opening_questions(&mut self, ctx: &egui::Context, now: Instant) {
        if let Some(QueuedWrite::Opening(until)) = self.last_queued_write {
            if now >= until {
                self.last_queued_write = Some(QueuedWrite::Retry);
            } else {
                ctx.request_repaint_after(until - now);
            }
        }
    }

    pub(super) fn opening_questions(&self) -> bool {
        matches!(self.last_queued_write, Some(QueuedWrite::Opening(_)))
    }

    // Disabling the field can hand the keyboard back to the terminal.
    // A held Enter must not submit there or in the recovered draft.
    pub(crate) fn question_holds_keyboard(&self, ctx: &egui::Context) -> bool {
        self.opening_questions()
            || (self.last_queued_write == Some(QueuedWrite::Retry)
                && ctx.input(|input| {
                    input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: egui::Key::Enter,
                                pressed: true,
                                repeat: true,
                                ..
                            }
                        )
                    })
                }))
    }

    pub(super) fn question_open_hint(&self) -> Option<&'static str> {
        match self.last_queued_write {
            Some(QueuedWrite::Checking(_)) => Some("Checking question…"),
            Some(QueuedWrite::Retry) => Some("Still waiting. Try again."),
            Some(QueuedWrite::Blocked) => Some("Check the connection and pending input."),
            _ => None,
        }
    }

    /// True while the open card has the panel body alone and the composer
    /// is not shown.
    pub(super) const fn card_owns_body(&self) -> bool {
        self.card_owned_body
    }

    /// Height of the parts that the space order does not size while the
    /// composer is shown: the fixed parts of an open card with the gap below
    /// it, the stopped-draft banner and an inline refusal.
    pub(super) fn fixed_parts_outside_the_plan(&mut self) -> f32 {
        let card_fixed = self
            .card_measure
            .as_ref()
            .map_or(0.0, |card| card.fixed_with_composer + SECTION_GAP);
        if !self.card_owned_body
            && let Some(previous) = self.last_drop_rect
            && let Some(plan_parts) = self.height.painted_plan_parts()
        {
            // The frame before showed the composer: its height without the
            // parts of the plan is the height of the other parts.
            let card = self.card_measure.as_ref();
            let other_parts = previous.height() - plan_parts - card.map_or(0.0, CardMeasure::shown);
            let shown_card = card.map_or(0.0, |card| card.height - card.shown() + SECTION_GAP);
            self.composer_extras = (other_parts - shown_card).max(0.0);
        }
        card_fixed + self.composer_extras
    }
}

#[cfg(test)]
impl super::ComposerWidgetState {
    pub(super) fn card_measure(&self) -> Option<&CardMeasure> {
        self.card_measure.as_ref()
    }
}
