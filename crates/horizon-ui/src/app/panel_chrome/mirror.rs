//! Layout of mirrored panel head items (origin, Fit, upload, linked) inside row 1.
//!
//! All four items use the shared head tool metrics and `TOOLS_GAP`, and drop
//! words before glyphs in the exact order: upload word, Fit word, origin name,
//! then linked word.

use egui::{Rect, pos2};

use super::head::{StaticLabelWidths, TITLE_RIGHT_GAP, TOOLS_GAP};
use super::tool::{TOOL_HEIGHT, TOOL_PAD_X, TOOL_PASSIVE_COMPACT_WIDTH, TOOL_PASSIVE_PAD_X, head_tool_width};

/// Maximum displayed width for the origin device name before ellipsis truncation.
pub(in crate::app) const ORIGIN_MAX_TEXT_WIDTH: f32 = 112.0;
/// Maximum displayed width for the linked panel label.
pub(in crate::app) const LINKED_MAX_TEXT_WIDTH: f32 = 128.0;
/// Maximum displayed width for the upload progress text.
pub(in crate::app) const UPLOAD_MAX_TEXT_WIDTH: f32 = 160.0;
/// Minimum title width before mirror tools start dropping their words.
const MIN_TITLE_FOR_MIRROR_WORDS: f32 = 48.0;

/// Inputs describing which mirrored head items are present on a panel.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct MirrorHeadInput {
    /// Measured width of the origin display text (capped at `ORIGIN_MAX_TEXT_WIDTH`).
    pub origin_text_width: Option<f32>,
    /// Fit button state when eligible: `Some(true)` = `"Fitted"`, `Some(false)` = `"Fit"`.
    pub fit_fitted: Option<bool>,
    /// Measured width of the upload progress text (capped at `UPLOAD_MAX_TEXT_WIDTH`).
    pub upload_text_width: Option<f32>,
    /// Measured width of the linked label text (capped at `LINKED_MAX_TEXT_WIDTH`).
    pub linked_text_width: Option<f32>,
}

/// Computed slot for a single mirrored head item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct MirrorItemSlot {
    pub rect: Rect,
    pub show_word: bool,
}

/// Computed row-1 slots for all mirrored head items.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::app) struct MirrorHeadLayout {
    pub origin: Option<MirrorItemSlot>,
    pub fit: Option<MirrorItemSlot>,
    pub upload: Option<MirrorItemSlot>,
    pub linked: Option<MirrorItemSlot>,
}

impl MirrorHeadLayout {
    /// Leftmost x-coordinate occupied by any placed mirror item, if any.
    #[must_use]
    pub(in crate::app) fn leftmost_x(self) -> Option<f32> {
        [self.origin, self.fit, self.upload, self.linked]
            .into_iter()
            .flatten()
            .map(|slot| slot.rect.min.x)
            .reduce(f32::min)
    }
}

#[derive(Clone, Copy)]
struct WordVisibility {
    upload: bool,
    fit: bool,
    origin: bool,
    linked: bool,
}

/// Drop order when space runs out:
/// 1. all words
/// 2. drop upload word
/// 3. drop Fit word
/// 4. drop origin name (to glyph only)
/// 5. hide linked word
const DROP_STAGES: [WordVisibility; 5] = [
    WordVisibility {
        upload: true,
        fit: true,
        origin: true,
        linked: true,
    },
    WordVisibility {
        upload: false,
        fit: true,
        origin: true,
        linked: true,
    },
    WordVisibility {
        upload: false,
        fit: false,
        origin: true,
        linked: true,
    },
    WordVisibility {
        upload: false,
        fit: false,
        origin: false,
        linked: true,
    },
    WordVisibility {
        upload: false,
        fit: false,
        origin: false,
        linked: false,
    },
];

#[derive(Clone, Copy)]
struct MirrorWidths {
    origin: Option<f32>,
    fit: Option<f32>,
    upload: Option<f32>,
    linked: Option<f32>,
}

