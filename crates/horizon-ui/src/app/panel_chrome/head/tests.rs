use egui::{Pos2, Rect, Vec2};
use horizon_core::{Attention, PanelKind};

use super::super::mirror::MirrorHeadInput;
use super::super::tool::TOOL_HEIGHT;
#[cfg(target_os = "linux")]
use super::cast_slot_to_screen;
use super::{
    CAST_COMPACT_THRESHOLD, CAST_HEIGHT, CLOSE_HIT_SIZE, DETAILS_COMPACT_THRESHOLD, HEAD_PAD_NARROW, HEAD_PAD_WIDE,
    HeadLayout, HeadLayoutInput, NARROW_PAD_THRESHOLD, PanelHead, ROW1_HEIGHT, ROW2_HEIGHT, StaticLabelWidths,
    panel_shows_view_tabs,
};

#[test]
fn head_height_matches_panel_kind_and_setting() {
    assert!((PanelHead::height_for_panel(PanelKind::Claude, true) - 76.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Codex, true) - 76.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Claude, false) - 40.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Shell, true) - 40.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Ssh, true) - 40.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Browser, true) - 40.0).abs() <= f32::EPSILON);
    assert!((PanelHead::height_for_panel(PanelKind::Device, true) - 40.0).abs() <= f32::EPSILON);
    assert!(panel_shows_view_tabs(PanelKind::Claude, true));
    assert!(!panel_shows_view_tabs(PanelKind::Shell, true));
}

#[test]
fn padding_switches_at_360() {
    let narrow = PanelHead::for_rect(Rect::from_min_size(Pos2::ZERO, Vec2::new(359.0, 300.0)), true);
    let wide = PanelHead::for_rect(
        Rect::from_min_size(Pos2::ZERO, Vec2::new(NARROW_PAD_THRESHOLD, 300.0)),
        true,
    );
    assert!((narrow.pad_x - HEAD_PAD_NARROW).abs() <= f32::EPSILON);
    assert!((wide.pad_x - HEAD_PAD_WIDE).abs() <= f32::EPSILON);
}

struct OverlapCase {
    head: PanelHead,
    width: f32,
    attention: Attention,
    session_id_width: Option<f32>,
    ssh_label_width: Option<f32>,
    show_cast: bool,
    mirror: Option<MirrorHeadInput>,
    static_widths: StaticLabelWidths,
}

fn assert_row1_no_overlap(case: &OverlapCase, layout: &HeadLayout) {
    let head = case.head;
    let w = case.width;
    let title_rect = Rect::from_min_max(
        Pos2::new(layout.title_start_x, head.row1.min.y + 8.0),
        Pos2::new(layout.title_max_right.max(layout.title_start_x), head.row1.max.y - 8.0),
    );
    let mut row1_rects: Vec<(&str, Rect)> = vec![("close", head.close_rect)];
    if title_rect.width() > 0.0 {
        row1_rects.push(("title", title_rect));
    }
    if let Some(sid_w) = case.session_id_width
        && layout.session_id_fits
    {
        row1_rects.push((
            "session_id",
            Rect::from_min_max(
                Pos2::new(layout.session_id_max_right - sid_w, head.row1.min.y + 10.0),
                Pos2::new(layout.session_id_max_right, head.row1.max.y - 10.0),
            ),
        ));
    }
    if let Some(r) = layout.attention_rect {
        row1_rects.push(("attention", r));
    }
    if let Some(r) = layout.ssh_rect {
        row1_rects.push(("ssh", r));
    }
    for (name, slot) in [
        ("mirror_origin", layout.mirror.origin),
        ("mirror_fit", layout.mirror.fit),
        ("mirror_upload", layout.mirror.upload),
        ("mirror_linked", layout.mirror.linked),
    ] {
        if let Some(s) = slot {
            row1_rects.push((name, s.rect));
        }
    }
    if !head.has_row2 {
        if let Some(r) = layout.details_rect {
            row1_rects.push(("details", r));
        }
        if let Some(r) = layout.cast_rect {
            row1_rects.push(("cast", r));
        }
        if let Some(r) = layout.history_rect {
            row1_rects.push(("history", r));
        }
    }
    for i in 0..row1_rects.len() {
        for j in (i + 1)..row1_rects.len() {
            let (na, a) = row1_rects[i];
            let (nb, b) = row1_rects[j];
            assert!(
                !a.intersect(b).is_positive(),
                "row1 overlap between {na} ({a:?}) and {nb} ({b:?}) at w={w}, has_row2={}, attention={:?}, mirror={}",
                head.has_row2,
                case.attention,
                case.mirror.is_some()
            );
        }
    }
}

