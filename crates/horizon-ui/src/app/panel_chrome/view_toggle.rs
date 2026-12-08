//! Two-segment titlebar view switch (`Conversation` | `Terminal`) for agent panels.
//!
//! Draws vector icons and cached label galleys using only `theme::*` tokens,
//! collapses to icon-only below [`COMPACT_PANEL_WIDTH`], and builds hover
//! tooltips lazily on hover.

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2};
use horizon_core::{ConversationFallback, PanelView, ShortcutBinding};

use crate::app::util::primary_shortcut_label;
use crate::theme;

const BUTTON_HEIGHT: f32 = 24.0;
const BUTTON_GAP: f32 = 4.0;
const BUTTON_RADIUS: u8 = 8;
const BUTTON_PAD_X: f32 = 9.0;
const ICON_SIZE: f32 = 14.0;
const ICON_LABEL_GAP: f32 = 6.0;
const COMPACT_BUTTON_WIDTH: f32 = 28.0;
const LABEL_FONT_SIZE: f32 = 12.0;
/// Panels narrower than this hide the segment labels and show icons only.
pub(in crate::app) const COMPACT_PANEL_WIDTH: f32 = 560.0;
/// Minimum space kept to the left of the control so it never covers the title dot.
const MIN_TITLE_SPACE: f32 = 12.0;
const TITLEBAR_GAP: f32 = 8.0;

const CONVERSATION_LABEL: &str = "Conversation";
const TERMINAL_LABEL: &str = "Terminal";

/// Cached measured widths for the two static segment labels, invalidated when
/// the theme or display scale changes. Galleys themselves are shaped via
/// `painter.layout_no_wrap` when painted so they never hold stale font-atlas UVs.
#[derive(Default)]
pub(in crate::app) struct ViewToggleGalleyCache {
    theme: Option<theme::ResolvedTheme>,
    pixels_per_point_bits: u32,
    conv_width: f32,
    term_width: f32,
}

impl ViewToggleGalleyCache {
    pub(in crate::app) fn invalidate(&mut self) {
        self.theme = None;
        self.pixels_per_point_bits = 0;
        self.conv_width = 0.0;
        self.term_width = 0.0;
    }

    fn sync_context(&mut self, painter: &Painter) {
        let current = theme::current_theme();
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        if self.theme != Some(current) || self.pixels_per_point_bits != ppp_bits {
            self.theme = Some(current);
            self.pixels_per_point_bits = ppp_bits;
            self.conv_width = 0.0;
            self.term_width = 0.0;
        }
    }

    fn label_widths(&mut self, painter: &Painter) -> (f32, f32) {
        self.sync_context(painter);
        if self.conv_width <= 0.0 {
            let color = theme::FG();
            let conv = Self::galley(painter, CONVERSATION_LABEL, color);
            let term = Self::galley(painter, TERMINAL_LABEL, color);
            self.conv_width = conv.size().x.ceil();
            self.term_width = term.size().x.ceil();
        }
        (self.conv_width, self.term_width)
    }

    fn galley(painter: &Painter, text: &'static str, color: Color32) -> Arc<Galley> {
        painter.layout_no_wrap(text.to_owned(), FontId::proportional(LABEL_FONT_SIZE), color)
    }
}

/// Pure geometry of the titlebar view toggle for hit-testing and painting.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ViewToggleRects {
    pub outer: Rect,
    pub conversation: Rect,
    pub terminal: Rect,
    pub compact: bool,
}

/// Visual state passed into the titlebar view toggle painter.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ViewToggleChrome {
    pub active_view: PanelView,
    pub fallback: Option<ConversationFallback>,
    pub conv_hovered: bool,
    pub term_hovered: bool,
}

/// Compute the view toggle's rectangles inside `titlebar_rect` to the left of
/// `right_edge`, or `None` if the panel is too narrow to fit the control
/// without overlapping `min_left`.
pub(in crate::app) fn layout_view_toggle(
    painter: &Painter,
    cache: &mut ViewToggleGalleyCache,
    panel_width: f32,
    titlebar_rect: Rect,
    min_left: f32,
    right_edge: f32,
) -> Option<ViewToggleRects> {
    let compact = panel_width <= COMPACT_PANEL_WIDTH;
    let (conv_w, term_w) = if compact {
        (COMPACT_BUTTON_WIDTH, COMPACT_BUTTON_WIDTH)
    } else {
        let (conv_label_w, term_label_w) = cache.label_widths(painter);
        (
            BUTTON_PAD_X * 2.0 + ICON_SIZE + ICON_LABEL_GAP + conv_label_w,
            BUTTON_PAD_X * 2.0 + ICON_SIZE + ICON_LABEL_GAP + term_label_w,
        )
    };
    let total_w = conv_w + BUTTON_GAP + term_w;
    let left = right_edge - TITLEBAR_GAP - total_w;
    if left < min_left + MIN_TITLE_SPACE {
        return None;
    }

    let center_y = titlebar_rect.center().y;
    let top = center_y - BUTTON_HEIGHT * 0.5;
    let bottom = center_y + BUTTON_HEIGHT * 0.5;

    let conversation = Rect::from_min_max(pos2(left, top), pos2(left + conv_w, bottom));
    let terminal = Rect::from_min_max(
        pos2(conversation.max.x + BUTTON_GAP, top),
        pos2(conversation.max.x + BUTTON_GAP + term_w, bottom),
    );
    let outer = conversation.union(terminal);
    Some(ViewToggleRects {
        outer,
        conversation,
        terminal,
        compact,
    })
}

