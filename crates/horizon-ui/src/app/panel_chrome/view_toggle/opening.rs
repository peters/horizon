//! A delayed notice beside the view tabs. The terminal stays visible and usable.

use std::time::Duration;

use egui::{Color32, FontId, Painter, Rect, Stroke, Ui, Vec2, pos2};
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus};
use horizon_core::{AgentProcessLife, ConversationFallback, PanelId, PanelView, Terminal};

use crate::theme;

const QUIET: Duration = Duration::from_millis(350);
const LONG_WAIT: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_millis(80);

/// A missing document can also mean startup, a closed panel or a lost connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum FirstDocument {
    Other,
    Waiting,
    Offline,
    Unavailable,
}

impl FirstDocument {
    pub(in crate::app) fn local(terminal: Option<&Terminal>) -> Self {
        if terminal.is_some_and(|term| AgentProcessLife::from_terminal(term) == AgentProcessLife::Alive) {
            Self::Waiting
        } else {
            Self::Other
        }
    }

    pub(in crate::app) fn remote(snapshot: Option<&RemoteConversationSnapshot>, online: bool) -> Self {
        if !online {
            return Self::Offline;
        }
        match snapshot.map(|snap| &snap.status) {
            Some(RemoteConversationStatus::Loading) | None => Self::Waiting,
            Some(RemoteConversationStatus::Fallback(_)) => Self::Unavailable,
            Some(RemoteConversationStatus::Document(_)) => Self::Other,
        }
    }
}

#[derive(Clone, Copy)]
struct Wait {
    frame: u64,
    start: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Quiet,
    Loading { elapsed: Duration, animate: bool },
    StillWaiting,
    Offline,
    Unavailable,
}

pub(super) fn notice(
    ui: &Ui,
    panel: PanelId,
    active: PanelView,
    fallback: Option<ConversationFallback>,
    source: FirstDocument,
) -> Option<Notice> {
    let id = ui.make_persistent_id(("first_conversation_document", panel.0));
    let source = match (active, fallback) {
        // The lost connection comes before each other reason: a kept conversation and the terminal can look live.
        (PanelView::Conversation, _) if source == FirstDocument::Offline => source,
        (PanelView::Conversation, Some(ConversationFallback::NotBuiltYet)) => source,
        _ => FirstDocument::Other,
    };
    if source != FirstDocument::Waiting {
        ui.ctx().data_mut(|data| data.remove::<Wait>(id));
        return match source {
            FirstDocument::Offline => Some(Notice::Offline),
            FirstDocument::Unavailable => Some(Notice::Unavailable),
            _ => None,
        };
    }

    let frame = ui.ctx().cumulative_frame_nr();
    let now = ui.input(|input| input.time);
    let elapsed = ui.ctx().data_mut(|data| {
        let wait = data.get_temp_mut_or_insert_with(id, || Wait { frame, start: now });
        // A hidden panel missed a frame. Give it a new quiet interval on return.
        if frame.saturating_sub(wait.frame) > 1 || now < wait.start {
            wait.start = now;
        }
        wait.frame = frame;
        Duration::try_from_secs_f64(now - wait.start).unwrap_or_default()
    });
    if elapsed < QUIET {
        ui.ctx().request_repaint_after(QUIET.saturating_sub(elapsed));
        return Some(Notice::Quiet);
    }
    if elapsed >= LONG_WAIT {
        return Some(Notice::StillWaiting);
    }
    ui.ctx().request_repaint_after(LONG_WAIT.saturating_sub(elapsed));
    Some(Notice::Loading {
        elapsed,
        animate: ui.style().animation_time > 0.0,
    })
}

impl Notice {
    pub(super) const fn labels(self) -> [&'static str; 3] {
        match self {
            Self::Quiet | Self::Loading { .. } => ["Loading conversation…", "Loading…", "Loading"],
            Self::StillWaiting => ["Still waiting for the conversation.", "Still waiting…", "Waiting"],
            Self::Offline => ["Home offline. Check the connection.", "Home offline", "Offline"],
            Self::Unavailable => ["Conversation unavailable.", "Unavailable", "Unavailable"],
        }
    }

    pub(super) fn paint(self, painter: &Painter, area: Rect, boost: f32) {
        if self == Self::Quiet || !area.is_positive() || !painter.clip_rect().intersects(area) {
            return;
        }
        let font = FontId::proportional(super::notice::FALLBACK_REASON_FONT_SIZE * boost);
        let text = theme::FG_SOFT();
        let Some(galley) = self
            .labels()
            .into_iter()
            .map(|label| painter.layout_no_wrap(label.to_owned(), font.clone(), text))
            .find(|galley| galley.size().x.ceil() <= area.width())
        else {
            return;
        };
        let mut left = area.left();
        if let Self::Loading { elapsed, animate: true } = self
            && galley.size().x.ceil() + 16.0 * boost <= area.width()
        {
            let center = pos2(left + 6.0 * boost, area.center().y);
            let marker = Rect::from_center_size(center, Vec2::splat(12.0 * boost));
            if painter.clip_rect().intersects(marker) {
                let arm = Vec2::angled(elapsed.as_secs_f32() * std::f32::consts::TAU / 1.4);
                painter.circle_stroke(center, 4.0 * boost, Stroke::new(boost, theme::FG_DIM()));
                painter.circle_filled(center + arm * (4.0 * boost), 1.8 * boost, text);
                painter
                    .ctx()
                    .request_repaint_after(STEP.min(LONG_WAIT.saturating_sub(elapsed)));
            }
            left += 16.0 * boost;
        }
        painter.galley(
            pos2(left, area.center().y - galley.size().y * 0.5),
            galley,
            Color32::TRANSPARENT,
        );
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, RawInput, Shape, ViewportId};
    use horizon_core::sync::{RemoteConversationState, SyncConversationFallbackReason};

