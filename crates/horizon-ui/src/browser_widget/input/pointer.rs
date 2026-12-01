//! Pointer capture, click replay, coordinate translation, and wheel routing.

use egui::{Event, PointerButton, Ui};
use horizon_core::browser::{BrowserButton, BrowserCommand, BrowserInput, BrowserModifiers, BrowserPanelState};

use super::keyboard::{key_modifiers, to_browser_modifiers};
use crate::browser_widget::{BrowserPointerClick, BrowserUiState};

/// CDP `buttons` bitmask for currently-down mouse buttons.
const BUTTON_LEFT: u32 = 1;
const BUTTON_RIGHT: u32 = 2;
const BUTTON_MIDDLE: u32 = 4;

/// The frame-level pointer context for one panel: the geometry this panel
/// owns, whether the frame-end pointer is over it, and the frame-wide
/// press hint used by the one-scan fast path.
#[derive(Clone, Copy)]
pub(super) struct PointerFrame {
    pub(super) rect: egui::Rect,
    pub(super) frame_size: [f32; 2],
    pub(super) pointer_target: bool,
    pub(super) frame_has_pointer_button: bool,
}

pub(super) fn events(
    ui: &Ui,
    events: &[Event],
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    frame: PointerFrame,
) {
    let ctx = ui.ctx();
    // Pointer positions arrive in global (window) space; the body rect is
    // in this layer's local space (panels are drawn on a transformed
    // canvas), so transform before hit-testing — same pattern as the
    // terminal widget's input.
    let from_global = ctx.layer_transform_from_global(ui.layer_id());
    let transform = |pos: egui::Pos2| from_global.map_or(pos, |t| t * pos);
    let frame_pos = ctx.input(|i| i.pointer.interact_pos());
    let frame_final_modifiers = key_modifiers(ui);
    // One-scan fast path: a panel that is not under the pointer, owns no
    // capture, has never tracked the pointer, and cannot own a press in
    // this frame consumes nothing from the event slice, so skip it (with
    // N browser panels the event slice would otherwise be scanned N times
    // per pointer-heavy frame). A previously tracked panel must still run
    // so its leave transition (edge move) can fire.
    if !frame.pointer_target
        && !has_pointer_capture(state)
        && state.last_mouse.is_none()
        && !frame.frame_has_pointer_button
    {
        state.pointer_modifiers = frame_final_modifiers;
        return;
    }
    let event_time = ctx.input(|input| input.time);
    let click_thresholds = click_thresholds(ctx);
    // Frame-end pointer position: only used for wheel events, which carry
    // no per-event position.
    let wheel_pos = frame_pos
        .map(transform)
        .filter(|p| frame.pointer_target && frame.rect.contains(*p));

    // Replay this frame's pointer events with their own positions. A fast
    // gesture (press, moves, release) can be batched into a single
    // rendered frame; sampling only the frame-end position would collapse
    // the whole drag to one point. A panel only owns a press that started
    // inside its body, so a drag released over another panel (or the
    // canvas) still ends with exactly one release. Chrome coalesces adjacent
    // mouseMoved messages, so only the final move in each adjacent run is
    // forwarded while button and wheel ordering is preserved.
    // Follow egui's own zoom modifier so the suppression below matches what
    // it actually turns into a zoom gesture on this platform, and ask egui
    // whether this frame's wheel is already being spent on zoom: it latches
    // the modifiers a wheel gesture started with and reports no scroll at all
    // while zooming, so kinetic events arriving after the modifier is
    // released still belong to the zoom.
    let frame_wheel_zooms = crate::panel_zoom::frame_wheel_zooms(ui);
    let mut event_buttons = captured_buttons(state);
    let mut event_modifiers = state.pointer_modifiers;
    let mut pending_move: Option<(f64, f64, u32, BrowserModifiers)> = None;
    for event in events {
        if let Some(modifiers) = modifiers_for_event(event) {
            // A pending move precedes this modifier-bearing event, so emit it
            // with the state that was active when the move occurred.
            flush_pending_move(browser, &mut pending_move);
            event_modifiers = to_browser_modifiers(modifiers);
        }
        match event {
            Event::PointerButton {
                pos, button, pressed, ..
            } => {
                flush_pending_move(browser, &mut pending_move);
                if *pressed
                    && (ctx.layer_id_at(*pos) != Some(ui.layer_id())
                        || overlay_blocks_pointer(browser, frame, transform(*pos)))
                {
                    continue;
                }
                replay_button_event(
                    browser,
                    state,
                    &mut event_buttons,
                    ButtonReplayContext {
                        frame,
                        event_time,
                        click_thresholds,
                    },
                    ButtonReplayEvent {
                        global_position: *pos,
                        button: *button,
                        pressed: *pressed,
                        modifiers: event_modifiers,
                    },
                    &transform,
                );
            }
            Event::PointerMoved(pos) => {
                let local = transform(*pos);
                if overlay_blocks_pointer(browser, frame, local) {
                    continue;
                }
                handle_pointer_moved(
                    browser,
                    state,
                    frame,
                    local,
                    &mut event_buttons,
                    event_modifiers,
                    &mut pending_move,
                );
            }
            // The pointer left the window mid-drag: end the drag where we
            // last saw it instead of stranding Chrome's button state down.
            Event::PointerGone => {
                flush_pending_move(browser, &mut pending_move);
                end_captured_drags(browser, state, frame, &mut event_buttons, event_modifiers);
            }
            Event::MouseWheel {
                unit, delta, modifiers, ..
            } => {
                flush_pending_move(browser, &mut pending_move);
                if !wheel_reserved_for_zoom(ui, browser, *modifiers, frame_wheel_zooms)
                    && let Some(position) = wheel_pos
                {
                    forward_wheel(browser, frame, position, *unit, *delta, event_modifiers);
                }
            }
            _ => flush_pending_move(browser, &mut pending_move),
        }
    }
    flush_pending_move(browser, &mut pending_move);
    state.pointer_modifiers = frame_final_modifiers;
}

