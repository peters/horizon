use egui::{Pos2, Rect, Vec2};
use horizon_core::{Attention, PanelKind};

#[cfg(target_os = "linux")]
use super::cast_slot_to_screen;
use super::{
    CAST_COMPACT_THRESHOLD, CAST_HEIGHT, CLOSE_HIT_SIZE, HEAD_PAD_NARROW, HEAD_PAD_WIDE, HeadLayout, HeadLayoutInput,
    NARROW_PAD_THRESHOLD, PanelHead, ROW1_HEIGHT, ROW2_HEIGHT, StaticLabelWidths, panel_shows_view_tabs,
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

fn assert_no_overlap_for_case(
    head: PanelHead,
    w: f32,
    attention: Attention,
    session_id_width: Option<f32>,
    ssh_label_width: Option<f32>,
    show_cast: bool,
    static_widths: StaticLabelWidths,
) {
    let row2_tabs_right = head.head_rect.min.x + head.pad_x + 150.0;
    let layout = HeadLayout::compute(
        head,
        HeadLayoutInput {
            has_workspace_accent: true,
            attention,
            ssh_label_width,
            session_id_width,
            history_width: Some(54.0),
            show_cast,
            row2_tabs_right,
            mirror: None,
            static_widths,
        },
    );
    let title_rect = Rect::from_min_max(
        Pos2::new(layout.title_start_x, head.row1.min.y + 8.0),
        Pos2::new(layout.title_max_right.max(layout.title_start_x), head.row1.max.y - 8.0),
    );
    let mut row1_rects: Vec<(&str, Rect)> = vec![("close", head.close_rect)];
    if title_rect.width() > 0.0 {
        row1_rects.push(("title", title_rect));
    }
    if let Some(sid_w) = session_id_width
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
    if !head.has_row2 {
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
                "row1 overlap between {na} ({a:?}) and {nb} ({b:?}) at w={w}, has_row2={}, attention={attention:?}",
                head.has_row2
            );
        }
    }
    if attention == Attention::NeedsYou {
        assert!(layout.attention_show_word, "NeedsYou must keep its word at w={w}");
    }
    if let Some(row2) = head.row2 {
        let tabs_rect = Rect::from_min_max(
            Pos2::new(row2.min.x + head.pad_x, row2.min.y),
            Pos2::new(row2_tabs_right, row2.max.y),
        );
        if let Some(h) = layout.history_rect {
            assert!(!h.intersect(tabs_rect).is_positive(), "history overlaps tabs at w={w}");
            if let Some(c) = layout.cast_rect {
                assert!(!h.intersect(c).is_positive(), "history overlaps cast at w={w}");
            }
        }
        if let Some(c) = layout.cast_rect {
            assert_eq!(layout.cast_show_word, w >= CAST_COMPACT_THRESHOLD);
            if w < CAST_COMPACT_THRESHOLD {
                assert!((c.width() - CAST_HEIGHT).abs() <= f32::EPSILON);
            }
        }
    }
}

#[test]
fn row1_and_row2_never_overlap_across_widths_and_states() {
    let widths = [
        320.0_f32, 340.0, 359.0, 360.0, 419.0, 420.0, 520.0, 760.0, 1200.0, 2000.0,
    ];
    let states = [
        Attention::Idle,
        Attention::Working,
        Attention::Background,
        Attention::Done,
        Attention::NeedsYou,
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
                            assert_no_overlap_for_case(
                                head,
                                w,
                                attention,
                                session_id_width,
                                ssh_label_width,
                                show_cast,
                                static_widths,
                            );
                        }
                    }
                }
            }
        }
    }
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
