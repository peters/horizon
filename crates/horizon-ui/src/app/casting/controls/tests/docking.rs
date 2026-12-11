use super::*;
use crate::app::panel_chrome::{HeadLayout, HeadLayoutInput, PanelHead, StaticLabelWidths, cast_slot_to_screen};
use crate::app::test_support::{editor_workspace_state, raw_input, test_app_with_startup};
use horizon_core::{Attention, RuntimeState, StartupDecision};

fn record_panel_rect(app: &mut HorizonApp, id: horizon_core::PanelId, clipped: Rect, full: Rect) {
    app.panel_screen_rects.insert(id, clipped);
    let scale = app.canvas_view.zoom;
    let canvas_panel = Rect::from_min_size(Pos2::ZERO, full.size() / scale.max(0.01));
    let head = PanelHead::for_rect(canvas_panel, false);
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
            static_widths: StaticLabelWidths::approx_default(),
        },
    );
    if let Some(slot) = cast_slot_to_screen(&layout, canvas_panel, full, scale) {
        app.panel_cast_slots.insert(id, slot);
    }
}

fn fixture() -> (tempfile::TempDir, Context, HorizonApp) {
    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState {
            workspaces: vec![editor_workspace_state("synthetic", [0.0, 0.0])],
            ..RuntimeState::default()
        }),
    });
    let panel = &app.board.panels[0];
    app.casting.picker = Some(Picker {
        anchor: super::super::super::Anchor::Panel(panel.id),
        anchor_rect: None,
        workspace: panel.workspace_id,
        source: CastSource::Panel {
            id: panel.local_id.clone(),
        },
        receiver: None,
        orientation: CastOrientation::Landscape,
        resolution: CastResolution::default(),
        pin: zeroize::Zeroizing::new(String::new()),
        position: None,
        binding: None,
    });
    let panel_id = panel.id;
    let panel_rect = Rect::from_min_size(Pos2::new(400.0, 140.0), Vec2::new(400.0, 300.0));
    record_panel_rect(&mut app, panel_id, panel_rect, panel_rect);
    (temp, ctx, app)
}

fn frame(ctx: &Context, app: &mut HorizonApp, events: Vec<egui::Event>) {
    let mut input = raw_input([1600.0, 1000.0], None);
    input.events = events;
    let _ = ctx
        .run_ui(input, |ui| app.render_cast_controls(ui.ctx()))
        .discard_textures();
}

#[test]
fn picker_stays_put_across_source_movement_and_zoom() {
    let (_temp, ctx, mut app) = fixture();
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let original = ctx.memory(|m| m.area_rect(Id::unique("cast_picker"))).expect("picker");
    let id = app.board.panels[0].id;
    app.canvas_view.zoom = 1.6;
    app.panel_screen_rects.insert(
        id,
        Rect::from_min_size(Pos2::new(700.0, 220.0), Vec2::new(400.0, 300.0)),
    );
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let moved = ctx
        .memory(|m| m.area_rect(Id::unique("cast_picker")))
        .expect("persistent picker");
    assert_eq!(moved.min, original.min);
    assert!(app.canvas_rect(&ctx).contains_rect(moved));
}

#[test]
fn picker_is_nonmodal_but_excludes_its_own_controls() {
    let (_temp, ctx, mut app) = fixture();
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(!app.host_dialog_open());
    let popup = ctx.memory(|m| m.area_rect(Id::unique("cast_picker"))).expect("picker");
    let exclusions = app.overlay_exclusion_zones(&ctx);
    assert!(exclusions.contains(popup.center()));
    assert!(!exclusions.contains(Pos2::new(1000.0, 700.0)));
    let menu = egui::LayerId::new(Order::Foreground, Id::unique("synthetic-cast-menu"));
    app.casting.control_menus = Some([menu, menu]);
    for _ in 0..3 {
        let _ = ctx
            .run_ui(raw_input([1600.0, 1000.0], None), |ui| {
                app.render_cast_controls(ui.ctx());
                egui::Area::new(menu.id)
                    .order(menu.order)
                    .fixed_pos(Pos2::new(900.0, 500.0))
                    .show(ui.ctx(), |ui| {
                        ui.allocate_space(Vec2::new(100.0, 80.0));
                    });
                app.casting.control_menus = Some([menu, menu]);
            })
            .discard_textures();
    }
    assert!(app.overlay_exclusion_zones(&ctx).contains(Pos2::new(920.0, 520.0)));
    app.casting.picker = None;
    assert!(app.cast_control_screen_rects(&ctx).is_empty());
}