/// Replay one pointer-button press/release into the page, translating its
/// global position into this panel's page coordinates.
#[derive(Clone, Copy)]
struct ButtonReplayContext {
    frame: PointerFrame,
    event_time: f64,
    click_thresholds: ClickThresholds,
}

#[derive(Clone, Copy)]
struct ButtonReplayEvent {
    global_position: egui::Pos2,
    button: PointerButton,
    pressed: bool,
    modifiers: BrowserModifiers,
}

/// Release every captured click at the last known position: the pointer
/// left the window mid-drag, so end the drag where we last saw it instead
/// of stranding Chrome's button state down.
///
/// A panel whose channel carries no button state takes no release here: the
/// person released nothing, and one release on that channel is one click.
fn end_captured_drags(
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    frame: PointerFrame,
    event_buttons: &mut u32,
    event_modifiers: BrowserModifiers,
) {
    let p = state.last_mouse.unwrap_or_else(|| frame.rect.center());
    let carries_buttons = browser.carries_pointer_button_state();
    for captured in &mut state.captured_clicks {
        let Some(click) = captured.take() else {
            continue;
        };
        let (x, y) = to_page_coords(frame.rect, frame.frame_size, p);
        *event_buttons &= !button_mask(click.button);
        if !carries_buttons {
            continue;
        }
        browser.send(BrowserCommand::Input(BrowserInput::MouseRelease {
            x,
            y,
            button: click.button,
            click_count: click.count,
            buttons: *event_buttons,
            modifiers: event_modifiers,
        }));
    }
    state.last_mouse = None;
}

/// Track one pointer move for this panel, or — when the pointer leaves the
/// body without a capture — send a single clamped-edge move so the page's
/// mouseout/leave fires, then stop tracking.
fn handle_pointer_moved(
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    frame: PointerFrame,
    p: egui::Pos2,
    event_buttons: &mut u32,
    event_modifiers: BrowserModifiers,
    pending_move: &mut Option<(f64, f64, u32, BrowserModifiers)>,
) {
    let tracking = should_track_pointer(frame.pointer_target, frame.rect.contains(p), has_pointer_capture(state));
    if tracking {
        // Movement dedup: only forward real movement. `None` (the first move,
        // or the first after PointerGone) must be forwarded, or hover would
        // be dead until a click.
        if state.last_mouse.is_none_or(|last| (last - p).length() >= 0.5) {
            let (x, y) = to_page_coords(frame.rect, frame.frame_size, p);
            state.last_mouse = Some(p);
            *pending_move = Some((x, y, *event_buttons, event_modifiers));
        }
    } else if state.last_mouse.is_some() {
        let edge = egui::Pos2::new(
            p.x.clamp(frame.rect.min.x, frame.rect.max.x),
            p.y.clamp(frame.rect.min.y, frame.rect.max.y),
        );
        let (x, y) = to_page_coords(frame.rect, frame.frame_size, edge);
        browser.send(BrowserCommand::Input(BrowserInput::MouseMove {
            x,
            y,
            buttons: *event_buttons,
            modifiers: event_modifiers,
        }));
        state.last_mouse = None;
    }
}