/// Paint the two-segment `Conversation` | `Terminal` control.
pub(in crate::app) fn paint_view_toggle(painter: &Painter, rects: ViewToggleRects, state: ViewToggleChrome) {
    let fallback_active = state.active_view == PanelView::Conversation
        && matches!(
            state.fallback,
            Some(ConversationFallback::AlternateScreen | ConversationFallback::NoConversationForm)
        );
    let conv_visual = if state.active_view == PanelView::Conversation {
        if fallback_active {
            SegmentVisual::SelectedFallback
        } else {
            SegmentVisual::Selected
        }
    } else if state.conv_hovered {
        SegmentVisual::Hovered
    } else {
        SegmentVisual::Idle
    };
    let term_visual = if state.active_view == PanelView::Terminal {
        SegmentVisual::Selected
    } else if state.term_hovered {
        SegmentVisual::Hovered
    } else {
        SegmentVisual::Idle
    };
    paint_segment(
        painter,
        rects.conversation,
        rects.compact,
        SegmentKind::Conversation,
        conv_visual,
    );
    paint_segment(
        painter,
        rects.terminal,
        rects.compact,
        SegmentKind::Terminal,
        term_visual,
    );
}

/// Lazily format the tooltip for one segment when hovered.
pub(in crate::app) fn segment_tooltip(
    segment: PanelView,
    fallback: Option<ConversationFallback>,
    shortcut: Option<ShortcutBinding>,
) -> String {
    let key_suffix = shortcut.map_or_else(String::new, |binding| {
        format!(" ({})", binding.display_label(primary_shortcut_label()))
    });
    match segment {
        PanelView::Conversation => match fallback {
            Some(ConversationFallback::AlternateScreen) => {
                format!("Conversation view{key_suffix}. Showing terminal while a full-screen program is active.")
            }
            Some(ConversationFallback::NoConversationForm) => {
                format!("Conversation view{key_suffix}. Showing terminal because no conversation was found.")
            }
            _ => format!("Conversation view{key_suffix}"),
        },
        PanelView::Terminal => format!("Terminal view{key_suffix}"),
    }
}

#[derive(Clone, Copy)]
enum SegmentKind {
    Conversation,
    Terminal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegmentVisual {
    Selected,
    SelectedFallback,
    Hovered,
    Idle,
}

fn paint_segment(painter: &Painter, rect: Rect, compact: bool, kind: SegmentKind, visual: SegmentVisual) {
    let radius = CornerRadius::same(BUTTON_RADIUS);
    let fg = match visual {
        SegmentVisual::Selected | SegmentVisual::SelectedFallback => {
            let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20);
            let border = if visual == SegmentVisual::SelectedFallback {
                theme::BORDER_SUBTLE()
            } else {
                theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.50)
            };
            painter.rect_filled(rect, radius, fill);
            painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
            theme::FG()
        }
        SegmentVisual::Hovered => {
            let fill = theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06);
            painter.rect_filled(rect, radius, fill);
            theme::FG_SOFT()
        }
        SegmentVisual::Idle => theme::FG_DIM(),
    };

    let icon_rect = if compact {
        Rect::from_center_size(rect.center(), Vec2::splat(ICON_SIZE))
    } else {
        let icon_center = pos2(rect.min.x + BUTTON_PAD_X + ICON_SIZE * 0.5, rect.center().y);
        Rect::from_center_size(icon_center, Vec2::splat(ICON_SIZE))
    };

    match kind {
        SegmentKind::Conversation => paint_chat_icon(painter, icon_rect, fg),
        SegmentKind::Terminal => paint_terminal_icon(painter, icon_rect, fg),
    }

    if !compact {
        let label = match kind {
            SegmentKind::Conversation => CONVERSATION_LABEL,
            SegmentKind::Terminal => TERMINAL_LABEL,
        };
        let galley = ViewToggleGalleyCache::galley(painter, label, fg);
        let text_x = icon_rect.max.x + ICON_LABEL_GAP;
        let text_y = rect.center().y - galley.size().y * 0.5;
        painter.galley(pos2(text_x, text_y), galley, Color32::TRANSPARENT);
    }

    if visual == SegmentVisual::SelectedFallback {
        // Quiet visual cue on the Conversation segment when showing the terminal fallback.
        painter.circle_filled(pos2(rect.max.x - 5.0, rect.min.y + 5.0), 2.2, theme::FG_DIM());
    }
}

/// Speech bubble outline matching the 16x16 design icon (`M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z`).
fn paint_chat_icon(painter: &Painter, rect: Rect, color: Color32) {
    let p = |x: f32, y: f32| -> Pos2 {
        pos2(
            rect.min.x + rect.width() * (x / 16.0),
            rect.min.y + rect.height() * (y / 16.0),
        )
    };
    let points = vec![
        p(2.5, 3.5),
        p(13.5, 3.5),
        p(13.5, 10.5),
        p(7.5, 10.5),
        p(4.5, 13.0),
        p(4.5, 10.5),
        p(2.5, 10.5),
    ];
    painter.add(egui::Shape::closed_line(points, Stroke::new(1.35, color)));
}

/// Terminal box + `>_` prompt matching the 16x16 design icon.
fn paint_terminal_icon(painter: &Painter, rect: Rect, color: Color32) {
    let p = |x: f32, y: f32| -> Pos2 {
        pos2(
            rect.min.x + rect.width() * (x / 16.0),
            rect.min.y + rect.height() * (y / 16.0),
        )
    };
    let stroke = Stroke::new(1.35, color);
    painter.rect_stroke(
        Rect::from_min_max(p(2.5, 3.5), p(13.5, 12.5)),
        CornerRadius::same(2),
        stroke,
        StrokeKind::Middle,
    );
    painter.add(egui::Shape::line(vec![p(5.0, 6.5), p(7.0, 8.0), p(5.0, 9.5)], stroke));
    painter.line_segment([p(8.5, 10.0), p(11.0, 10.0)], stroke);
}
