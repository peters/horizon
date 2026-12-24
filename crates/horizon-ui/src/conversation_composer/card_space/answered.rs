//! One answer for each painted card. The agent can show its next prompt before
//! the card does. Until the next card is painted, another key or click belongs
//! to the answered card, and the agent must not get it for a prompt that the
//! person did not see.

use std::time::{Duration, Instant};

use egui::{Align2, Context, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use horizon_conversation::Question;

use super::card_size;
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::Target;
use crate::theme;

/// The agent did not take the key, or its next prompt has the same content.
/// After this time, the person can answer the card again.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);

/// The answer of the card that was painted last.
#[derive(Clone, Copy)]
pub(in crate::conversation_composer) struct AnsweredCard {
    key: u64,
    until: Instant,
    /// The answer has no result from the other device.
    on_its_way: bool,
}

impl ComposerWidgetState {
    /// The keys that complete the painted card went out.
    pub(crate) fn note_card_answer(&mut self, now: Instant) {
        self.deliveries.answered = self.card_measure.as_ref().map(|card| AnsweredCard {
            key: card.key,
            until: now + ANSWER_LIMIT,
            on_its_way: false,
        });
    }

    /// `question` is the newest one, and `target` is the panel of a mirror on
    /// its home. While an input for it waits for its result, or its Enter waits
    /// for the Submit row, the time limit does not start: on a slow link the
    /// keys can arrive long after the press.
    pub(crate) fn refresh_card_answer(
        &mut self,
        ctx: &Context,
        now: Instant,
        question: Option<&Question>,
        target: Option<Target<'_>>,
    ) {
        self.refresh_answer_sign(ctx, now, question, target);
        let enter_waits = self.submit_pending;
        let Some(answer) = &mut self.deliveries.answered else {
            return;
        };
        answer.on_its_way = target.is_some_and(|(sub, node, panel)| enter_waits || sub.input_on_its_way(node, panel));
        if answer.on_its_way {
            answer.until = now + ANSWER_LIMIT;
        } else if now >= answer.until {
            self.deliveries.answered = None;
            return;
        }
        ctx.request_repaint_after(answer.until - now);
    }

    /// True until the card after the answered one is painted, and while an
    /// answer to the painted card can still arrive.
    pub(crate) fn card_is_answered(&self) -> bool {
        self.deliveries.answered.is_some() || self.deliveries.card_answers.blocks_card()
    }

    /// The other device did not take or refuse the answer yet. The options of
    /// the card `key` look disabled then.
    pub(in crate::conversation_composer) fn card_answer_waits(&self, key: u64) -> bool {
        self.deliveries.card_answers.blocks_card()
            || self
                .deliveries
                .answered
                .is_some_and(|answer| answer.key == key && answer.on_its_way)
    }

    /// `painted` is the card of the last frame. Another card, or no card, ends
    /// the answer. The card of this frame is too new: the keys of this frame
    /// came before it.
    pub(in crate::conversation_composer) fn settle_card_answer(&mut self, painted: Option<u64>) {
        if self
            .deliveries
            .answered
            .is_some_and(|answer| painted != Some(answer.key))
        {
            self.deliveries.answered = None;
        }
    }

    /// The state of the answer of the card `key`. It lies on the top right
    /// corner of the card, above `first_choice`, and moves nothing. `alone`:
    /// the card has the panel body alone. The badge holds the sentence when the
    /// composer does not show it.
    pub(in crate::conversation_composer) fn paint_card_answer(
        &self,
        ui: &Ui,
        card: Rect,
        key: u64,
        first_choice: Option<Rect>,
        alone: bool,
    ) {
        let answers = &self.deliveries.card_answers;
        let answered = self.deliveries.answered.filter(|answer| answer.key == key);
        let Some((text, color)) = answers.badge().or_else(|| {
            answered.map(|answer| {
                let text = if answer.on_its_way { "Sending" } else { "Sent" };
                (text, theme::FG_SOFT())
            })
        }) else {
            return;
        };
        let painter = ui.painter();
        let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(card_size(ui, 11.5)), color);
        let size = galley.size() + vec2(12.0, 4.0);
        let lowest = first_choice.map_or(f32::INFINITY, |choice| choice.top() - size.y - 1.0);
        let top = (card.top() + 8.0).min(lowest).max(card.top() + 1.0);
        let badge = Align2::RIGHT_TOP.anchor_size(pos2(card.right() - 8.0, top), size);
        painter.rect(
            badge,
            CornerRadius::same(6),
            theme::BG(),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        painter.galley(badge.min + vec2(6.0, 2.0), galley, color);
        if let Some((line, _)) = answers.line().filter(|_| alone || answers.field_line().is_none()) {
            ui.interact(badge, ui.scope_id().with("card_answer_sign"), Sense::hover())
                .on_hover_text(line);
        }
    }
}