#[test]
fn clicking_the_visible_anchor_icon_closes_the_picker() {
    let (_temp, ctx, mut app) = fixture();
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let id = app.board.panels[0].id;
    let pos = app.panel_cast_slots[&id].rect.center();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(app.casting.picker.is_none());
}

#[test]
fn losing_the_anchor_preserves_the_picker() {
    let (_temp, ctx, mut app) = fixture();
    frame(&ctx, &mut app, Vec::new());
    app.panel_screen_rects.clear();
    frame(&ctx, &mut app, Vec::new());
    assert!(app.casting.picker.is_some());
}

#[test]
fn bottom_edge_keeps_the_picker_and_icon_visible() {
    let (_temp, ctx, mut app) = fixture();
    let id = app.board.panels[0].id;
    let panel = Rect::from_min_size(Pos2::new(400.0, 800.0), Vec2::new(400.0, 150.0));
    app.panel_screen_rects.insert(id, panel);
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let popup = ctx.memory(|m| m.area_rect(Id::unique("cast_picker"))).expect("picker");
    assert!(app.canvas_rect(&ctx).contains_rect(popup));
    assert!(!popup.intersects(panel), "{popup:?}, {panel:?}");
}

#[test]
fn picker_wheels_do_not_pan_or_zoom_the_canvas_but_outside_wheels_do() {
    let (_temp, ctx, mut app) = fixture();
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let popup = ctx.memory(|m| m.area_rect(Id::unique("cast_picker"))).expect("picker");
    let pan = app.canvas_view.pan_offset;
    let zoom = app.canvas_view.zoom;
    for modifiers in [egui::Modifiers::NONE, egui::Modifiers::CTRL] {
        let mut input = raw_input([1600.0, 1000.0], None);
        input.events = vec![
            egui::Event::PointerMoved(popup.center()),
            egui::Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 50.0),
                phase: egui::TouchPhase::Start,
                modifiers,
            },
        ];
        let _ = ctx
            .run_ui(input, |ui| {
                app.handle_canvas_pan(ui.ctx());
                app.render_cast_controls(ui.ctx());
            })
            .discard_textures();
        assert_eq!(app.canvas_view.pan_offset.map(f32::to_bits), pan.map(f32::to_bits));
        assert_eq!(app.canvas_view.zoom.to_bits(), zoom.to_bits());
    }
    let mut input = raw_input([1600.0, 1000.0], None);
    input.events = vec![
        egui::Event::PointerMoved(Pos2::new(1400.0, 800.0)),
        egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -5.0),
            phase: egui::TouchPhase::Start,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    let _ = ctx
        .run_ui(input, |ui| app.handle_canvas_pan(ui.ctx()))
        .discard_textures();
    assert_ne!(app.canvas_view.pan_offset.map(f32::to_bits), pan.map(f32::to_bits));
}

