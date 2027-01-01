//! Row-2 view tabs (`Conversation` / `Terminal`) for agent panels.
//!
//! Words only (no icons, no framed buttons), with a 2 px accent segment sitting
//! in the hairline directly above the active word and a 15 px vertex-colored
//! soft glow beneath it.

mod notice;
mod opening;
mod waiting;

pub(in crate::app) use opening::FirstDocument;
pub(in crate::app) use waiting::UnsentCount;

use std::sync::Arc;

use egui::epaint::{Mesh, Vertex};
use egui::{Color32, FontId, Galley, Painter, Pos2, Rect, Shape, pos2};
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncConversationFallbackReason};
use horizon_core::{ConversationFallback, PanelView, ShortcutBinding};

use crate::theme;

#[cfg(test)]
use self::notice::fallback_inline_reason;
pub(in crate::app) use self::notice::segment_tooltip;
use super::head::PanelHead;

const LABEL_FONT_SIZE: f32 = 12.5;
const TAB_WORD_GAP: f32 = 18.0;
const TAB_HIT_PAD_X: f32 = 6.0;
const SEGMENT_HEIGHT: f32 = 2.0;
const GLOW_HEIGHT: f32 = 15.0;
const GLOW_EXTRA_SIDE: f32 = 22.0;
const GLOW_PEAK_ALPHA: f32 = 0.20;

const CONVERSATION_LABEL: &str = "Conversation";
const TERMINAL_LABEL: &str = "Terminal";
const FALLBACK_REASON_GAP: f32 = 10.0;

/// Cached measured widths for the two static tab labels, invalidated when the
/// theme or display scale changes. Galleys are shaped via
/// `painter.layout_no_wrap` on paint so they never hold stale font-atlas UVs.
#[derive(Default)]
pub(in crate::app) struct ViewToggleGalleyCache {
    theme: Option<theme::ResolvedTheme>,
    pixels_per_point_bits: u32,
    boost_bits: u32,
    conv_width: f32,
    term_width: f32,
}

impl ViewToggleGalleyCache {
    pub(in crate::app) fn invalidate(&mut self) {
        self.theme = None;
        self.pixels_per_point_bits = 0;
        self.boost_bits = 0;
        self.conv_width = 0.0;
        self.term_width = 0.0;
    }

    fn sync_context(&mut self, painter: &Painter, boost: f32) {
        let current = theme::current_theme();
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        let boost_bits = boost.to_bits();
        if self.theme != Some(current) || self.pixels_per_point_bits != ppp_bits || self.boost_bits != boost_bits {
            self.invalidate();
            self.theme = Some(current);
            self.pixels_per_point_bits = ppp_bits;
            self.boost_bits = boost_bits;
        }
    }

    pub(in crate::app) fn label_widths(&mut self, painter: &Painter, boost: f32) -> (f32, f32) {
        self.sync_context(painter, boost);
        if self.conv_width <= 0.0 {
            let color = theme::FG();
            let conv = Self::galley(painter, CONVERSATION_LABEL, color, boost);
            let term = Self::galley(painter, TERMINAL_LABEL, color, boost);
            self.conv_width = conv.size().x.ceil();
            self.term_width = term.size().x.ceil();
        }
        (self.conv_width, self.term_width)
    }

    fn galley(painter: &Painter, text: &'static str, color: Color32, boost: f32) -> Arc<Galley> {
        painter.layout_no_wrap(text.to_owned(), FontId::proportional(LABEL_FONT_SIZE * boost), color)
    }
}

/// Pure geometry of the row-2 view tabs for hit-testing and painting.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ViewToggleRects {
    pub conversation_word: Rect,
    pub terminal_word: Rect,
    pub conversation: Rect,
    pub terminal: Rect,
    pub hairline_y: f32,
    pub boost: f32,
}

impl ViewToggleRects {
    /// Rightmost x-coordinate of the tab words.
    #[must_use]
    pub(in crate::app) fn right_edge(self) -> f32 {
        self.terminal_word.max.x
    }