    use super::*;
    use crate::test_egui::DiscardTextures;

    #[test]
    fn only_a_live_connection_waiting_for_the_first_document_shows_loading() {
        let ctx = Context::default();
        let mut snap = RemoteConversationState::new().snapshot();
        let opening = FirstDocument::remote(Some(&snap), true);
        let offline = FirstDocument::remote(Some(&snap), false);
        assert!(opening == FirstDocument::Waiting);
        assert!(offline == FirstDocument::Offline);
        assert!(FirstDocument::local(None) == FirstDocument::Other);

        let paint = |time, source, fallback| {
            let input = RawInput {
                time: Some(time),
                ..RawInput::default()
            };
            let mut shown = None;
            let _ = ctx
                .run_ui(input, |ui| {
                    shown = notice(ui, PanelId(7), PanelView::Conversation, fallback, source);
                })
                .discard_textures();
            shown
        };
        let waiting = Some(ConversationFallback::NotBuiltYet);
        assert_eq!(paint(0.0, opening, waiting), Some(Notice::Quiet));
        assert!(matches!(paint(0.5, opening, waiting), Some(Notice::Loading { .. })));
        assert_eq!(paint(2.0, offline, waiting), Some(Notice::Offline));
        assert_eq!(paint(3.0, offline, None), Some(Notice::Offline));
        assert_eq!(paint(15.0, opening, waiting), Some(Notice::Quiet));
        for reason in [
            None,
            Some(ConversationFallback::NoConversationForm),
            Some(ConversationFallback::ApprovalOpen),
            Some(ConversationFallback::Unavailable),
            Some(ConversationFallback::AlternateScreen),
            Some(ConversationFallback::AgentExited),
        ] {
            assert_eq!(paint(16.0, opening, reason), None);
            assert_eq!(paint(16.0, offline, reason), Some(Notice::Offline));
        }
        snap.status = RemoteConversationStatus::Fallback(SyncConversationFallbackReason::PanelClosed);
        let closed = FirstDocument::remote(Some(&snap), true);
        assert_eq!(paint(18.0, closed, waiting), Some(Notice::Unavailable));
        assert_eq!(paint(19.0, opening, waiting), Some(Notice::Quiet));
        let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
        assert_eq!(paint(40.0, opening, waiting), Some(Notice::Quiet));
    }

    #[test]
    fn first_document_animates_only_when_visible_and_motion_is_allowed() {
        let ctx = Context::default();
        let paint = |time, reduced, width, left| {
            let input = RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(700.0, 100.0))),
                ..RawInput::default()
            };
            let out = ctx
                .run_ui(input, |ui| {
                    ui.style_mut().animation_time = if reduced { 0.0 } else { 0.2 };
                    let area = Rect::from_min_size(pos2(10.0, 10.0), Vec2::new(width, 24.0));
                    let status = notice(
                        ui,
                        PanelId(31),
                        PanelView::Conversation,
                        Some(ConversationFallback::NotBuiltYet),
                        FirstDocument::Waiting,
                    )
                    .expect("loading");
                    let mut clip = ui.clip_rect();
                    clip.min.x = left;
                    status.paint(&ui.painter_at(clip), area, 1.0);
                })
                .discard_textures();
            let marker = out.shapes.iter().any(|s| matches!(s.shape, Shape::Circle(_)));
            let label = out.shapes.iter().find_map(|s| {
                let Shape::Text(text) = &s.shape else { return None };
                assert!(text.galley.size().x + text.pos.x <= 10.0 + width);
                Some(text.galley.text().to_owned())
            });
            (label, marker, out.viewport_output[&ViewportId::ROOT].repaint_delay)
        };
        let _ = paint(0.0, false, 300.0, 0.0);
        let _ = paint(0.1, false, 300.0, 0.0);
        let (label, marker, delay) = paint(0.5, true, 300.0, 0.0);
        assert_eq!(label.as_deref(), Some("Loading conversation…"));
        assert!(!marker);
        assert!(delay > Duration::from_secs(10), "{delay:?}");
        let (label, marker, delay) = paint(1.0, false, 300.0, 0.0);
        assert_eq!(label.as_deref(), Some("Loading conversation…"));
        assert!(marker);
        assert!(delay <= STEP);
        let (label, marker, delay) = paint(1.5, false, 300.0, 25.0);
        assert_eq!(label.as_deref(), Some("Loading conversation…"));
        assert!(!marker && delay > STEP);
        let (label, _, _) = paint(2.0, false, 80.0, 0.0);
        assert_eq!(label.as_deref(), Some("Loading…"));
        let (label, marker, delay) = paint(2.5, false, 8.0, 0.0);
        assert!(label.is_none() && !marker && delay > STEP);
        let (label, marker, _) = paint(12.0, false, 300.0, 0.0);
        assert_eq!(label.as_deref(), Some("Still waiting for the conversation."));
        assert!(!marker);
        assert_eq!(paint(13.0, false, 300.0, 0.0).2, Duration::MAX);
    }
}