#[test]
fn dragging_picker_changes_its_persistent_position() {
    let (_temp, ctx, mut app) = fixture();
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let original = ctx.memory(|m| m.area_rect(Id::unique("cast_picker"))).expect("picker");
    let from = original.min + egui::vec2(150.0, 16.0);
    frame(
        &ctx,
        &mut app,
        vec![
            egui::Event::PointerMoved(from),
            egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let to = from + egui::vec2(80.0, 70.0);
    frame(&ctx, &mut app, vec![egui::Event::PointerMoved(to)]);
    frame(
        &ctx,
        &mut app,
        vec![egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    for _ in 0..4 {
        frame(&ctx, &mut app, Vec::new());
    }
    let moved = ctx
        .memory(|m| m.area_rect(Id::unique("cast_picker")))
        .expect("moved picker");
    assert!((moved.min - original.min).length() > 50.0, "{original:?} -> {moved:?}");
    assert_eq!(
        app.casting.picker.as_ref().expect("persistent picker").position,
        Some(moved.min)
    );
}

fn icon_drawn(ctx: &Context, id: horizon_core::PanelId) -> bool {
    ctx.memory(|memory| {
        memory
            .areas()
            .visible_layer_ids()
            .iter()
            .any(|layer| layer.id == Id::unique(("cast_icon", id.0)))
    })
}

#[test]
fn a_full_screen_panel_hides_the_cast_icons_of_the_canvas() {
    let (_temp, ctx, mut app) = fixture();
    app.casting.picker = None;
    let id = app.board.panels[0].id;
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(icon_drawn(&ctx, id));
    // The panel rectangles keep the last canvas frame while a panel fills the window.
    app.fullscreen_panel = Some(id);
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(!icon_drawn(&ctx, id), "no icon floats over the full screen panel");
}

#[test]
fn an_icon_outside_the_canvas_is_not_drawn() {
    let (_temp, ctx, mut app) = fixture();
    app.casting.picker = None;
    let id = app.board.panels[0].id;
    let canvas = app.canvas_rect(&ctx);
    // A panel scrolled up under the toolbar would put its icon over the toolbar.
    let panel = Rect::from_min_size(Pos2::new(400.0, canvas.top() - 20.0), Vec2::new(400.0, 300.0));
    record_panel_rect(&mut app, id, panel, panel);
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(!icon_drawn(&ctx, id));
}

#[test]
fn a_narrow_clipped_panel_does_not_draw_a_floating_icon() {
    let (_temp, ctx, mut app) = fixture();
    app.casting.picker = None;
    let id = app.board.panels[0].id;
    let canvas = app.canvas_rect(&ctx);
    // A panel clipped to a narrow sliver beside Settings has rect.right() - 52
    // outside rect.left(), so drawing the icon would float it on empty canvas.
    let sliver = Rect::from_min_size(
        Pos2::new(canvas.right() - 24.0, canvas.top() + 120.0),
        Vec2::new(24.0, 300.0),
    );
    let full = Rect::from_min_size(sliver.min, Vec2::new(400.0, 300.0));
    record_panel_rect(&mut app, id, sliver, full);
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(!icon_drawn(&ctx, id));
}

#[test]
fn a_right_clipped_panel_hides_cast_instead_of_sliding_onto_history() {
    let (_temp, ctx, mut app) = fixture();
    app.casting.picker = None;
    let id = app.board.panels[0].id;
    let canvas = app.canvas_rect(&ctx);
    let full = Rect::from_min_size(
        Pos2::new(canvas.right() - 280.0, canvas.top() + 120.0),
        Vec2::new(440.0, 300.0),
    );
    let clipped = full.intersect(canvas);
    record_panel_rect(&mut app, id, clipped, full);
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(
        !icon_drawn(&ctx, id),
        "right-clipped panel must hide Cast rather than shifting it onto the history readout"
    );
}

#[test]
fn panel_without_recorded_cast_slot_skips_cast_icon() {
    let (_temp, ctx, mut app) = fixture();
    app.casting.picker = None;
    let id = app.board.panels[0].id;
    app.panel_cast_slots.clear();
    for _ in 0..2 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(
        !icon_drawn(&ctx, id),
        "Cast icon must not be drawn when no painted slot was recorded for the panel"
    );
}
