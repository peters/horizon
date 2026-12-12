//! The space order of a short panel: the planner table, and the composer in
//! a split body that is too short for the tray and a draft of four lines.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use horizon_conversation::ComposerAction;

use super::super::popup_place::{POPUP_ANCHOR_GAP, POPUP_WINDOW_MARGIN, PopupPlace, place_popup};
use super::super::space_order::{Flex, SpaceDemand, SpacePlan, TrayMode, plan_space};
use super::super::tray_line::{show_tray_count, tray_line_label};
use super::super::tray_popup::{close_tray_popup_on_escape, tray_popup_keys};
use super::super::{ComposerProps, ComposerWidgetState, FieldText};
use super::focus_height::{SplitFrameResult, input_with_size, run_split_frame_with, synthetic_doc};
use super::{key_event, sample_attachment};
use crate::conversation_view::ConversationView;
use crate::test_egui::{DiscardTextures as _, accesskit_labels, with_theme};
use crate::theme::ResolvedTheme;

const LINE: f32 = 20.0;

/// Fixed 100, tray 64 (line 26), draft 80, card body 60, choices 90 (one
/// choice 30): 394 points for the full surface.
fn demand(body_height: f32) -> SpaceDemand {
    SpaceDemand {
        body_height,
        fixed: 100.0,
        tray_open: 64.0,
        tray_line: 26.0,
        tray_row: 64.0,
        tray_pinned: false,
        draft: Flex::new(80.0, LINE),
        card_body: Flex::new(60.0, LINE),
        choices: Flex::new(90.0, 30.0),
        card_alone: None,
    }
}

fn plan(
    transcript: f32,
    tray: (TrayMode, f32),
    draft: f32,
    card_body: f32,
    choices: f32,
    choices_scroll: bool,
) -> SpacePlan {
    SpacePlan {
        transcript,
        tray_mode: tray.0,
        tray: tray.1,
        draft,
        card_body,
        choices,
        choices_scroll,
        card_owns_body: false,
    }
}

#[test]
fn parts_give_up_height_in_the_space_order() {
    let open = (TrayMode::Open, 64.0);
    let line = (TrayMode::Line, 26.0);
    let count = (TrayMode::Count, 0.0);
    let table = [
        ("all parts fit", 500.0, plan(106.0, open, 80.0, 60.0, 90.0, false)),
        ("exact fit", 394.0, plan(0.0, open, 80.0, 60.0, 90.0, false)),
        (
            "tray becomes one line",
            393.0,
            plan(37.0, line, 80.0, 60.0, 90.0, false),
        ),
        (
            "tray line is sufficient",
            356.0,
            plan(0.0, line, 80.0, 60.0, 90.0, false),
        ),
        ("draft gives up height", 330.0, plan(0.0, line, 54.0, 60.0, 90.0, false)),
        ("draft at one line", 296.0, plan(0.0, line, 20.0, 60.0, 90.0, false)),
        (
            "tray line becomes the count",
            295.0,
            plan(25.0, count, 20.0, 60.0, 90.0, false),
        ),
        ("count is sufficient", 270.0, plan(0.0, count, 20.0, 60.0, 90.0, false)),
        (
            "card body gives up height",
            254.0,
            plan(0.0, count, 20.0, 44.0, 90.0, false),
        ),
        (
            "card body at one line",
            230.0,
            plan(0.0, count, 20.0, 20.0, 90.0, false),
        ),
        ("choices scroll", 194.0, plan(0.0, count, 20.0, 20.0, 54.0, true)),
        ("choices at one choice", 170.0, plan(0.0, count, 20.0, 20.0, 30.0, true)),
        (
            "card body gives up its line",
            160.0,
            plan(0.0, count, 20.0, 10.0, 30.0, true),
        ),
        (
            "choices below one choice",
            140.0,
            plan(0.0, count, 20.0, 0.0, 20.0, true),
        ),
        ("draft keeps one line", 60.0, plan(0.0, count, 20.0, 0.0, 0.0, true)),
        ("no body", 0.0, plan(0.0, count, 20.0, 0.0, 0.0, true)),
        ("body is not a number", f32::NAN, plan(0.0, count, 20.0, 0.0, 0.0, true)),
    ];
    for (name, body_height, expected) in table {
        assert_eq!(plan_space(demand(body_height)), expected, "{name} (body {body_height})");
    }
}