impl MirrorWidths {
    fn for_visibility(
        input: MirrorHeadInput,
        vis: WordVisibility,
        static_widths: StaticLabelWidths,
        boost: f32,
    ) -> Self {
        let passive_compact = TOOL_PASSIVE_COMPACT_WIDTH * boost;
        let tool_height = TOOL_HEIGHT * boost;
        let origin = input.origin_text_width.map(|w| {
            head_tool_width(
                w.clamp(0.0, ORIGIN_MAX_TEXT_WIDTH * boost),
                TOOL_PASSIVE_PAD_X,
                vis.origin,
                passive_compact,
                boost,
            )
        });
        let fit = input.fit_fitted.map(|fitted| {
            let word_w = if fitted {
                static_widths.fitted
            } else {
                static_widths.fit
            };
            head_tool_width(word_w, TOOL_PAD_X, vis.fit, tool_height, boost)
        });
        let upload = input.upload_text_width.map(|w| {
            head_tool_width(
                w.clamp(0.0, UPLOAD_MAX_TEXT_WIDTH * boost),
                TOOL_PASSIVE_PAD_X,
                vis.upload,
                passive_compact,
                boost,
            )
        });
        let linked = input.linked_text_width.map(|w| {
            head_tool_width(
                w.clamp(0.0, LINKED_MAX_TEXT_WIDTH * boost),
                TOOL_PAD_X,
                vis.linked,
                tool_height,
                boost,
            )
        });
        Self {
            origin,
            fit,
            upload,
            linked,
        }
    }

    fn total_width(self, boost: f32) -> f32 {
        let gap = TOOLS_GAP * boost;
        let mut total = 0.0;
        for (count, w) in [self.origin, self.fit, self.upload, self.linked]
            .into_iter()
            .flatten()
            .enumerate()
        {
            if count > 0 {
                total += gap;
            }
            total += w;
        }
        total
    }
}