    /// The accent segment sitting in the hairline directly above the active word.
    #[must_use]
    pub(in crate::app) fn active_segment_rect(self, active: PanelView) -> Rect {
        let word = match active {
            PanelView::Conversation => self.conversation_word,
            PanelView::Terminal => self.terminal_word,
        };
        Rect::from_min_max(
            pos2(word.min.x, self.hairline_y),
            pos2(word.max.x, self.hairline_y + SEGMENT_HEIGHT * self.boost),
        )
    }
}

/// Visual state passed into the row-2 view tabs painter.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ViewToggleChrome {
    pub active_view: PanelView,
    pub fallback: Option<ConversationFallback>,
    pub input_blocked: bool,
    pub conv_hovered: bool,
    pub term_hovered: bool,
    pub accent: Color32,
    pub reason_min_x: f32,
    pub reason_max_x: f32,
}

/// Fallback that a mirrored panel shows for the conversation state that its home sent. `None`
/// shows the mirrored document.
#[must_use]
pub(in crate::app) fn remote_fallback(snapshot: Option<&RemoteConversationSnapshot>) -> Option<ConversationFallback> {
    use SyncConversationFallbackReason as Reason;

    let Some(snapshot) = snapshot else {
        return Some(ConversationFallback::NotBuiltYet);
    };
    match &snapshot.status {
        RemoteConversationStatus::Document(_) => None,
        RemoteConversationStatus::Fallback(Reason::AlternateScreen) => Some(ConversationFallback::AlternateScreen),
        RemoteConversationStatus::Fallback(Reason::NoConversationForm) => {
            Some(ConversationFallback::NoConversationForm)
        }
        RemoteConversationStatus::Fallback(Reason::AgentExited) => Some(ConversationFallback::AgentExited),
        RemoteConversationStatus::Fallback(Reason::NotAnAgent) => Some(ConversationFallback::NotAnAgent),
        RemoteConversationStatus::Fallback(Reason::Unavailable) if snapshot.approval_open => {
            Some(ConversationFallback::ApprovalOpen)
        }
        RemoteConversationStatus::Fallback(Reason::Unavailable) => Some(ConversationFallback::Unavailable),
        RemoteConversationStatus::Loading | RemoteConversationStatus::Fallback(_) => {
            Some(ConversationFallback::NotBuiltYet)
        }
    }
}

/// Whether an automatic fallback is currently showing the terminal while the
/// panel's chosen view remains [`PanelView::Conversation`].
#[must_use]
pub(in crate::app) const fn is_fallback_active(active_view: PanelView, fallback: Option<ConversationFallback>) -> bool {
    matches!(active_view, PanelView::Conversation)
        && matches!(
            fallback,
            Some(
                ConversationFallback::AlternateScreen
                    | ConversationFallback::NoConversationForm
                    | ConversationFallback::NotBuiltYet
                    | ConversationFallback::Unavailable
                    | ConversationFallback::AgentExited
                    | ConversationFallback::ApprovalOpen
            )
        )
}

/// View currently displayed in the panel body (always [`PanelView::Terminal`]
/// during an automatic fallback so the active tab tells the truth).
#[must_use]
pub(in crate::app) const fn displayed_view(
    active_view: PanelView,
    fallback: Option<ConversationFallback>,
) -> PanelView {
    if is_fallback_active(active_view, fallback) {
        PanelView::Terminal
    } else {
        active_view
    }
}