fn assert_no_overlap_for_case(case: &OverlapCase) {
    let head = case.head;
    let w = case.width;
    let row2_tabs_right = head.head_rect.min.x + head.pad_x + 150.0;
    let layout = HeadLayout::compute(
        head,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention: case.attention,
            ssh_label_width: case.ssh_label_width,
            session_id_width: case.session_id_width,
            history_width: Some(54.0),
            text_size_full_width: None,
            show_find: false,
            show_cast: case.show_cast,
            row2_tabs_right,
            mirror: case.mirror,
            static_widths: case.static_widths,
        },
    );
    assert_row1_no_overlap(case, &layout);
    if case.attention == Attention::NeedsYou {
        assert!(layout.attention_show_word, "NeedsYou must keep its word at w={w}");
    }
    let details = layout
        .details_rect
        .expect("Details tool fits at widths >= 320 for every panel configuration");
    if let Some(cast) = layout.cast_rect {
        assert!(
            cast.max.x < details.min.x,
            "Details ({details:?}) must sit to the right of Cast ({cast:?}) at w={w}"
        );
    }
    if let Some(history) = layout.history_rect {
        assert!(
            history.max.x < details.min.x,
            "Details ({details:?}) must sit to the right of History ({history:?}) at w={w}"
        );
    }
    if w < DETAILS_COMPACT_THRESHOLD {
        assert!(!layout.details_show_word, "Details drops word below 420 at w={w}");
        assert!((details.width() - TOOL_HEIGHT).abs() <= f32::EPSILON);
    }
    if let Some(row2) = head.row2 {
        let tabs_rect = Rect::from_min_max(
            Pos2::new(row2.min.x + head.pad_x, row2.min.y),
            Pos2::new(row2_tabs_right, row2.max.y),
        );
        assert!(
            !details.intersect(tabs_rect).is_positive(),
            "details overlaps tabs at w={w}"
        );
        if let Some(h) = layout.history_rect {
            assert!(!h.intersect(tabs_rect).is_positive(), "history overlaps tabs at w={w}");
            if let Some(c) = layout.cast_rect {
                assert!(!h.intersect(c).is_positive(), "history overlaps cast at w={w}");
            }
        }
        if let Some(c) = layout.cast_rect {
            assert!(!c.intersect(tabs_rect).is_positive(), "cast overlaps tabs at w={w}");
            assert!(!c.intersect(details).is_positive(), "cast overlaps details at w={w}");
            assert_eq!(layout.cast_show_word, w >= CAST_COMPACT_THRESHOLD);
            if w < CAST_COMPACT_THRESHOLD {
                assert!((c.width() - CAST_HEIGHT).abs() <= f32::EPSILON);
            }
        }
        assert_eq!(layout.details_show_word, w >= DETAILS_COMPACT_THRESHOLD);
    }
}