/// Places mirrored head items right-to-left in `row1` starting at `right_edge`.
/// Returns the computed slots and the new row-1 right cursor for the title.
#[must_use]
pub(in crate::app) fn place_mirror_items(
    row1: Rect,
    right_edge: f32,
    title_start_x: f32,
    input: MirrorHeadInput,
    static_widths: StaticLabelWidths,
    boost: f32,
) -> (MirrorHeadLayout, f32) {
    let min_left_for_words = title_start_x + (MIN_TITLE_FOR_MIRROR_WORDS + TITLE_RIGHT_GAP) * boost;
    let avail_for_words = (right_edge - min_left_for_words).max(0.0);

    let mut chosen_vis = DROP_STAGES[DROP_STAGES.len() - 1];
    let mut chosen_widths = MirrorWidths::for_visibility(input, chosen_vis, static_widths, boost);
    for vis in DROP_STAGES {
        let widths = MirrorWidths::for_visibility(input, vis, static_widths, boost);
        if widths.total_width(boost) <= avail_for_words {
            chosen_vis = vis;
            chosen_widths = widths;
            break;
        }
    }

    let gap = TOOLS_GAP * boost;
    let half_h = TOOL_HEIGHT * boost * 0.5;
    let mut cursor = right_edge;
    let mut placed_any = false;
    let mut place_one = |width: Option<f32>, show_word: bool| -> Option<MirrorItemSlot> {
        let w = width?;
        let item_right = if placed_any { cursor - gap } else { cursor };
        let item_left = item_right - w;
        if item_left < title_start_x || item_right <= item_left {
            return None;
        }
        let rect = Rect::from_min_max(
            pos2(item_left, row1.center().y - half_h),
            pos2(item_right, row1.center().y + half_h),
        );
        cursor = item_left;
        placed_any = true;
        Some(MirrorItemSlot { rect, show_word })
    };

    let origin = place_one(chosen_widths.origin, chosen_vis.origin);
    let fit = place_one(chosen_widths.fit, chosen_vis.fit);
    let upload = place_one(chosen_widths.upload, chosen_vis.upload);
    let linked = place_one(chosen_widths.linked, chosen_vis.linked);

    let layout = MirrorHeadLayout {
        origin,
        fit,
        upload,
        linked,
    };
    let next_cursor = layout.leftmost_x().unwrap_or(right_edge);
    (layout, next_cursor)
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};
    use horizon_core::Attention;

    use super::{MirrorHeadInput, place_mirror_items};
    use crate::app::panel_chrome::head::{HeadLayout, HeadLayoutInput, PanelHead, StaticLabelWidths, TOOLS_GAP};
    use crate::app::panel_chrome::tool::{
        HeadToolStyle, TOOL_ICON_LABEL_GAP, TOOL_PAD_X, TOOL_PASSIVE_PAD_X, head_tool_glyph_rect,
    };

    fn assert_mirror_case_no_overlap(
        head: PanelHead,
        w: f32,
        attention: Attention,
        show_cast: bool,
        mirror: MirrorHeadInput,
        static_widths: StaticLabelWidths,
    ) {
        let layout = HeadLayout::compute(
            head,
            HeadLayoutInput {
                has_workspace_accent: true,
                attention,
                ssh_label_width: None,
                session_id_width: None,
                history_width: Some(54.0),
                text_size_full_width: None,
                show_find: false,
                show_cast,
                row2_tabs_right: head.head_rect.min.x + head.pad_x + 150.0,
                mirror: Some(mirror),
                static_widths,
            },
        );
        if attention != Attention::Idle {
            assert!(
                layout.attention_rect.is_some(),
                "status must never be hidden at w={w}, has_row2={}",
                head.has_row2
            );
        }
        let mut rects: Vec<(&str, Rect)> = vec![("close", head.close_rect)];
        let title_rect = Rect::from_min_max(
            Pos2::new(layout.title_start_x, head.row1.min.y + 8.0),
            Pos2::new(layout.title_max_right.max(layout.title_start_x), head.row1.max.y - 8.0),
        );
        if title_rect.width() > 0.0 {
            rects.push(("title", title_rect));
        }
        if let Some(r) = layout.attention_rect {
            rects.push(("attention", r));
        }
        if !head.has_row2 {
            if let Some(r) = layout.cast_rect {
                rects.push(("cast", r));
            }
            if let Some(r) = layout.history_rect {
                rects.push(("history", r));
            }
        }
        for (name, slot) in [
            ("origin", layout.mirror.origin),
            ("fit", layout.mirror.fit),
            ("upload", layout.mirror.upload),
            ("linked", layout.mirror.linked),
        ] {
            if let Some(s) = slot {
                rects.push((name, s.rect));
            }
        }
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let (na, a) = rects[i];
                let (nb, b) = rects[j];
                assert!(
                    !a.intersect(b).is_positive(),
                    "overlap between {na} ({a:?}) and {nb} ({b:?}) at w={w}, has_row2={}, attention={attention:?}, show_cast={show_cast}",
                    head.has_row2
                );
            }
        }
        let ordered: Vec<Rect> = [
            layout.mirror.linked,
            layout.mirror.upload,
            layout.mirror.fit,
            layout.mirror.origin,
        ]
        .into_iter()
        .flatten()
        .map(|s| s.rect)
        .collect();
        for pair in ordered.windows(2) {
            let gap = pair[1].min.x - pair[0].max.x;
            assert!(
                (gap - TOOLS_GAP).abs() <= 1e-3,
                "expected TOOLS_GAP ({TOOLS_GAP}), got {gap} at w={w}"
            );
        }
    }

    #[test]
    fn mirror_items_never_overlap_status_tools_title_or_close() {
        let widths = [320.0_f32, 360.0, 420.0, 600.0, 2000.0];
        let attentions = [
            Attention::Idle,
            Attention::Working,
            Attention::Done,
            Attention::NeedsYou,
        ];
        let static_widths = StaticLabelWidths::approx_default();

        for &w in &widths {
            for has_row2 in [false, true] {
                let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(w, 400.0));
                let head = PanelHead::for_rect(panel, has_row2);
                for &attention in &attentions {
                    for show_cast in [false, true] {
                        for origin in [None, Some(48.0)] {
                            for fit_fitted in [None, Some(false), Some(true)] {
                                for upload in [None, Some(115.0)] {
                                    for linked in [None, Some(64.0)] {
                                        assert_mirror_case_no_overlap(
                                            head,
                                            w,
                                            attention,
                                            show_cast,
                                            MirrorHeadInput {
                                                origin_text_width: origin,
                                                fit_fitted,
                                                upload_text_width: upload,
                                                linked_text_width: linked,
                                            },
                                            static_widths,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn words_drop_in_exact_order_upload_fit_origin_linked() {
        let static_widths = StaticLabelWidths::approx_default();
        let input = MirrorHeadInput {
            origin_text_width: Some(60.0),
            fit_fitted: Some(true),
            upload_text_width: Some(120.0),
            linked_text_width: Some(64.0),
        };
        let row1 = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 40.0));
        let title_start_x = 20.0;

        // Sweep right_edge downward and record distinct (upload, fit, origin, linked) word states.
        let mut observed = Vec::new();
        for width in (140_u16..=600).rev() {
            let (layout, _) = place_mirror_items(row1, f32::from(width), title_start_x, input, static_widths, 1.0);
            let (Some(u), Some(f), Some(o), Some(l)) = (layout.upload, layout.fit, layout.origin, layout.linked) else {
                continue;
            };
            let state = (u.show_word, f.show_word, o.show_word, l.show_word);
            if observed.last().copied() != Some(state) {
                observed.push(state);
            }
        }

        assert_eq!(
            observed,
            vec![
                (true, true, true, true),
                (false, true, true, true),
                (false, false, true, true),
                (false, false, false, true),
                (false, false, false, false),
            ],
            "mirror words must drop in order: upload, Fit, origin, linked"
        );
    }

    #[test]
    fn fit_and_upload_hit_rects_contain_drawn_glyph_and_word() {
        let static_widths = StaticLabelWidths::approx_default();
        let upload_word_w = 110.0;
        let input = MirrorHeadInput {
            origin_text_width: Some(48.0),
            fit_fitted: Some(true),
            upload_text_width: Some(upload_word_w),
            linked_text_width: None,
        };
        let row1 = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 40.0));
        let (wide, _) = place_mirror_items(row1, 700.0, 20.0, input, static_widths, 1.0);

        let fit = wide.fit.expect("fit slot");
        assert!(fit.show_word);
        let fit_style = HeadToolStyle {
            scale: 1.0,
            pad_x: TOOL_PAD_X,
            show_word: true,
            bg_fill: None,
            focused: false,
            glyph_color: egui::Color32::WHITE,
            word_color: egui::Color32::WHITE,
        };
        let fit_glyph = head_tool_glyph_rect(fit.rect, fit_style);
        assert!(fit.rect.contains_rect(fit_glyph));
        let fit_word_right = fit_glyph.max.x + TOOL_ICON_LABEL_GAP + static_widths.fitted;
        assert!(fit_word_right <= fit.rect.max.x + 1e-3);

        let upload = wide.upload.expect("upload slot");
        assert!(upload.show_word);
        let upload_style = HeadToolStyle {
            scale: 1.0,
            pad_x: TOOL_PASSIVE_PAD_X,
            show_word: true,
            bg_fill: None,
            focused: false,
            glyph_color: egui::Color32::WHITE,
            word_color: egui::Color32::WHITE,
        };
        let upload_glyph = head_tool_glyph_rect(upload.rect, upload_style);
        assert!(upload.rect.contains_rect(upload_glyph));
        let upload_word_right = upload_glyph.max.x + TOOL_ICON_LABEL_GAP + upload_word_w;
        assert!(upload_word_right <= upload.rect.max.x + 1e-3);

        // Glyph-only compact mode also keeps glyphs inside hit rects.
        let (narrow, _) = place_mirror_items(row1, 160.0, 20.0, input, static_widths, 1.0);
        let fit_compact = narrow.fit.expect("compact fit slot");
        assert!(!fit_compact.show_word);
        let fit_compact_glyph = head_tool_glyph_rect(
            fit_compact.rect,
            HeadToolStyle {
                show_word: false,
                ..fit_style
            },
        );
        assert!(fit_compact.rect.contains_rect(fit_compact_glyph));

        let upload_compact = narrow.upload.expect("compact upload slot");
        assert!(!upload_compact.show_word);
        let upload_compact_glyph = head_tool_glyph_rect(
            upload_compact.rect,
            HeadToolStyle {
                show_word: false,
                ..upload_style
            },
        );
        assert!(upload_compact.rect.contains_rect(upload_compact_glyph));
    }
}