#[test]
fn planned_parts_stay_inside_the_body_while_the_smallest_sizes_fit() {
    // Fixed 100 and one draft line are the parts that never give up height.
    for body in 120..=520_u16 {
        let body = f32::from(body);
        for pinned in [false, true] {
            let got = plan_space(SpaceDemand {
                tray_pinned: pinned,
                ..demand(body)
            });
            let used = 100.0 + got.transcript + got.tray + got.draft + got.card_body + got.choices;
            assert!(
                (used - body).abs() < 0.01,
                "body {body} pinned {pinned}: the parts use {used}: {got:?}"
            );
        }
    }
}

#[test]
fn tray_that_the_person_opened_stays_in_place_while_one_tile_row_fits() {
    let pinned = |body_height| {
        plan_space(SpaceDemand {
            tray_pinned: true,
            tray_open: 90.0,
            ..demand(body_height)
        })
    };
    // 100 + 90 + 80 + 60 + 90 = 420.
    assert_eq!(pinned(420.0).tray_mode, TrayMode::Open, "the full tray fits");
    let draft_first = pinned(380.0);
    assert_eq!(
        (draft_first.tray_mode, draft_first.tray, draft_first.draft),
        (TrayMode::Pinned, 90.0, 40.0),
        "the draft gives up height before an opened tray"
    );
    let scrolled = pinned(340.0);
    assert_eq!(
        (scrolled.tray_mode, scrolled.tray, scrolled.draft, scrolled.card_body),
        (TrayMode::Pinned, 70.0, 20.0, 60.0),
        "an opened tray gives up height before the card body"
    );
    let one_row = pinned(300.0);
    assert_eq!(
        (one_row.tray_mode, one_row.tray, one_row.draft, one_row.card_body),
        (TrayMode::Pinned, 64.0, 20.0, 26.0),
        "an opened tray keeps its line and one row of tiles"
    );
    // 100 + 64 + 20 + 20 + 30 = 234 is the smallest body for an opened tray.
    assert_eq!(pinned(234.0).tray_mode, TrayMode::Pinned, "smallest body in place");
    let popup = pinned(233.0);
    assert_eq!(
        (popup.tray_mode, popup.tray),
        (TrayMode::Count, 0.0),
        "a tray that does not fit in place takes no height: the tiles open as a popup"
    );
}

/// The demand of `demand` with an open card whose frame and title use 40
/// points when the card has the body alone. The smallest card and the
/// smallest composer use 100 + 20 + 20 + 30 = 170 points together.
fn card_demand(body_height: f32) -> SpaceDemand {
    SpaceDemand {
        card_alone: Some(40.0),
        ..demand(body_height)
    }
}

fn alone(transcript: f32, card_body: f32, choices: f32) -> SpacePlan {
    SpacePlan {
        card_owns_body: true,
        ..plan(
            transcript,
            (TrayMode::Empty, 0.0),
            0.0,
            card_body,
            choices,
            choices < 90.0,
        )
    }
}

#[test]
fn card_has_the_body_alone_below_the_smallest_card_and_composer() {
    let count = (TrayMode::Count, 0.0);
    let table = [
        // The smallest forms fit: the composer stays.
        (170.0, plan(0.0, count, LINE, LINE, 30.0, true)),
        // One point less: the card has the body, and its parts get the
        // height that the composer used. 40 + 60 + 90 = 190.
        (169.0, alone(0.0, 39.0, 90.0)),
        // The card body gives up height first, down to one line.
        (150.0, alone(0.0, LINE, 90.0)),
        // Then the choices, down to one choice.
        (138.0, alone(0.0, LINE, 78.0)),
        (90.0, alone(0.0, LINE, 30.0)),
        // Then the last line of the card body, before the choices.
        (80.0, alone(0.0, 10.0, 30.0)),
        (70.0, alone(0.0, 0.0, 30.0)),
        (55.0, alone(0.0, 0.0, 15.0)),
        (30.0, alone(0.0, 0.0, 0.0)),
    ];
    for (body, want) in table {
        assert_eq!(plan_space(card_demand(body)), want, "body {body}");
    }
}

