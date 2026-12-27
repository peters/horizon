//! What stands after the title in row 1 of a panel head: the session id, the context readout and the warning.

use super::head::{HeadLayout, HeadLayoutInput, PanelHead, SESSION_ID_GAP};

/// The title room that the context readout and the session id leave to the title when a warning also needs a place.
/// Without this room, the warning would shorten the title to a few letters while those two items stay.
const TITLE_ROOM_WITH_WARNING: f32 = 140.0;

/// The items that fit after the title. An offset counts from the start of the first item.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct TitleSlots {
    pub session_id: bool,
    pub context: Option<f32>,
    pub warning: Option<f32>,
}

/// Lays out the head with the items that fit after the title. The context readout leaves first and the session id
/// next. The warning stays longest, because it tells the person that something is wrong. The two other items also
/// leave when a warning would cost the title its [`TITLE_ROOM_WITH_WARNING`]. When an item leaves, the head is the
/// same as in a panel without that item.
pub(super) fn layout_title_slots(
    head: PanelHead,
    input: HeadLayoutInput,
    context_width: Option<f32>,
    warning_width: Option<f32>,
) -> (HeadLayout, TitleSlots) {
    let gap = SESSION_ID_GAP * head.boost;
    let id_width = input.session_id_width;
    let choices = [
        (id_width, context_width, warning_width),
        (id_width, None, warning_width),
        (None, None, warning_width),
    ];
    for (id, context, warning) in choices {
        let mut end = None;
        let mut place = |width: Option<f32>| {
            width.map(|width| {
                let start = end.map_or(0.0, |end: f32| end + gap);
                end = Some(start + width);
                start
            })
        };
        let slots = TitleSlots {
            session_id: place(id).is_some(),
            context: place(context),
            warning: place(warning),
        };
        if end.is_none() {
            continue;
        }
        let layout = HeadLayout::compute(
            head,
            HeadLayoutInput {
                session_id_width: end,
                ..input
            },
        );
        let warning_is_alone = !slots.session_id && slots.context.is_none();
        let title_has_room = slots.warning.is_none()
            || warning_is_alone
            || layout.title_max_right - layout.title_start_x >= TITLE_ROOM_WITH_WARNING * head.boost;
        if layout.session_id_fits && title_has_room {
            return (layout, slots);
        }
    }
    let bare = HeadLayoutInput {
        session_id_width: None,
        ..input
    };
    (HeadLayout::compute(head, bare), TitleSlots::default())
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};

    use super::super::StaticLabelWidths;
    use super::*;

    const ID: Option<f32> = Some(54.0);
    const CONTEXT: Option<f32> = Some(60.0);
    const WARNING: Option<f32> = Some(90.0);

    fn layout_for(
        width: f32,
        session_id_width: Option<f32>,
        context_width: Option<f32>,
        warning_width: Option<f32>,
    ) -> (HeadLayout, TitleSlots) {
        let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(width, 400.0));
        layout_title_slots(
            PanelHead::for_rect(panel, true),
            HeadLayoutInput {
                has_workspace_accent: true,
                attention: horizon_core::Attention::Done,
                ssh_label_width: None,
                session_id_width,
                history_width: Some(50.0),
                text_size_full_width: None,
                show_find: false,
                show_cast: cfg!(target_os = "linux"),
                row2_tabs_right: 0.0,
                mirror: None,
                static_widths: StaticLabelWidths::approx_default(),
            },
            context_width,
            warning_width,
        )
    }

    fn same(a: f32, b: f32) -> bool {
        (a - b).abs() <= f32::EPSILON
    }

    #[test]
    fn the_items_stand_in_order_after_the_title_of_a_wide_head() {
        let (plain, bare) = layout_for(700.0, None, None, None);
        assert_eq!(bare, TitleSlots::default());
        let (wide, slots) = layout_for(700.0, ID, CONTEXT, WARNING);
        assert_eq!(
            slots,
            TitleSlots {
                session_id: true,
                context: Some(54.0 + SESSION_ID_GAP),
                warning: Some(54.0 + 60.0 + 2.0 * SESSION_ID_GAP),
            }
        );
        let used = 54.0 + 60.0 + 90.0 + 3.0 * SESSION_ID_GAP;
        assert!(same(plain.title_max_right - wide.title_max_right, used));
    }

    #[test]
    fn the_context_leaves_first_then_the_session_id_and_the_warning_stays_longest() {
        let mut seen = Vec::new();
        for width in (100_u16..700).rev().map(f32::from) {
            let (layout, slots) = layout_for(width, ID, CONTEXT, WARNING);
            if slots.session_id {
                assert!(layout.title_max_right - layout.title_start_x >= TITLE_ROOM_WITH_WARNING);
            }
            let shown = (slots.session_id, slots.context.is_some(), slots.warning.is_some());
            if seen.last() != Some(&shown) {
                seen.push(shown);
            }
        }
        assert_eq!(
            seen,
            [
                (true, true, true),
                (true, false, true),
                (false, false, true),
                (false, false, false)
            ]
        );
    }

    #[test]
    fn a_head_without_a_warning_keeps_the_session_id_longer_than_the_context() {
        let narrow = (150_u16..600)
            .map(f32::from)
            .find(|width| layout_for(*width, ID, None, None).1.session_id)
            .expect("a width where the session id fits");
        let (with_context, slots) = layout_for(narrow, ID, CONTEXT, None);
        assert!(slots.session_id && slots.context.is_none());
        let alone = layout_for(narrow, ID, None, None).0;
        assert!(same(with_context.title_max_right, alone.title_max_right));
    }

    #[test]
    fn context_readout_stands_after_the_title_in_a_head_with_no_session_id() {
        let (bare, _) = layout_for(600.0, None, None, None);
        let (with_context, slots) = layout_for(600.0, None, CONTEXT, None);
        assert_eq!(slots.context, Some(0.0));
        assert!(same(
            bare.title_max_right - with_context.title_max_right,
            SESSION_ID_GAP + 60.0
        ));
        assert_eq!(layout_for(150.0, None, CONTEXT, None).1, TitleSlots::default());
    }
}