/// Compute the view tab rectangles inside `head.row2`, or `None` when the head
/// has no row 2.
pub(in crate::app) fn layout_view_toggle(
    painter: &Painter,
    cache: &mut ViewToggleGalleyCache,
    head: PanelHead,
) -> Option<ViewToggleRects> {
    let row2 = head.row2?;
    let boost = head.boost;
    let (conv_w, term_w) = cache.label_widths(painter, boost);
    let ppp = painter.ctx().pixels_per_point().max(1.0);
    let hairline_y = (row2.min.y * ppp).round() / ppp;
    let hit_pad = TAB_HIT_PAD_X * boost;

    let conv_left = row2.min.x + head.pad_x;
    let conversation_word = Rect::from_min_max(pos2(conv_left, row2.min.y), pos2(conv_left + conv_w, row2.max.y));
    let term_left = conversation_word.max.x + TAB_WORD_GAP * boost;
    let terminal_word = Rect::from_min_max(pos2(term_left, row2.min.y), pos2(term_left + term_w, row2.max.y));

    let conversation = Rect::from_min_max(
        pos2((conversation_word.min.x - hit_pad).max(row2.min.x), row2.min.y),
        pos2(conversation_word.max.x + hit_pad, row2.max.y),
    );
    let terminal = Rect::from_min_max(
        pos2(terminal_word.min.x - hit_pad, row2.min.y),
        pos2((terminal_word.max.x + hit_pad).min(row2.max.x), row2.max.y),
    );

    Some(ViewToggleRects {
        conversation_word,
        terminal_word,
        conversation,
        terminal,
        hairline_y,
        boost,
    })
}