#[test]
fn surface_without_a_card_never_hides_the_composer() {
    for body in 0..=200_u16 {
        let got = plan_space(demand(f32::from(body)));
        assert!(!got.card_owns_body, "body {body}: {got:?}");
    }
}

#[test]
fn parts_without_content_take_no_height() {
    let got = plan_space(SpaceDemand {
        body_height: 150.0,
        fixed: 60.0,
        tray_open: 0.0,
        tray_line: 26.0,
        tray_row: 64.0,
        tray_pinned: true,
        draft: Flex::new(80.0, LINE),
        card_body: Flex::default(),
        choices: Flex::default(),
        card_alone: None,
    });
    assert_eq!(got, plan(10.0, (TrayMode::Empty, 0.0), 80.0, 0.0, 0.0, false));
}

#[test]
fn tray_line_label_counts_the_attachments() {
    assert_eq!(tray_line_label(1, false), "1 attachment");
    assert_eq!(tray_line_label(3, false), "3 attachments");
    assert_eq!(tray_line_label(3, true), "Hide 3 attachments");
}

const WIDTH: f32 = 936.0;

struct ShortPanel {
    ctx: egui::Context,
    doc: horizon_conversation::ConversationDocument,
    view: ConversationView,
    composer: ComposerWidgetState,
    field_text: FieldText,
    active: bool,
}

impl ShortPanel {
    /// A draft of four lines and one staged picture at 200 percent text size.
    fn new() -> Self {
        let ctx = egui::Context::default();
        let mut composer = ComposerWidgetState::new();
        composer.draft.set_text("one\ntwo\nthree\nfour").expect("valid draft");
        composer.draft.attachments.push(sample_attachment("picture.png"));
        Self {
            ctx,
            doc: synthetic_doc(12),
            view: ConversationView::new(91),
            composer,
            field_text: FieldText::for_body_size(28.0, 1.0),
            active: true,
        }
    }

    fn frame(&mut self, height: f32, events: Vec<Event>) -> SplitFrameResult {
        let mut props = ComposerProps::new("space_order");
        props.active = self.active;
        props.field_text = self.field_text;
        run_split_frame_with(
            &self.ctx,
            input_with_size([WIDTH, height], events),
            &self.doc,
            &mut self.composer,
            &mut self.view,
            &mut props,
        )
    }

    fn settle(&mut self, height: f32) -> SplitFrameResult {
        let mut last = self.frame(height, Vec::new());
        for _ in 0..4 {
            last = self.frame(height, Vec::new());
        }
        last
    }

    fn assert_action_row_inside(&self, res: &SplitFrameResult, what: &str) {
        let row = self.composer.last_action_row_rect().expect("action row");
        assert!(
            row.min.y >= res.body_rect.min.y - 0.5 && row.max.y <= res.body_rect.max.y + 0.5,
            "{what}: the action row {row:?} must be inside the body {:?}",
            res.body_rect
        );
        let send = self.composer.last_send_button_rect().expect("Send button");
        assert!(
            res.body_rect.expand(0.5).contains_rect(send),
            "{what}: Send {send:?} must be inside the body {:?}",
            res.body_rect
        );
        assert!(
            res.comp_rect.max.y <= res.body_rect.max.y + 0.5,
            "{what}: the composer {:?} must end inside the body {:?}",
            res.comp_rect,
            res.body_rect
        );
    }
}

fn click_events(pos: Pos2) -> [Vec<Event>; 2] {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    [
        vec![Event::PointerMoved(pos), button(true)],
        vec![Event::PointerMoved(pos), button(false)],
    ]
}

impl ShortPanel {
    fn click(&mut self, height: f32, pos: Pos2) -> SplitFrameResult {
        let [press, release] = click_events(pos);
        self.frame(height, press);
        self.frame(height, release)
    }

    /// A point on the tray line of the last frame.
    fn tray_line_pos(&self) -> Pos2 {
        let line = self.composer.tray_anchor_rect.expect("tray line");
        line.left_center() + vec2(20.0, 0.0)
    }