fn replay_button_event(
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    event_buttons: &mut u32,
    context: ButtonReplayContext,
    event: ButtonReplayEvent,
    transform: &dyn Fn(egui::Pos2) -> egui::Pos2,
) {
    let Some(browser_button) = egui_button(event.button) else {
        return;
    };
    let p = transform(event.global_position);
    let carries_buttons = browser.carries_pointer_button_state();
    replay_pointer_button(
        |input| browser.send(BrowserCommand::Input(input)),
        state,
        event_buttons,
        PointerButtonReplay {
            global_position: event.global_position,
            local_position: p,
            button: browser_button,
            pressed: event.pressed,
            carries_buttons,
            pointer_target: context.frame.pointer_target,
            event_time: context.event_time,
            max_click_dist: context.click_thresholds.distance,
            max_click_duration: context.click_thresholds.duration,
            max_double_click_delay: context.click_thresholds.double_click_delay,
            modifiers: event.modifiers,
            rect: context.frame.rect,
            frame_size: context.frame.frame_size,
        },
    );
}

#[derive(Clone, Copy)]
struct ClickThresholds {
    distance: f32,
    duration: f64,
    double_click_delay: f64,
}

fn click_thresholds(ctx: &egui::Context) -> ClickThresholds {
    ctx.options(|options| {
        let input = &options.input_options;
        ClickThresholds {
            distance: input.max_click_dist,
            duration: input.max_click_duration,
            double_click_delay: input.max_double_click_delay,
        }
    })
}

