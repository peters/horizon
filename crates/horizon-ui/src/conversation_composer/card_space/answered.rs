//! One answer for each painted card. The agent can show its next prompt before
//! the card does. Until the next card is painted, another key or click belongs
//! to the answered card, and the agent must not get it for a prompt that the
//! person did not see.

use std::time::{Duration, Instant};

use egui::{Align2, Context, CornerRadius, FontId, Rect, Stroke, StrokeKind, Ui, pos2, vec2};

use super::card_size;
use crate::conversation_composer::ComposerWidgetState;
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

    /// `on_its_way` tells if an input for this panel still waits for its result.
    /// The time limit starts after that result: on a slow link the keys can
    /// arrive long after the press.
    pub(crate) fn refresh_card_answer(&mut self, ctx: &Context, now: Instant, on_its_way: impl FnOnce() -> bool) {
        let Some(answer) = &mut self.deliveries.answered else {
            return;
        };
        answer.on_its_way = on_its_way();
        if answer.on_its_way {
            answer.until = now + ANSWER_LIMIT;
        } else if now >= answer.until {
            self.deliveries.answered = None;
            return;
        }
        ctx.request_repaint_after(answer.until - now);
    }

    /// True until the card after the answered one is painted.
    pub(crate) fn card_is_answered(&self) -> bool {
        self.deliveries.answered.is_some()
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
    /// corner of the card and moves nothing.
    pub(in crate::conversation_composer) fn paint_card_answer(&self, ui: &Ui, card: Rect, key: u64) {
        let Some(answer) = self.deliveries.answered.filter(|answer| answer.key == key) else {
            return;
        };
        let text = if answer.on_its_way { "Sending" } else { "Sent" };
        let painter = ui.painter();
        let galley = painter.layout_no_wrap(
            text.to_owned(),
            FontId::proportional(card_size(ui, 11.5)),
            theme::FG_SOFT(),
        );
        let size = galley.size() + vec2(12.0, 4.0);
        let badge = Align2::RIGHT_TOP.anchor_size(pos2(card.right() - 8.0, card.top() + 8.0), size);
        painter.rect(
            badge,
            CornerRadius::same(6),
            theme::BG(),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        painter.galley(badge.min + vec2(6.0, 2.0), galley, theme::FG_SOFT());
    }
}