    /// A body height that shows the line and has the height for the line,
    /// one row of tiles and one draft line.
    fn height_that_opens_in_place(&mut self) -> f32 {
        for step in (40..=200_u8).rev() {
            let height = f32::from(step) * 2.0;
            if self.settle(height).planned.attachment_tray.mode != TrayMode::Line {
                continue;
            }
            self.composer.tray_open_request = true;
            let opened = self.settle(height).planned.attachment_tray.mode;
            self.composer.tray_open_request = false;
            if opened == TrayMode::Pinned {
                return height;
            }
        }
        panic!("no body height opens the tray in place");
    }

    /// The largest body height, in steps of 10 points, that gives `mode`.
    fn height_with_mode(&mut self, mode: TrayMode) -> f32 {
        for step in (8..=40_u8).rev() {
            let height = f32::from(step) * 10.0;
            if self.settle(height).planned.attachment_tray.mode == mode {
                return height;
            }
        }
        panic!("no body height gives {mode:?}");
    }

    fn assert_popup_inside_window(&self, height: f32, what: &str) -> Rect {
        let popup = self.composer.last_tray_popup_screen_rect().expect("tile popup");
        let window = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH, height)).shrink(POPUP_WINDOW_MARGIN - 0.5);
        assert!(
            window.contains_rect(popup),
            "{what}: the popup {popup:?} must be inside the window with its margin {window:?}"
        );
        popup
    }
}

#[test]
fn short_panel_keeps_the_action_row_inside_and_always_shows_the_attachments() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let mut panel = ShortPanel::new();

        let tall = panel.settle(700.0);
        assert_eq!(
            tall.planned.attachment_tray.mode,
            TrayMode::Open,
            "{theme:?}: tall panel"
        );
        assert_eq!(tall.output.attachment_tile_rects.len(), 1);
        assert!(
            tall.conv_rect.height() > 100.0,
            "{theme:?}: the message list is visible"
        );
        panel.assert_action_row_inside(&tall, "tall panel");

        // The message list gives up its height first, then the tray becomes
        // one line, then the count moves into the action row.
        let mut seen = Vec::new();
        for step in (12..=24_u8).rev() {
            let height = f32::from(step) * 10.0;
            let what = format!("{theme:?} body {height}");
            let short = panel.settle(height);
            panel.assert_action_row_inside(&short, &what);
            let mode = short.planned.attachment_tray.mode;
            if seen.last() != Some(&mode) {
                seen.push(mode);
            }
            let count = panel.composer.last_tray_count_screen_rect();
            match mode {
                TrayMode::Open => assert_eq!(short.output.attachment_tile_rects.len(), 1, "{what}"),
                TrayMode::Line => {
                    assert!(short.output.attachment_tile_rects.is_empty(), "{what}: no tile");
                    assert!(count.is_none(), "{what}: the line shows the number");
                }
                TrayMode::Count => {
                    let count = count.unwrap_or_else(|| panic!("{what}: the action row shows the number"));
                    assert!(
                        short.body_rect.expand(0.5).contains_rect(count),
                        "{what}: the count {count:?} must be inside the body {:?}",
                        short.body_rect
                    );
                    let send = panel.composer.last_send_button_rect().expect("Send button");
                    assert!(count.max.x <= send.min.x, "{what}: the count stays left of Send");
                }
                other => panic!("{what}: unexpected tray form {other:?}"),
            }
            assert!(
                short.planned.field.height >= panel.field_text.line_height - 0.01,
                "{what}: the draft keeps one line, got {}",
                short.planned.field.height
            );
            assert_eq!(panel.composer.draft.text, "one\ntwo\nthree\nfour");
            assert_eq!(panel.composer.draft.attachments.len(), 1);
        }
        assert_eq!(
            seen,
            [TrayMode::Open, TrayMode::Line, TrayMode::Count],
            "{theme:?}: the tray gives up height in this order"
        );

        let tall_again = panel.settle(700.0);
        assert_eq!(
            tall_again.planned.attachment_tray.mode,
            TrayMode::Open,
            "{theme:?}: the tiles come back when the panel is tall again"
        );
        assert_eq!(tall_again.output.attachment_tile_rects.len(), 1);
        assert!(panel.composer.last_tray_count_screen_rect().is_none());
    }
}