/// Paint the row-2 `Conversation` and `Terminal` tabs, the accent segment
/// on the hairline, the soft glow mesh under it, and any active automatic
/// fallback reason.
#[profiling::function]
fn paint_view_toggle(
    painter: &Painter,
    rects: ViewToggleRects,
    state: ViewToggleChrome,
    opening: Option<opening::Notice>,
) {
    let boost = rects.boost;
    let shown_view = displayed_view(state.active_view, state.fallback);
    let segment_color = state.accent;
    let segment_rect = rects.active_segment_rect(shown_view);
    let glow_extra = GLOW_EXTRA_SIDE * boost;
    let glow_rect = Rect::from_min_max(
        pos2(segment_rect.min.x - glow_extra, rects.hairline_y + 1.0),
        pos2(
            segment_rect.max.x + glow_extra,
            rects.hairline_y + 1.0 + GLOW_HEIGHT * boost,
        ),
    );
    painter.add(Shape::mesh(build_segment_glow_mesh(glow_rect, segment_color)));
    painter.rect_filled(segment_rect, 0.0, segment_color);

    // Inactive tab labels are controls, so they use FG_SOFT and not the de-emphasis tier FG_DIM.
    let conv_color = if shown_view == PanelView::Conversation || state.conv_hovered {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let term_color = if shown_view == PanelView::Terminal || state.term_hovered {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };

    let conv_galley = ViewToggleGalleyCache::galley(painter, CONVERSATION_LABEL, conv_color, boost);
    painter.galley(
        pos2(
            rects.conversation_word.min.x,
            rects.conversation_word.center().y - conv_galley.size().y * 0.5,
        ),
        conv_galley,
        Color32::TRANSPARENT,
    );

    let term_galley = ViewToggleGalleyCache::galley(painter, TERMINAL_LABEL, term_color, boost);
    painter.galley(
        pos2(
            rects.terminal_word.min.x,
            rects.terminal_word.center().y - term_galley.size().y * 0.5,
        ),
        term_galley,
        Color32::TRANSPARENT,
    );

    let reason_left = state.reason_min_x;
    let area = Rect::from_min_max(
        pos2(reason_left, rects.terminal_word.min.y),
        pos2(state.reason_max_x, rects.terminal_word.max.y),
    );
    let line = painter.with_clip_rect(painter.clip_rect().intersect(area));
    if let Some(opening) = opening {
        opening.paint(&line, area, boost);
    } else if let Some(galley) = notice::layout(painter, state, boost, area.width()) {
        line.galley(
            pos2(reason_left, rects.terminal_word.center().y - galley.size().y * 0.5),
            galley,
            Color32::TRANSPARENT,
        );
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped [0.0, 255.0] alpha fits in u8"
)]
fn build_segment_glow_mesh(rect: Rect, color: Color32) -> Mesh {
    const COLS: u8 = 8;
    const ROWS: u8 = 3;
    let mut mesh = Mesh::default();
    let [red, green, blue, _] = color.to_srgba_unmultiplied();

    for row in 0..=ROWS {
        let frac_y = f32::from(row) / f32::from(ROWS);
        let pos_y = rect.min.y + frac_y * rect.height();
        for col in 0..=COLS {
            let frac_x = f32::from(col) / f32::from(COLS);
            let norm_x = frac_x * 2.0 - 1.0;
            let pos_x = rect.min.x + frac_x * rect.width();
            let dist = norm_x.hypot(frac_y).min(1.0);
            let alpha = ((1.0 - dist).powf(1.5) * GLOW_PEAK_ALPHA * 255.0).round() as u8;
            mesh.vertices.push(Vertex {
                pos: Pos2::new(pos_x, pos_y),
                uv: egui::epaint::WHITE_UV,
                color: Color32::from_rgba_unmultiplied(red, green, blue, alpha),
            });
        }
    }

    let stride = u32::from(COLS) + 1;
    for row in 0..u32::from(ROWS) {
        for col in 0..u32::from(COLS) {
            let tl = row * stride + col;
            let tr = tl + 1;
            let bl = (row + 1) * stride + col;
            let br = bl + 1;
            mesh.indices.extend_from_slice(&[tl, tr, bl, tr, br, bl]);
        }
    }

    mesh
}

/// Register click/hover interactions for the row-2 tabs, attach tooltips, and
/// paint the tabs + accent segment + glow. Returns `Some(PanelView)` when a tab
/// was clicked.
#[expect(
    clippy::too_many_arguments,
    reason = "single entry point keeping panel area orchestration concise"
)]
pub(in crate::app) fn show_view_toggle(
    ui: &mut egui::Ui,
    panel_id: horizon_core::PanelId,
    head_rect: Rect,
    rects: ViewToggleRects,
    active_view: PanelView,
    fallback: Option<ConversationFallback>,
    first_document: FirstDocument,
    shortcut: Option<ShortcutBinding>,
    accent: Color32,
    reason_max_x: f32,
    unsent: UnsentCount,
    input_blocked: bool,
    interactive: bool,
) -> Option<PanelView> {
    let sense = if interactive {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let conv_response = ui.interact(
        rects.conversation,
        ui.make_persistent_id(("panel_view_conv", panel_id.0)),
        sense,
    );
    let term_response = ui.interact(
        rects.terminal,
        ui.make_persistent_id(("panel_view_term", panel_id.0)),
        sense,
    );
    let conv_hovered = conv_response.hovered();
    let term_hovered = term_response.hovered();
    let conv_clicked = interactive && conv_response.clicked();
    let term_clicked = interactive && term_response.clicked();
    let fallback = fallback.filter(|reason| {
        active_view == PanelView::Conversation
            || !matches!(
                reason,
                ConversationFallback::ApprovalOpen
                    | ConversationFallback::NotBuiltYet
                    | ConversationFallback::AgentExited
                    | ConversationFallback::Unavailable
            )
    });
    let source = if ui.clip_rect().intersects(head_rect) {
        first_document
    } else {
        FirstDocument::Other
    };
    let opening = opening::notice(ui, panel_id, active_view, fallback, source);
    let tooltip = |tab| match opening {
        Some(opening::Notice::Quiet) => segment_tooltip(tab, None, shortcut, input_blocked),
        Some(status) => {
            let name = segment_tooltip(tab, None, shortcut, input_blocked);
            format!("{name}. {}", status.labels()[0])
        }
        None => segment_tooltip(tab, fallback, shortcut, input_blocked),
    };
    if conv_hovered {
        conv_response.on_hover_text(tooltip(PanelView::Conversation));
    }
    if term_hovered {
        term_response.on_hover_text(tooltip(PanelView::Terminal));
    }
    let covered = displayed_view(active_view, fallback) == PanelView::Terminal;
    let unsent = if covered { unsent } else { UnsentCount::default() };
    let (tabs_right, waiting_clicked) = waiting::show(ui, panel_id, rects, reason_max_x, unsent, interactive);
    let clicked = if conv_clicked || waiting_clicked {
        Some(PanelView::Conversation)
    } else if term_clicked {
        Some(PanelView::Terminal)
    } else {
        None
    };
    paint_view_toggle(
        &ui.painter_at(head_rect),
        rects,
        ViewToggleChrome {
            active_view,
            fallback,
            input_blocked,
            conv_hovered,
            term_hovered,
            accent,
            reason_min_x: tabs_right + FALLBACK_REASON_GAP * rects.boost,
            reason_max_x,
        },
        opening,
    );
    clicked
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};
    use horizon_core::PanelView;
    use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncConversationFallbackReason};

    use crate::app::panel_chrome::head::PanelHead;
    use crate::test_egui::DiscardTextures;

    use super::{
        GLOW_EXTRA_SIDE, GLOW_HEIGHT, SEGMENT_HEIGHT, TAB_HIT_PAD_X, ViewToggleGalleyCache, layout_view_toggle,
    };

    #[test]
    fn active_segment_matches_word_width_and_sits_on_hairline() {
        let ctx = egui::Context::default();
        let mut cache = ViewToggleGalleyCache::default();
        let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(600.0, 400.0));
        let head = PanelHead::for_rect(panel, true);
        let mut rects = None;

        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                rects = layout_view_toggle(ui.painter(), &mut cache, head);
            })
            .discard_textures();

        let rects = rects.expect("two-row head produces view toggle rects");
        for (view, word, hit) in [
            (PanelView::Conversation, rects.conversation_word, rects.conversation),
            (PanelView::Terminal, rects.terminal_word, rects.terminal),
        ] {
            let seg = rects.active_segment_rect(view);
            assert!((seg.min.x - word.min.x).abs() <= f32::EPSILON);
            assert!((seg.max.x - word.max.x).abs() <= f32::EPSILON);
            assert!((seg.min.y - rects.hairline_y).abs() <= f32::EPSILON);
            assert!((seg.height() - SEGMENT_HEIGHT).abs() <= f32::EPSILON);
            assert!(hit.width() > seg.width());
            assert!((hit.max.x - word.max.x - TAB_HIT_PAD_X).abs() <= f32::EPSILON);
        }
        assert!(!rects.conversation.intersect(rects.terminal).is_positive());
        assert!((GLOW_EXTRA_SIDE * 2.0 - 44.0).abs() <= f32::EPSILON);
        assert!((GLOW_HEIGHT - 15.0).abs() <= f32::EPSILON);
    }

    fn snapshot(reason: SyncConversationFallbackReason, approval_open: bool) -> RemoteConversationSnapshot {
        RemoteConversationSnapshot {
            status: RemoteConversationStatus::Fallback(reason),
            stream_epoch: 1,
            needs_resync: false,
            history_document: None,
            history_gap_start: None,
            history_generation: 0,
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
            loading_older: false,
            full_generation: 0,
            approval_open,
            prompt_suggestion: None,
            unobserved_since: None,
        }
    }

    #[test]
    fn mirrored_panel_names_an_open_approval_instead_of_a_start() {
        use horizon_core::ConversationFallback;

        use super::{fallback_inline_reason, remote_fallback};

        let approval = snapshot(SyncConversationFallbackReason::Unavailable, true);
        assert_eq!(
            remote_fallback(Some(&approval)),
            Some(ConversationFallback::ApprovalOpen)
        );
        let reason = fallback_inline_reason(PanelView::Conversation, remote_fallback(Some(&approval)), false)
            .expect("an open approval has a visible reason");
        assert!(reason.contains("asks for an approval"), "got {reason:?}");
        assert!(!reason.contains("Starting"), "got {reason:?}");

        // A missing flag can also mean an older peer or an unavailable document.
        let old_home = snapshot(SyncConversationFallbackReason::Unavailable, false);
        assert_eq!(
            remote_fallback(Some(&old_home)),
            Some(ConversationFallback::Unavailable)
        );
        // The flag has no effect on a reason that has its own notice.
        let full_screen = snapshot(SyncConversationFallbackReason::AlternateScreen, true);
        assert_eq!(
            remote_fallback(Some(&full_screen)),
            Some(ConversationFallback::AlternateScreen)
        );
        let closed = snapshot(SyncConversationFallbackReason::PanelClosed, true);
        assert_ne!(remote_fallback(Some(&closed)), Some(ConversationFallback::ApprovalOpen));
        assert_eq!(remote_fallback(None), Some(ConversationFallback::NotBuiltYet));
    }

    #[test]
    fn mirrored_panel_names_only_confirmed_exits_as_ended() {
        use super::{fallback_inline_reason, remote_fallback};

        for approval_open in [false, true] {
            let ended = snapshot(SyncConversationFallbackReason::AgentExited, approval_open);
            let fallback = remote_fallback(Some(&ended));
            for input_blocked in [false, true] {
                assert_eq!(
                    fallback_inline_reason(PanelView::Conversation, fallback, input_blocked),
                    Some("· Ended")
                );
                assert_eq!(
                    fallback_inline_reason(PanelView::Terminal, fallback, input_blocked),
                    None
                );
                for tab in [PanelView::Conversation, PanelView::Terminal] {
                    let tip = super::segment_tooltip(tab, fallback, None, input_blocked);
                    assert!(tip.contains("agent ended"), "got {tip:?}");
                    assert!(!tip.contains("starts"), "got {tip:?}");
                }
            }
        }

        for reason in [
            SyncConversationFallbackReason::Unavailable,
            SyncConversationFallbackReason::NotAnAgent,
            SyncConversationFallbackReason::PanelClosed,
            SyncConversationFallbackReason::NoConversationForm,
            SyncConversationFallbackReason::AlternateScreen,
        ] {
            let other = snapshot(reason, false);
            let fallback = remote_fallback(Some(&other));
            assert_ne!(
                fallback_inline_reason(PanelView::Conversation, fallback, false),
                Some("· Ended")
            );
        }
        let mut loading = snapshot(SyncConversationFallbackReason::AgentExited, false);
        loading.status = RemoteConversationStatus::Loading;
        assert_eq!(
            fallback_inline_reason(PanelView::Conversation, remote_fallback(Some(&loading)), false),
            Some("· Starting…")
        );
    }

    #[test]
    fn fallback_highlights_terminal_tab_and_provides_visible_reason() {
        use horizon_core::ConversationFallback;

        use super::{displayed_view, fallback_inline_reason, is_fallback_active, segment_tooltip};

        for (fb, expected_reason) in [
            (ConversationFallback::NoConversationForm, "No conversation yet"),
            (ConversationFallback::AlternateScreen, "Full-screen app"),
            (ConversationFallback::NotBuiltYet, "Starting"),
            (ConversationFallback::Unavailable, "Check Terminal"),
            (ConversationFallback::AgentExited, "Ended"),
            (ConversationFallback::ApprovalOpen, "asks for an approval"),
        ] {
            assert!(is_fallback_active(PanelView::Conversation, Some(fb)));
            assert_eq!(
                displayed_view(PanelView::Conversation, Some(fb)),
                PanelView::Terminal,
                "active tab must tell the truth when fallback {fb:?} shows Terminal"
            );
            let reason = fallback_inline_reason(PanelView::Conversation, Some(fb), false)
                .expect("fallback must provide a visible inline reason");
            assert!(reason.contains(expected_reason), "got {reason:?}");
            let term_tip = segment_tooltip(PanelView::Terminal, Some(fb), None, false);
            assert!(term_tip.contains("automatically"), "got {term_tip:?}");
        }

        // Normal Conversation view with a document: Conversation tab is active, no reason.
        assert!(!is_fallback_active(PanelView::Conversation, None));
        assert_eq!(displayed_view(PanelView::Conversation, None), PanelView::Conversation);
        assert_eq!(fallback_inline_reason(PanelView::Conversation, None, false), None);

        // Explicit Terminal view chosen by the user: Terminal tab is active, no fallback reason.
        assert!(!is_fallback_active(
            PanelView::Terminal,
            Some(ConversationFallback::NoConversationForm)
        ));
        assert_eq!(
            displayed_view(PanelView::Terminal, Some(ConversationFallback::NoConversationForm)),
            PanelView::Terminal
        );
        assert_eq!(
            fallback_inline_reason(
                PanelView::Terminal,
                Some(ConversationFallback::NoConversationForm),
                false
            ),
            None
        );
    }
}