fn modifiers_for_event(event: &Event) -> Option<egui::Modifiers> {
    match event {
        Event::Key { modifiers, .. } | Event::PointerButton { modifiers, .. } | Event::MouseWheel { modifiers, .. } => {
            Some(*modifiers)
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct PointerButtonReplay {
    global_position: egui::Pos2,
    local_position: egui::Pos2,
    button: BrowserButton,
    pressed: bool,
    /// Whether the channel of the panel carries the button state of the
    /// pointer, as `BrowserPanelState::carries_pointer_button_state` gives it.
    carries_buttons: bool,
    pointer_target: bool,
    event_time: f64,
    max_click_dist: f32,
    max_click_duration: f64,
    max_double_click_delay: f64,
    modifiers: BrowserModifiers,
    rect: egui::Rect,
    frame_size: [f32; 2],
}

fn replay_pointer_button(
    mut send: impl FnMut(BrowserInput),
    state: &mut BrowserUiState,
    event_buttons: &mut u32,
    event: PointerButtonReplay,
) {
    let (x, y) = to_page_coords(event.rect, event.frame_size, event.local_position);
    if event.pressed {
        if !event.pointer_target || !event.rect.contains(event.local_position) {
            return;
        }
        let click_count = next_click_count(
            state.last_click,
            event.button,
            event.global_position,
            event.event_time,
            event.max_double_click_delay,
            event.max_click_dist,
        );
        state.captured_clicks[button_index(event.button)] = Some(BrowserPointerClick {
            button: event.button,
            position: event.global_position,
            time: event.event_time,
            count: click_count,
        });
        state.last_mouse = Some(event.local_position);
        *event_buttons |= button_mask(event.button);
        send(BrowserInput::MousePress {
            x,
            y,
            button: event.button,
            click_count,
            buttons: *event_buttons,
            modifiers: event.modifiers,
        });
        return;
    }

    let Some(click) = state.captured_clicks[button_index(event.button)].take() else {
        return;
    };
    state.last_mouse = Some(event.local_position);
    *event_buttons &= !button_mask(event.button);
    // One release is one click on a channel that carries no button state, so a
    // release outside the page is no click on it. The clamp of the page point
    // would put it on the left or the top edge of the page, a point that the
    // person never chose, and a local engine alone needs it to end its button.
    if !event.carries_buttons && !page_holds(event.rect, event.local_position) {
        state.last_click = None;
        return;
    }
    send(BrowserInput::MouseRelease {
        x,
        y,
        button: event.button,
        click_count: click.count,
        buttons: *event_buttons,
        modifiers: event.modifiers,
    });
    if event.global_position.distance(click.position) <= event.max_click_dist
        && event.event_time - click.time <= event.max_click_duration
    {
        state.last_click = Some(BrowserPointerClick {
            position: event.global_position,
            time: event.event_time,
            ..click
        });
    } else {
        state.last_click = None;
    }
}

fn flush_pending_move(browser: &BrowserPanelState, pending_move: &mut Option<(f64, f64, u32, BrowserModifiers)>) {
    if let Some((x, y, buttons, modifiers)) = pending_move.take() {
        browser.send(BrowserCommand::Input(BrowserInput::MouseMove {
            x,
            y,
            buttons,
            modifiers,
        }));
    }
}

/// End every captured click without the person: the widget lost the capture,
/// so the local engine gets its release and keeps no button down.
///
/// A panel whose channel carries no button state takes no release here. That
/// channel has no pressed button to end, and one release on it is one click, so
/// a cancelled capture would click the page at a point the person never chose,
/// which is `(0, 0)` while the panel draws no body.
pub(in crate::browser_widget) fn cancel_pointer_capture(
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    rect: Option<egui::Rect>,
    frame_size: Option<[f32; 2]>,
) {
    let position = state.last_mouse.or_else(|| rect.map(|rect| rect.center()));
    let coordinates = rect
        .zip(frame_size)
        .zip(position)
        .map_or((0.0, 0.0), |((rect, frame_size), position)| {
            to_page_coords(rect, frame_size, position)
        });
    let carries_buttons = browser.carries_pointer_button_state();
    let mut buttons = captured_buttons(state);
    for captured in &mut state.captured_clicks {
        let Some(click) = captured.take() else {
            continue;
        };
        buttons &= !button_mask(click.button);
        if !carries_buttons {
            continue;
        }
        browser.send(BrowserCommand::Input(BrowserInput::MouseRelease {
            x: coordinates.0,
            y: coordinates.1,
            button: click.button,
            click_count: click.count,
            buttons,
            modifiers: BrowserModifiers::none(),
        }));
    }
    state.last_mouse = None;
}

fn captured_buttons(state: &BrowserUiState) -> u32 {
    state
        .captured_clicks
        .iter()
        .flatten()
        .fold(0, |buttons, click| buttons | button_mask(click.button))
}

fn has_pointer_capture(state: &BrowserUiState) -> bool {
    state.captured_clicks.iter().any(Option::is_some)
}

const fn button_index(button: BrowserButton) -> usize {
    match button {
        BrowserButton::Left => 0,
        BrowserButton::Middle => 1,
        BrowserButton::Right => 2,
    }
}

const fn should_track_pointer(pointer_target: bool, inside_rect: bool, captured: bool) -> bool {
    (pointer_target && inside_rect) || captured
}

fn next_click_count(
    last_click: Option<BrowserPointerClick>,
    button: BrowserButton,
    position: egui::Pos2,
    time: f64,
    max_delay: f64,
    max_distance: f32,
) -> u32 {
    last_click
        .filter(|last| {
            last.button == button
                && time >= last.time
                && time - last.time <= max_delay
                && position.distance(last.position) <= max_distance
        })
        .map_or(1, |last| last.count.saturating_add(1).min(3))
}

/// egui mouse button → CDP button (mouse-only; touch is not forwarded).
fn egui_button(button: PointerButton) -> Option<BrowserButton> {
    match button {
        PointerButton::Primary => Some(BrowserButton::Left),
        PointerButton::Middle => Some(BrowserButton::Middle),
        PointerButton::Secondary => Some(BrowserButton::Right),
        _ => None,
    }
}

fn forward_wheel(
    browser: &BrowserPanelState,
    frame: PointerFrame,
    position: egui::Pos2,
    unit: egui::MouseWheelUnit,
    delta: egui::Vec2,
    modifiers: BrowserModifiers,
) {
    if overlay_blocks_pointer(browser, frame, position) {
        return;
    }
    let scale = match unit {
        egui::MouseWheelUnit::Point => 1.0,
        egui::MouseWheelUnit::Line => 16.0,
        egui::MouseWheelUnit::Page => 500.0,
    };
    let (x, y) = to_page_coords(frame.rect, frame.frame_size, position);
    let (delta_x, delta_y) = cdp_wheel_delta(delta, scale);
    browser.send(BrowserCommand::Input(BrowserInput::Wheel {
        x,
        y,
        delta_x,
        delta_y,
        modifiers,
    }));
}

/// A wheel that egui turns into a zoom gesture belongs to the panel's own
/// zoom, not to the page: forwarding it would make Chrome zoom a second time.
/// `frame_zooms` covers a gesture whose classification egui latched, whose
/// later events can carry no modifier of their own.
fn wheel_reserved_for_zoom(
    ui: &Ui,
    browser: &BrowserPanelState,
    modifiers: egui::Modifiers,
    frame_zooms: bool,
) -> bool {
    let zoom_modifier = ui.ctx().options(|options| options.input_options.zoom_modifier);
    // Fixed pages handle their own wheel input, but may not take over a
    // gesture that started on the canvas or another panel.
    let reserved = crate::browser_widget::supports_panel_zoom(browser) || !crate::panel_zoom::owns_gesture(ui);
    reserved && crate::panel_zoom::wheel_is_zoom(modifiers, zoom_modifier, frame_zooms)
}

fn overlay_blocks_pointer(browser: &BrowserPanelState, frame: PointerFrame, pos: egui::Pos2) -> bool {
    let Some(popup) = browser.frame_slot.native_select_popup() else {
        return false;
    };
    super::super::select_popup::menu_layout(frame.rect, frame.frame_size, &popup)
        .is_some_and(|layout| layout.contains(pos))
}

/// Whether `pos` is a point of the page that `rect` draws. The right and the
/// bottom edge are outside, as they are outside the viewport of the page.
fn page_holds(rect: egui::Rect, pos: egui::Pos2) -> bool {
    pos.x >= rect.min.x && pos.x < rect.max.x && pos.y >= rect.min.y && pos.y < rect.max.y
}

fn to_page_coords(rect: egui::Rect, frame_size: [f32; 2], pos: egui::Pos2) -> (f64, f64) {
    let x = f64::from(((pos.x - rect.min.x) / rect.width() * frame_size[0]).clamp(0.0, frame_size[0]));
    let y = f64::from(((pos.y - rect.min.y) / rect.height() * frame_size[1]).clamp(0.0, frame_size[1]));
    (x, y)
}

fn cdp_wheel_delta(delta: egui::Vec2, scale: f32) -> (f64, f64) {
    // egui reports positive movement toward the top/left; CDP uses the DOM
    // wheel convention where positive deltas move toward the bottom/right.
    (-f64::from(delta.x * scale), -f64::from(delta.y * scale))
}

fn button_mask(button: BrowserButton) -> u32 {
    match button {
        BrowserButton::Left => BUTTON_LEFT,
        BrowserButton::Middle => BUTTON_MIDDLE,
        BrowserButton::Right => BUTTON_RIGHT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_layer_blocks_page_press_without_stranding_captured_release() {
        use crate::test_egui::DiscardTextures;
        let ctx = egui::Context::default();
        let mut browser = BrowserPanelState::inert();
        let mut state = BrowserUiState::default();
        let body = egui::Rect::from_min_size(egui::pos2(80.0, 80.0), egui::vec2(400.0, 320.0));
        let grip = egui::Rect::from_min_size(body.max - egui::vec2(32.0, 32.0), egui::vec2(32.0, 32.0));
        let mut run = |input_events: Vec<Event>| {
            let _ = ctx
                .run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 500.0))),
                        events: input_events.clone(),
                        ..egui::RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let layer = egui::LayerId::new(ui.layer_id().order, egui::Id::unique("chrome-grip"));
                            ctx.set_sublayer(ui.layer_id(), layer);
                            egui::Area::new(layer.id)
                                .order(layer.order)
                                .fixed_pos(grip.min)
                                .show(&ctx, |ui| {
                                    ui.allocate_exact_size(grip.size(), egui::Sense::drag());
                                });
                            events(
                                ui,
                                &input_events,
                                &mut browser,
                                &mut state,
                                PointerFrame {
                                    rect: body,
                                    frame_size: [400.0, 320.0],
                                    // Cached body responses can retain ownership across layout changes.
                                    pointer_target: true,
                                    frame_has_pointer_button: true,
                                },
                            );
                        });
                    },
                )
                .discard_textures();
            state.captured_clicks[0].is_some()
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![]);
        run(vec![]);
        assert!(!run(vec![
            Event::PointerMoved(grip.center()),
            button(grip.center(), true)
        ]));
        run(vec![button(grip.center(), false)]);
        assert!(run(vec![button(body.center(), true)]));
        assert!(!run(vec![button(grip.center(), false)]));
    }

    #[test]
    fn a_cancelled_capture_on_a_browser_host_panel_clicks_no_page() {
        // The channel of a browser host carries no press, so the release that
        // ends a cancelled capture would be a click that the person never made.
        let backend = horizon_core::browser::RemoteHostBackend::new("browser-vm", None).expect("one SSH name");
        let mut remote = BrowserPanelState::start_remote_host(
            "panel-cancelled-capture",
            &horizon_core::browser::BrowserConfig::default(),
            None,
            &backend,
        );
        assert!(
            !remote.carries_pointer_button_state(),
            "a panel of a browser host holds no button state"
        );
        let mut state = BrowserUiState::default();
        state.captured_clicks[button_index(BrowserButton::Left)] = Some(BrowserPointerClick {
            button: BrowserButton::Left,
            position: egui::Pos2::ZERO,
            time: 0.0,
            count: 1,
        });
        state.last_mouse = Some(egui::Pos2::ZERO);
        // No body rect and no frame size is the state that the refused click
        // of this path aimed at (0, 0) with.
        cancel_pointer_capture(&remote, &mut state, None, None);
        assert!(
            state.captured_clicks.iter().all(Option::is_none),
            "the capture ends, so no later release carries it"
        );
        assert_eq!(
            state.last_mouse, None,
            "the panel tracks the pointer again from scratch"
        );
        remote.stop();

        let local = BrowserPanelState::inert();
        assert!(
            local.carries_pointer_button_state(),
            "a local engine keeps a button down until its release"
        );
    }

    #[test]
    fn replay_boundary_separates_page_clicks_without_breaking_later_double_clicks() {
        let mut state = BrowserUiState::default();
        let mut buttons = 0;
        let mut commands = Vec::new();
        for (time, boundary) in [(1.0, false), (1.02, true), (1.10, false)] {
            if boundary {
                state.clear_click_history();
            }
            for pressed in [true, false] {
                replay_pointer_button(
                    |input| commands.push(input),
                    &mut state,
                    &mut buttons,
                    PointerButtonReplay {
                        global_position: egui::pos2(20.0, 20.0),
                        local_position: egui::pos2(20.0, 20.0),
                        button: BrowserButton::Left,
                        pressed,
                        carries_buttons: true,
                        pointer_target: true,
                        event_time: time,
                        max_click_dist: 6.0,
                        max_click_duration: 0.5,
                        max_double_click_delay: 0.3,
                        modifiers: BrowserModifiers::default(),
                        rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
                        frame_size: [100.0, 100.0],
                    },
                );
            }
        }
        let counts: Vec<_> = commands
            .iter()
            .filter_map(|input| match input {
                BrowserInput::MousePress { click_count, .. } | BrowserInput::MouseRelease { click_count, .. } => {
                    Some(*click_count)
                }
                _ => None,
            })
            .collect();
        assert_eq!(counts, [1, 1, 1, 1, 2, 2]);
        assert_eq!(buttons, 0);
    }

    /// A press inside the page at `(50, 50)` and a release at `release`, on a
    /// page of 100 by 100, as the releases that reach the channel.
    fn releases_of_a_drag(carries_buttons: bool, release: egui::Pos2) -> (Vec<(f64, f64)>, BrowserUiState, u32) {
        let mut state = BrowserUiState::default();
        let mut buttons = 0;
        let mut commands = Vec::new();
        for (pressed, position) in [(true, egui::pos2(50.0, 50.0)), (false, release)] {
            replay_pointer_button(
                |input| commands.push(input),
                &mut state,
                &mut buttons,
                PointerButtonReplay {
                    global_position: position,
                    local_position: position,
                    button: BrowserButton::Left,
                    pressed,
                    carries_buttons,
                    pointer_target: true,
                    event_time: 1.0,
                    max_click_dist: 6.0,
                    max_click_duration: 0.5,
                    max_double_click_delay: 0.3,
                    modifiers: BrowserModifiers::default(),
                    rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
                    frame_size: [100.0, 100.0],
                },
            );
        }
        let releases = commands
            .iter()
            .filter_map(|input| match input {
                BrowserInput::MouseRelease { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .collect();
        (releases, state, buttons)
    }

    #[test]
    fn a_release_outside_the_page_is_no_click_on_a_channel_without_button_state() {
        // Left of the page and above it, the clamp gives a point on the edge of
        // the page. On the right and the bottom edge, and beyond them, it gives
        // a point that the host refuses. None of them is a click of the person.
        for outside in [
            egui::pos2(-30.0, 50.0),
            egui::pos2(50.0, -30.0),
            egui::pos2(-5.0, -5.0),
            egui::pos2(100.0, 50.0),
            egui::pos2(50.0, 100.0),
            egui::pos2(140.0, 160.0),
        ] {
            let (releases, state, buttons) = releases_of_a_drag(false, outside);
            assert!(releases.is_empty(), "a release at {outside:?} crossed: {releases:?}");
            assert!(
                state.captured_clicks.iter().all(Option::is_none),
                "the capture ends at {outside:?}"
            );
            assert_eq!(buttons, 0, "no button stays down at {outside:?}");
            assert!(
                state.last_click.is_none(),
                "the next click starts a new sequence at {outside:?}"
            );
        }
        let (releases, _, _) = releases_of_a_drag(false, egui::pos2(80.0, 20.0));
        assert_eq!(
            releases,
            [(80.0, 20.0)],
            "a release inside the page clicks where the pointer let go"
        );
    }

    #[test]
    fn a_release_outside_the_page_still_ends_the_button_of_a_local_engine() {
        let (releases, state, buttons) = releases_of_a_drag(true, egui::pos2(-30.0, 50.0));
        assert_eq!(
            releases,
            [(0.0, 50.0)],
            "a local engine gets its release at the clamped edge, so it keeps no button down"
        );
        assert!(state.captured_clicks.iter().all(Option::is_none));
        assert_eq!(buttons, 0);
    }

    #[test]
    fn covered_panel_ignores_pointer_until_it_owns_capture() {
        assert!(!should_track_pointer(false, true, false));
        assert!(should_track_pointer(true, true, false));
        assert!(should_track_pointer(false, false, true));
    }

    #[test]
    fn page_coordinates_follow_the_frame_size_after_an_orientation_change() {
        // A fixed-viewport device frame is letterboxed into the same panel
        // rectangle whatever its orientation; the page coordinate of one
        // panel point is derived from the frame published at that moment.
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 800.0));
        let point = egui::pos2(300.0, 450.0);
        let portrait = to_page_coords(rect, [393.0, 852.0], point);
        assert!(
            (portrait.0 - 196.5).abs() < 0.01 && (portrait.1 - 426.0).abs() < 0.01,
            "{portrait:?}"
        );
        let landscape = to_page_coords(rect, [852.0, 393.0], point);
        assert!(
            (landscape.0 - 426.0).abs() < 0.01 && (landscape.1 - 196.5).abs() < 0.01,
            "{landscape:?}"
        );
        // Points outside the frame clamp to its edge rather than mapping past it.
        let outside = to_page_coords(rect, [852.0, 393.0], egui::pos2(900.0, 1000.0));
        assert_eq!(outside, (852.0, 393.0));
    }

    #[test]
    fn only_wheels_outside_the_zoom_modifier_reach_the_page() {
        use crate::panel_zoom::wheel_is_zoom;
        let default_zoom = egui::Modifiers::COMMAND;
        assert!(!wheel_is_zoom(egui::Modifiers::NONE, default_zoom, false));
        assert!(!wheel_is_zoom(egui::Modifiers::SHIFT, default_zoom, false));
        assert!(wheel_is_zoom(egui::Modifiers::CTRL, default_zoom, false));
        assert!(wheel_is_zoom(egui::Modifiers::MAC_CMD, default_zoom, false));
        assert!(wheel_is_zoom(egui::Modifiers::ALT, egui::Modifiers::ALT, false));
        assert!(!wheel_is_zoom(egui::Modifiers::CTRL, egui::Modifiers::ALT, false));
        assert!(wheel_is_zoom(egui::Modifiers::NONE, default_zoom, true));
    }

    #[test]
    fn fixed_browser_only_forwards_zoom_wheels_for_its_own_gesture() {
        use crate::test_egui::DiscardTextures;
        let remote = BrowserPanelState::inert_remote("target", "provider");
        let other = egui::Id::unique("another-panel");
        for start_on_fixed in [false, true] {
            for other_owner in [None, Some(other)] {
                let ctx = egui::Context::default();
                for (time, first_frame) in [(1.0, true), (1.05, false)] {
                    let _ = ctx
                        .run_ui(
                            egui::RawInput {
                                time: Some(time),
                                events: vec![egui::Event::Zoom(1.25)],
                                ..Default::default()
                            },
                            |ui| {
                                let candidate = if first_frame && !start_on_fixed {
                                    other_owner
                                } else {
                                    Some(ui.layer_id().id)
                                };
                                crate::panel_zoom::gesture_owner(ui.ctx(), candidate);
                                for (modifiers, frame_zooms) in [
                                    (egui::Modifiers::CTRL, false),
                                    (egui::Modifiers::MAC_CMD, false),
                                    (egui::Modifiers::NONE, true),
                                ] {
                                    assert_eq!(
                                        wheel_reserved_for_zoom(ui, &remote, modifiers, frame_zooms),
                                        !start_on_fixed
                                    );
                                }
                                assert!(!wheel_reserved_for_zoom(ui, &remote, egui::Modifiers::NONE, false));
                                assert!(wheel_reserved_for_zoom(
                                    ui,
                                    &BrowserPanelState::inert(),
                                    egui::Modifiers::CTRL,
                                    false
                                ));
                            },
                        )
                        .discard_textures();
                }
            }
        }
    }

    #[test]
    fn fixed_browser_accepts_zoom_wheels_outside_its_native_select_menu() {
        use crate::{panel_zoom, test_egui::DiscardTextures};
        let browser = BrowserPanelState::inert_remote("target", "provider");
        for inside in [false, true] {
            let ctx = egui::Context::default();
            let _ = ctx
                .run_ui(
                    egui::RawInput {
                        events: vec![Event::MouseWheel {
                            source: egui::MouseWheelSource::Unknown,
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(0.0, 4.0),
                            phase: egui::TouchPhase::Move,
                            modifiers: egui::Modifiers::CTRL,
                        }],
                        ..Default::default()
                    },
                    |ui| {
                        panel_zoom::gesture_owner(ui.ctx(), Some(panel_zoom::content_owner(ui.layer_id().id, true)));
                        panel_zoom::resolve_content_owner(ui, inside, false);
                        assert_eq!(
                            wheel_reserved_for_zoom(ui, &browser, egui::Modifiers::CTRL, true),
                            inside
                        );
                    },
                )
                .discard_textures();
        }
    }

    #[test]
    fn wheel_forwarding_matches_egui_for_combined_modifiers() {
        use crate::test_egui::DiscardTextures;

        for modifiers in [
            egui::Modifiers::NONE,
            egui::Modifiers::SHIFT,
            egui::Modifiers::CTRL,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
            egui::Modifiers::MAC_CMD | egui::Modifiers::ALT,
        ] {
            let ctx = egui::Context::default();
            let _ = ctx
                .run_ui(
                    egui::RawInput {
                        events: [egui::TouchPhase::Start, egui::TouchPhase::Move]
                            .map(|phase| Event::MouseWheel {
                                source: egui::MouseWheelSource::Unknown,
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0.0, 20.0),
                                phase,
                                modifiers,
                            })
                            .to_vec(),
                        ..Default::default()
                    },
                    |ui| {
                        let zooms = ui.input(|input| (input.zoom_delta() - 1.0).abs() > f32::EPSILON);
                        let zoom_modifier = ui.ctx().options(|options| options.input_options.zoom_modifier);
                        assert_eq!(
                            crate::panel_zoom::wheel_is_zoom(modifiers, zoom_modifier, false),
                            zooms,
                            "{modifiers:?}"
                        );
                    },
                )
                .discard_textures();
        }
    }

    #[test]
    fn wheel_deltas_follow_the_dom_direction() {
        assert_eq!(cdp_wheel_delta(egui::vec2(2.0, 3.0), 16.0), (-32.0, -48.0));
        assert_eq!(cdp_wheel_delta(egui::vec2(-2.0, -3.0), 16.0), (32.0, 48.0));
    }

    #[test]
    fn pointer_events_keep_their_modifier_snapshots() {
        let shift_click = Event::PointerButton {
            pos: egui::Pos2::ZERO,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::SHIFT,
        };
        let later_unmodified_key = Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        assert_eq!(modifiers_for_event(&shift_click), Some(egui::Modifiers::SHIFT));
        assert_eq!(modifiers_for_event(&later_unmodified_key), Some(egui::Modifiers::NONE));
        assert!(to_browser_modifiers(egui::Modifiers::SHIFT).shift);
        assert!(!to_browser_modifiers(egui::Modifiers::NONE).shift);
    }

    #[test]
    fn simultaneous_button_captures_keep_each_button_down() {
        let mut state = BrowserUiState::default();
        state.captured_clicks[button_index(BrowserButton::Left)] = Some(BrowserPointerClick {
            button: BrowserButton::Left,
            position: egui::Pos2::ZERO,
            time: 1.0,
            count: 1,
        });
        state.captured_clicks[button_index(BrowserButton::Right)] = Some(BrowserPointerClick {
            button: BrowserButton::Right,
            position: egui::Pos2::ZERO,
            time: 1.1,
            count: 1,
        });

        assert_eq!(captured_buttons(&state), BUTTON_LEFT | BUTTON_RIGHT);
        assert!(has_pointer_capture(&state));
        let _ = state.captured_clicks[button_index(BrowserButton::Left)].take();
        assert_eq!(captured_buttons(&state), BUTTON_RIGHT);
    }

    #[test]
    fn button_masks_follow_the_cdp_buttons_bitfield() {
        assert_eq!(button_mask(BrowserButton::Left), 1);
        assert_eq!(button_mask(BrowserButton::Right), 2);
        assert_eq!(button_mask(BrowserButton::Middle), 4);
    }

    #[test]
    fn click_sequence_tracks_button_time_and_position() {
        let first = BrowserPointerClick {
            button: BrowserButton::Left,
            position: egui::pos2(20.0, 30.0),
            time: 10.0,
            count: 1,
        };

        assert_eq!(
            next_click_count(Some(first), BrowserButton::Left, egui::pos2(22.0, 31.0), 10.2, 0.3, 6.0,),
            2
        );
        assert_eq!(
            next_click_count(
                Some(first),
                BrowserButton::Right,
                egui::pos2(22.0, 31.0),
                10.2,
                0.3,
                6.0,
            ),
            1
        );
        assert_eq!(
            next_click_count(Some(first), BrowserButton::Left, egui::pos2(40.0, 30.0), 10.2, 0.3, 6.0,),
            1
        );
        assert_eq!(
            next_click_count(Some(first), BrowserButton::Left, egui::pos2(20.0, 30.0), 10.4, 0.3, 6.0,),
            1
        );
    }
}