#[test]
fn click_on_the_tray_line_opens_the_tray_in_place_when_one_tile_row_fits() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut panel = ShortPanel::new();
    // At 100 percent text size, a body can hold the line, one row of tiles
    // and one draft line while it is too short for the tiles and the draft.
    panel.field_text = FieldText::for_body_size(14.0, 1.0);
    let height = panel.height_that_opens_in_place();
    let short = panel.settle(height);

    assert_eq!(short.planned.attachment_tray.mode, TrayMode::Line);
    let line_pos = panel.tray_line_pos();
    panel.click(height, line_pos);
    let opened = panel.settle(height);
    assert_eq!(
        opened.planned.attachment_tray.mode,
        TrayMode::Pinned,
        "a click on the line opens the tray in place"
    );
    assert_eq!(opened.output.attachment_tile_rects.len(), 1);
    assert!(
        opened
            .body_rect
            .expand(0.5)
            .contains_rect(opened.output.attachment_tile_rects[0]),
        "the full tile {:?} is inside the body {:?}",
        opened.output.attachment_tile_rects[0],
        opened.body_rect
    );
    assert!(panel.composer.last_tray_popup_screen_rect().is_none());
    panel.assert_action_row_inside(&opened, "opened tray");

    // A second click closes the tray again.
    let line_pos = panel.tray_line_pos();
    panel.click(height, line_pos);
    assert_eq!(panel.settle(height).planned.attachment_tray.mode, TrayMode::Line);

    // An empty tray forgets that the person opened it.
    let line_pos = panel.tray_line_pos();
    panel.click(height, line_pos);
    assert_eq!(panel.settle(height).planned.attachment_tray.mode, TrayMode::Pinned);
    panel.composer.draft.attachments.clear();
    let empty = panel.settle(height);
    assert_eq!(empty.planned.attachment_tray.mode, TrayMode::Empty);
    panel.composer.draft.attachments.push(sample_attachment("next.png"));
    let staged_again = panel.settle(height);
    assert_eq!(staged_again.planned.attachment_tray.mode, TrayMode::Line);
}

#[test]
fn click_on_the_tray_line_opens_a_popup_when_one_tile_row_does_not_fit() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut panel = ShortPanel::new();
    // The smallest body with the line: no height for a row of tiles.
    let height = panel.height_with_mode(TrayMode::Count) + 10.0;
    assert_eq!(panel.settle(height).planned.attachment_tray.mode, TrayMode::Line);

    let line_pos = panel.tray_line_pos();
    panel.click(height, line_pos);
    let opened = panel.settle(height);
    assert_eq!(opened.planned.attachment_tray.mode, TrayMode::Line);
    let popup = panel.assert_popup_inside_window(height, "popup from the line");
    let tile = panel.composer.last_attachment_tile_screen_rects()[0];
    assert!(popup.contains_rect(tile), "tile {tile:?} is inside the popup {popup:?}");
    panel.assert_action_row_inside(&opened, "popup open");
}

