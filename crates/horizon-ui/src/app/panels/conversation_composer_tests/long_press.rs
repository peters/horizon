//! A long press on Send or Stop acts on release (CV-30 steps 14 to 16).
//!
//! egui reports no click when the press is longer than its click duration,
//! so each control must act on a release over it, whatever the duration.

use egui::{Event, Modifiers, PointerButton, Pos2, Rect};
use horizon_core::{PanelId, PanelKind};

use super::{
    CapturedWrites, HorizonApp, IDLE_CLAUDE_TRANSCRIPT, VIEWPORT, WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel,
    app_with_flag, raw_input, run_app_frame_with_input, take_writes, wait_for_conversation, wait_for_doc,
};
use crate::conversation_composer::ComposerWidgetState;

/// Longer than the click duration of egui (0.8 s), as in the smoke report.
const LONG_PRESS_SECONDS: f64 = 1.1;

struct Clock(f64);

impl Clock {
    /// Starts after the frames that the setup ran without a set time.
    fn after_setup(ctx: &egui::Context) -> Self {
        Self(ctx.input(|input| input.time) + 1.0)
    }

    fn frame(&mut self, ctx: &egui::Context, app: &mut HorizonApp, advance: f64, events: Vec<Event>) {
        self.0 += advance;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(self.0);
        input.events = events;
        let _ = run_app_frame_with_input(ctx, app, input);
    }

    fn button(&mut self, ctx: &egui::Context, app: &mut HorizonApp, advance: f64, pos: Pos2, pressed: bool) {
        self.frame(
            ctx,
            app,
            advance,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }

    /// Press at `pos`, hold still for the long-press time, release at `release`.
    fn long_press(&mut self, ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2, release: Pos2) {
        self.button(ctx, app, 0.1, pos, true);
        self.frame(ctx, app, LONG_PRESS_SECONDS / 2.0, Vec::new());
        self.frame(ctx, app, LONG_PRESS_SECONDS / 2.0, vec![Event::PointerMoved(release)]);
        self.button(ctx, app, 0.016, release, false);
        self.frame(ctx, app, 0.016, Vec::new());
    }
}

fn control_rect(
    app: &HorizonApp,
    panel_id: PanelId,
    rect: fn(&ComposerWidgetState) -> Option<Rect>,
    name: &str,
) -> Rect {
    app.panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .and_then(rect)
        .unwrap_or_else(|| panic!("the {name} control must show"))
}

fn written(writes: &CapturedWrites) -> Vec<u8> {
    take_writes(writes).into_iter().flatten().collect()
}

fn idle_panel_with_draft(ctx: &egui::Context, app: &mut HorizonApp) -> (PanelId, CapturedWrites, Clock) {
    let (panel_id, writes) = add_capturing_panel(
        app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(ctx, app, panel_id);
    let mut clock = Clock::after_setup(ctx);
    clock.frame(ctx, app, 0.016, vec![Event::Text("Harbor1".to_owned())]);
    clock.frame(ctx, app, 0.016, Vec::new());
    let _ = take_writes(&writes);
    (panel_id, writes, clock)
}

#[test]
fn long_press_on_send_sends_the_draft_on_release() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes, mut clock) = idle_panel_with_draft(&ctx, &mut app);
    let send = control_rect(
        &app,
        panel_id,
        ComposerWidgetState::last_send_button_screen_rect,
        "Send",
    );

    clock.long_press(&ctx, &mut app, send.center(), send.center());
    for _ in 0..40 {
        clock.frame(&ctx, &mut app, 0.05, Vec::new());
    }

    let wire_text = String::from_utf8_lossy(&written(&writes)).into_owned();
    assert!(
        wire_text.contains("Harbor1"),
        "a 1.1 s press on Send must send the draft on release, wrote {wire_text:?}"
    );
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id]
            .draft
            .text
            .is_empty(),
        "the sent draft must leave the field"
    );
}

#[test]
fn long_press_on_stop_interrupts_on_release() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "working status", |conv| {
        conv.current().is_some_and(|doc| {
            doc.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
        })
    });
    let mut clock = Clock::after_setup(&ctx);
    clock.frame(&ctx, &mut app, 0.016, Vec::new());
    let _ = take_writes(&writes);
    let stop = control_rect(
        &app,
        panel_id,
        ComposerWidgetState::last_stop_button_screen_rect,
        "Stop",
    );

    clock.long_press(&ctx, &mut app, stop.center(), stop.center());

    assert_eq!(
        written(&writes),
        b"\x1b",
        "a 1.1 s press on Stop must write one Esc on release"
    );
}

#[test]
fn long_press_released_off_the_control_does_nothing() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes, mut clock) = idle_panel_with_draft(&ctx, &mut app);
    let send = control_rect(
        &app,
        panel_id,
        ComposerWidgetState::last_send_button_screen_rect,
        "Send",
    );

    let off = send.center() - egui::vec2(0.0, 120.0);
    clock.long_press(&ctx, &mut app, send.center(), off);
    for _ in 0..10 {
        clock.frame(&ctx, &mut app, 0.05, Vec::new());
    }

    assert!(written(&writes).is_empty(), "a release off Send must send nothing");
    assert_eq!(
        app.panel_render_caches.conversation_composers[&panel_id].draft.text,
        "Harbor1"
    );
}