#[test]
fn row1_and_row2_never_overlap_across_widths_and_states() {
    let widths = [
        320.0_f32, 340.0, 359.0, 360.0, 419.0, 420.0, 520.0, 600.0, 760.0, 1200.0, 2000.0,
    ];
    let states = [
        Attention::Idle,
        Attention::Working,
        Attention::Background,
        Attention::Done,
        Attention::NeedsYou,
    ];
    let mirror_variants = [
        None,
        Some(MirrorHeadInput {
            origin_text_width: Some(80.0),
            fit_fitted: Some(false),
            upload_text_width: Some(90.0),
            linked_text_width: Some(88.0),
        }),
    ];
    let static_widths = StaticLabelWidths::approx_default();

    for &w in &widths {
        for has_row2 in [false, true] {
            let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(w, 400.0));
            let head = PanelHead::for_rect(panel, has_row2);
            assert!((head.row1.height() - ROW1_HEIGHT).abs() <= f32::EPSILON);
            assert!((head.close_rect.width() - CLOSE_HIT_SIZE).abs() <= f32::EPSILON);
            assert!((head.close_rect.height() - CLOSE_HIT_SIZE).abs() <= f32::EPSILON);
            if let Some(row2) = head.row2 {
                assert!((row2.height() - ROW2_HEIGHT).abs() <= f32::EPSILON);
                assert!((head.height - 76.0).abs() <= f32::EPSILON);
            } else {
                assert!((head.height - 40.0).abs() <= f32::EPSILON);
            }
            for &attention in &states {
                for session_id_width in [None, Some(52.0)] {
                    for ssh_label_width in [None, Some(64.0)] {
                        for show_cast in [false, true] {
                            for mirror in mirror_variants {
                                assert_no_overlap_for_case(&OverlapCase {
                                    head,
                                    width: w,
                                    attention,
                                    session_id_width,
                                    ssh_label_width,
                                    show_cast,
                                    mirror,
                                    static_widths,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn tools_drop_in_order_history_then_cast_then_details_last() {
    let static_widths = StaticLabelWidths::approx_default();
    let panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 400.0));
    let head = PanelHead::for_rect(panel, true);

    // Room for History + Cast glyph + Details glyph.
    let roomy = HeadLayout::compute(
        head,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention: Attention::NeedsYou,
            ssh_label_width: None,
            session_id_width: None,
            history_width: Some(40.0),
            text_size_full_width: None,
            show_find: false,
            show_cast: true,
            row2_tabs_right: 160.0,
            mirror: None,
            static_widths,
        },
    );
    assert!(roomy.history_rect.is_some());
    assert!(roomy.cast_rect.is_some());
    assert!(roomy.details_rect.is_some());

    // Too tight for History, still fits Cast glyph + Details glyph.
    let no_history = HeadLayout::compute(
        head,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention: Attention::NeedsYou,
            ssh_label_width: None,
            session_id_width: None,
            history_width: Some(40.0),
            text_size_full_width: None,
            show_find: false,
            show_cast: true,
            row2_tabs_right: 225.0,
            mirror: None,
            static_widths,
        },
    );
    assert!(no_history.history_rect.is_none());
    assert!(no_history.cast_rect.is_some());
    assert!(no_history.details_rect.is_some());

    // Too tight for Cast glyph, Details glyph still fits.
    let only_details = HeadLayout::compute(
        head,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention: Attention::NeedsYou,
            ssh_label_width: None,
            session_id_width: None,
            history_width: Some(40.0),
            text_size_full_width: None,
            show_find: false,
            show_cast: true,
            row2_tabs_right: 260.0,
            mirror: None,
            static_widths,
        },
    );
    assert!(only_details.history_rect.is_none());
    assert!(only_details.cast_rect.is_none());
    assert!(only_details.details_rect.is_some());

    // Status and Close never give way even on a 320 px mirrored one-row panel.
    let one_row = PanelHead::for_rect(panel, false);
    let tight_mirrored = HeadLayout::compute(
        one_row,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention: Attention::NeedsYou,
            ssh_label_width: None,
            session_id_width: None,
            history_width: Some(54.0),
            text_size_full_width: None,
            show_find: false,
            show_cast: true,
            row2_tabs_right: 0.0,
            mirror: Some(MirrorHeadInput {
                origin_text_width: Some(80.0),
                fit_fitted: Some(false),
                upload_text_width: Some(90.0),
                linked_text_width: Some(88.0),
            }),
            static_widths,
        },
    );
    assert!(tight_mirrored.attention_rect.is_some());
    assert!(tight_mirrored.attention_show_word);
    assert!(tight_mirrored.details_rect.is_some());
}

#[test]
fn tools_drop_in_order_history_then_text_size_then_cast_then_details_last() {
    let static_widths = StaticLabelWidths::approx_default();
    let panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 400.0));
    let head = PanelHead::for_rect(panel, true);
    let make = |row2_tabs_right: f32| {
        HeadLayout::compute(
            head,
            HeadLayoutInput {
                has_workspace_accent: true,
                attention: Attention::Idle,
                ssh_label_width: None,
                session_id_width: None,
                history_width: Some(40.0),
                text_size_full_width: Some(56.0),
                show_find: true,
                show_cast: true,
                row2_tabs_right,
                mirror: None,
                static_widths,
            },
        )
    };

    let all_fit = make(108.0);
    assert!(all_fit.history_rect.is_some());
    assert!(all_fit.find_rect.is_some());
    assert!(all_fit.text_size_rect.is_some());
    assert!(!all_fit.text_size_show_word, "below 420 pt uses compact Aa");
    assert!(all_fit.cast_rect.is_some());
    assert!(all_fit.details_rect.is_some());
    let find = all_fit.find_rect.expect("find rect");
    let ts = all_fit.text_size_rect.expect("text size rect");
    let cast = all_fit.cast_rect.expect("cast rect");
    let hist = all_fit.history_rect.expect("history rect");
    assert!(hist.max.x < find.min.x && find.max.x < ts.min.x && ts.max.x < cast.min.x);

    let no_history = make(158.0);
    assert!(no_history.history_rect.is_none());
    assert!(no_history.find_rect.is_some());
    assert!(no_history.text_size_rect.is_some());
    assert!(no_history.cast_rect.is_some());
    assert!(no_history.details_rect.is_some());

    let no_find = make(190.0);
    assert!(no_find.history_rect.is_none());
    assert!(no_find.find_rect.is_none());
    assert!(no_find.text_size_rect.is_some());
    assert!(no_find.cast_rect.is_some());
    assert!(no_find.details_rect.is_some());

    let no_text_size = make(225.0);
    assert!(no_text_size.history_rect.is_none());
    assert!(no_text_size.find_rect.is_none());
    assert!(no_text_size.text_size_rect.is_none());
    assert!(no_text_size.cast_rect.is_some());
    assert!(no_text_size.details_rect.is_some());

    let only_details = make(260.0);
    assert!(only_details.history_rect.is_none());
    assert!(only_details.find_rect.is_none());
    assert!(only_details.text_size_rect.is_none());
    assert!(only_details.cast_rect.is_none());
    assert!(only_details.details_rect.is_some());
}

// Cast controls only exist on Linux.
#[cfg(target_os = "linux")]
#[test]
fn cast_screen_rect_stays_inside_head_at_multiple_zooms() {
    let static_widths = StaticLabelWidths::approx_default();
    for zoom in [0.75_f32, 1.0, 1.5] {
        for has_row2 in [false, true] {
            let panel_canvas = Rect::from_min_size(Pos2::new(12.0, 24.0), Vec2::new(600.0, 400.0));
            let panel_screen = Rect::from_min_size(Pos2::new(40.0, 50.0), panel_canvas.size() * zoom);
            let head = PanelHead::for_rect(panel_canvas, has_row2);
            let layout = HeadLayout::compute(
                head,
                HeadLayoutInput {
                    has_workspace_accent: false,
                    attention: Attention::Idle,
                    ssh_label_width: None,
                    session_id_width: None,
                    history_width: None,
                    text_size_full_width: None,
                    show_find: false,
                    show_cast: true,
                    row2_tabs_right: 0.0,
                    mirror: None,
                    static_widths,
                },
            );
            let head_h = PanelHead::height_for(has_row2) * zoom;
            let head_screen = Rect::from_min_size(panel_screen.min, Vec2::new(panel_screen.width(), head_h));
            let slot = cast_slot_to_screen(&layout, panel_canvas, panel_screen, zoom).expect("cast slot");
            assert!(slot.show_word);
            assert!(
                head_screen.contains_rect(slot.rect),
                "cast rect {:?} must stay inside head {head_screen:?} (zoom={zoom}, has_row2={has_row2})",
                slot.rect
            );
        }
    }
}