#[test]
fn click_on_the_count_opens_the_tiles_as_a_popup_and_a_removal_updates_the_count() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut panel = ShortPanel::new();
    panel.composer.draft.attachments.push(sample_attachment("second.png"));
    let height = panel.height_with_mode(TrayMode::Count);
    panel.settle(height);
    let count = panel.composer.last_tray_count_screen_rect().expect("count");

    panel.click(height, count.center());
    let opened = panel.settle(height);
    assert_eq!(opened.planned.attachment_tray.mode, TrayMode::Count);
    let popup = panel.assert_popup_inside_window(height, "two attachments");
    assert_eq!(panel.composer.last_attachment_tile_screen_rects().len(), 2);
    // The popup can have less height than all tiles: the tiles scroll in it.
    let first_tile = panel.composer.last_attachment_tile_screen_rects()[0];
    assert!(
        popup.contains_rect(first_tile),
        "tile {first_tile:?} is inside the popup {popup:?}"
    );
    panel.assert_action_row_inside(&opened, "popup open");

    // A key goes to the draft while the popup is open.
    panel.frame(height, vec![Event::Text("!".to_owned())]);
    assert_eq!(panel.composer.draft.text, "one\ntwo\nthree\nfour!");
    assert!(panel.composer.tray_popup_open());

    // One removal: the host applies the action, and the popup and the count
    // show the new number.
    let remove = panel.composer.last_attachment_remove_screen_rects()[0].expect("remove control");
    let removed = panel.click(height, remove.center());
    assert_eq!(removed.output.actions, [ComposerAction::RemoveAttachment { index: 0 }]);
    panel.composer.draft.attachments.remove(0);
    panel.settle(height);
    assert!(panel.composer.tray_popup_open(), "the popup stays open with one tile");
    assert_eq!(panel.composer.last_attachment_tile_screen_rects().len(), 1);
    assert!(panel.composer.last_tray_count_screen_rect().is_some());

    // The last removal closes the popup, and no count remains.
    let remove = panel.composer.last_attachment_remove_screen_rects()[0].expect("remove control");
    let removed = panel.click(height, remove.center());
    assert_eq!(removed.output.actions, [ComposerAction::RemoveAttachment { index: 0 }]);
    panel.composer.draft.attachments.remove(0);
    panel.settle(height);
    assert!(!panel.composer.tray_popup_open());
    assert!(panel.composer.last_tray_popup_screen_rect().is_none());
    assert!(panel.composer.last_tray_count_screen_rect().is_none());
}

#[test]
fn escape_and_a_click_outside_close_the_popup_and_do_nothing_else() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut panel = ShortPanel::new();
    let height = panel.height_with_mode(TrayMode::Count);
    panel.settle(height);
    let count = panel.composer.last_tray_count_screen_rect().expect("count");

    panel.click(height, count.center());
    panel.settle(height);
    assert!(panel.composer.tray_popup_open());
    let escaped = panel.frame(height, vec![key_event(Key::Escape, Modifiers::NONE)]);
    assert!(escaped.output.actions.is_empty(), "Escape only closes the popup");
    assert!(!panel.composer.tray_popup_open());
    assert_eq!(panel.composer.draft.text, "one\ntwo\nthree\nfour");
    assert_eq!(panel.composer.draft.attachments.len(), 1);

    panel.click(height, count.center());
    let opened = panel.settle(height);
    assert!(panel.composer.tray_popup_open());
    let field = opened.output.field_rect.expect("draft field");
    let outside = panel.click(height, field.center());
    assert!(outside.output.actions.is_empty());
    assert!(!panel.composer.tray_popup_open(), "a click outside closes the popup");

    // A second click on the count closes the popup too.
    panel.click(height, count.center());
    assert!(panel.composer.tray_popup_open());
    panel.click(height, count.center());
    assert!(!panel.composer.tray_popup_open());
    assert_eq!(panel.composer.draft.attachments.len(), 1);
}

#[test]
fn escape_is_not_for_the_popup_of_an_inactive_panel_or_with_focus_elsewhere() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut panel = ShortPanel::new();
    let height = panel.height_with_mode(TrayMode::Count);
    panel.settle(height);
    let count = panel.composer.last_tray_count_screen_rect().expect("count");
    panel.click(height, count.center());
    panel.settle(height);
    assert!(panel.composer.tray_popup_open());

    // Another widget has the keyboard focus, for example the command palette.
    let ctx = egui::Context::default();
    let draft = egui::Id::unique("draft_field");
    let mut other_text = String::new();
    let mut checked = false;
    for _ in 0..3 {
        let _ = ctx
            .run_ui(
                input_with_size([WIDTH, height], vec![key_event(Key::Escape, Modifiers::NONE)]),
                |ui| {
                    let other = ui.text_edit_singleline(&mut other_text);
                    other.request_focus();
                    if !ui.memory(|mem| mem.has_focus(other.id)) {
                        return;
                    }
                    let keys = tray_popup_keys(ui.ctx(), draft, true, true);
                    assert_eq!(keys, None, "Escape is for the widget that has the focus");
                    assert!(
                        !close_tray_popup_on_escape(ui.ctx(), &mut panel.composer, draft, keys),
                        "the popup does not take the press"
                    );
                    assert_eq!(tray_popup_keys(ui.ctx(), other.id, true, true), Some(true));
                    assert_eq!(tray_popup_keys(ui.ctx(), other.id, false, true), None);
                    checked = true;
                },
            )
            .discard_textures();
    }
    assert!(checked, "the other widget had the focus");
    assert!(panel.composer.tray_popup_open());

    // The panel is not the active panel.
    panel.active = false;
    panel.frame(height, vec![key_event(Key::Escape, Modifiers::NONE)]);
    assert!(
        panel.composer.tray_popup_open(),
        "Escape is for the active panel, not for this popup"
    );

    panel.active = true;
    panel.frame(height, vec![key_event(Key::Escape, Modifiers::NONE)]);
    assert!(!panel.composer.tray_popup_open(), "Escape closes the popup");
}

#[test]
fn count_shows_the_number_alone_when_the_words_do_not_fit() {
    let labels = |max_width: f32| {
        accesskit_labels(|ui| {
            ui.horizontal(|ui| {
                show_tray_count(ui, 3, max_width, true);
            });
        })
    };
    for max_width in [400.0, 30.0] {
        assert!(
            labels(max_width).iter().any(|(label, _)| label == "3 attachments"),
            "width {max_width}: the accessible name carries the words"
        );
    }
    let ctx = egui::Context::default();
    let mut widths = Vec::new();
    for max_width in [400.0, 30.0] {
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                ui.horizontal(|ui| {
                    let (_, rect) = show_tray_count(ui, 3, max_width, true).expect("count");
                    widths.push(rect.width());
                });
            })
            .discard_textures();
    }
    assert!(widths[0] > 60.0, "words: {widths:?}");
    assert!(widths[1] < 30.0, "number alone: {widths:?}");
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            assert!(show_tray_count(ui, 0, 400.0, true).is_none(), "no attachment, no count");
        })
        .discard_textures();
}

#[test]
fn popup_opens_below_then_above_then_on_the_larger_side() {
    let window = Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
    let anchor = |top: f32| Rect::from_min_size(pos2(100.0, top), vec2(80.0, 20.0));
    let size = vec2(200.0, 150.0);
    let gap = POPUP_ANCHOR_GAP;
    let table = [
        ("fits below", anchor(50.0), size, pos2(100.0, 70.0 + gap), 150.0),
        (
            "exact fit below",
            anchor(400.0 - 8.0 - 150.0 - gap - 20.0),
            size,
            pos2(100.0, 400.0 - 8.0 - 150.0),
            150.0,
        ),
        (
            "fits only above",
            anchor(300.0),
            size,
            pos2(100.0, 300.0 - gap - 150.0),
            150.0,
        ),
        (
            "fits on neither side, more height below",
            anchor(100.0),
            vec2(200.0, 500.0),
            pos2(100.0, 120.0 + gap),
            400.0 - 8.0 - 120.0 - gap,
        ),
        (
            "fits on neither side, more height above",
            anchor(300.0),
            vec2(200.0, 500.0),
            pos2(100.0, 8.0),
            300.0 - gap - 8.0,
        ),
        (
            "right edge",
            Rect::from_min_size(pos2(500.0, 50.0), vec2(80.0, 20.0)),
            size,
            pos2(600.0 - 8.0 - 200.0, 70.0 + gap),
            150.0,
        ),
        (
            "left edge",
            Rect::from_min_size(pos2(-40.0, 50.0), vec2(80.0, 20.0)),
            size,
            pos2(8.0, 70.0 + gap),
            150.0,
        ),
        (
            "wider than the window",
            anchor(50.0),
            vec2(900.0, 150.0),
            pos2(8.0, 70.0 + gap),
            150.0,
        ),
        (
            "height is not a number",
            anchor(50.0),
            vec2(200.0, f32::NAN),
            pos2(100.0, 70.0 + gap),
            0.0,
        ),
    ];
    for (name, anchor, size, pos, height) in table {
        assert_eq!(place_popup(anchor, size, window), PopupPlace { pos, height }, "{name}");
    }
}
