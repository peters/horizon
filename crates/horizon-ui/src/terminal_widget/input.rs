use alacritty_terminal::term::TermMode;
use egui::emath::TSTransform;
use egui::{Key, PointerButton, Pos2, Vec2};
use horizon_core::{Panel, PanelId};

mod frame_events;
mod keyboard;
mod routing;
mod selection_drag;
mod viewport_scroll;

use super::super::input;
use super::super::primary_selection::PrimarySelection;

use self::frame_events::{LocalSelectionEventTracker, PointerFrameEvents, pointer_event_targets_rect, transform_pos};
pub(super) use self::keyboard::handle_terminal_keyboard_input;
#[cfg(test)]
pub(crate) use self::keyboard::set_test_stop_guard_now;
pub(crate) use self::keyboard::{SSH_RECONNECT_SHORTCUT, stop_guard_now};
pub(super) use self::routing::pty_mouse_reporting_enabled;
use self::routing::{
    pointer_button_event_needs_handling, pointer_button_opens_osc8_hyperlink, pointer_button_routes_to_pty_mouse,
    pointer_button_starts_local_selection, pointer_motion_routes_to_pty_mouse,
};
pub(crate) use self::selection_drag::TerminalSelectionDragState;
use self::selection_drag::{AutoScrollCadence, CapturedPrimaryGesture, SelectionFrameOutcome};
use self::viewport_scroll::{
    SELECTION_AUTO_SCROLL_INTERVAL, handle_pointer_selection_drag, start_local_selection_at,
    update_pointer_selection_endpoint,
};
use super::grid_viewport::GridViewport;
use super::layout::{SCROLLBAR_HIT_PADDING, TerminalInteraction};
use super::open_target::open_terminal_target;
use super::scroll_state::{TerminalScrollState, VerticalReattach, scroll_rows, set_rows};
use super::scrollbar::{
    horizontal_scrollbar_pointer_to_col0, horizontal_scrollbar_thumb_width, scrollbar_pointer_to_scrollback,
    scrollbar_thumb_height,
};

pub(super) struct PointerSupport<'a> {
    pub viewport: &'a mut GridViewport,
    pub scroll_state: Option<&'a mut TerminalScrollState>,
    pub primary_selection: &'a PrimarySelection,
    pub selection_drag: &'a mut TerminalSelectionDragState,
    pub input_blocked: bool,
    pub input_blocked_triggered: &'a mut bool,
}

struct PointerContext<'a> {
    interaction: &'a TerminalInteraction,
    viewport: GridViewport,
    terminal_mode: TermMode,
    pointer_buttons: input::PointerButtons,
    current_modifiers: egui::Modifiers,
    hovered_point: Option<input::GridPoint>,
    from_global: Option<TSTransform>,
    active_pointer_pos: Option<Pos2>,
    primary_selection: &'a PrimarySelection,
    ui_ctx: egui::Context,
    frame_time: f64,
    input_blocked: bool,
}

pub(super) fn handle_terminal_pointer_input(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    interaction: &TerminalInteraction,
    support: PointerSupport<'_>,
) {
    let panel_id = panel.id;
    let PointerSupport {
        viewport,
        mut scroll_state,
        primary_selection,
        selection_drag,
        input_blocked,
        input_blocked_triggered,
    } = support;
    if interaction.body.clicked() {
        interaction.body.request_focus();
    }

    selection_drag.expire_completed_primary_gesture(ui.ctx().cumulative_frame_nr());
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());

    let pointer_gesture_active =
        selection_drag.active_for(panel_id) || selection_drag.has_primary_gesture_for(panel_id);
    if !should_handle_terminal_pointer(ui, interaction, from_global, pointer_gesture_active) {
        return;
    }

    // Only clone events for the panel that actually needs pointer processing.
    let events: Vec<egui::Event> = ui.input(|input| input.events.clone());
    selection_drag.cancel_interrupted_primary_gesture(
        ui.input(|input| input.pointer.primary_down()),
        has_primary_release(&events),
        events.iter().any(|event| matches!(event, egui::Event::PointerMoved(_))),
    );
    let Some(terminal_mode) = panel.terminal_mut().map(|terminal| terminal.mode()) else {
        return;
    };
    let frame_events = PointerFrameEvents::collect(&events, from_global, interaction.body_hit_rect(), terminal_mode);
    let pointer_buttons = ui.input(|input| input::PointerButtons {
        primary: input.pointer.primary_down(),
        middle: input.pointer.middle_down(),
        secondary: input.pointer.secondary_down(),
    });
    let current_modifiers = ui.input(|input| input.modifiers);
    let active_pointer_pos = ui
        .input(|input| input.pointer.interact_pos())
        .map(|position| transform_pos(from_global, position));
    let hovered_point = interaction
        .body
        .hover_pos()
        .filter(|position| interaction.body_hit_rect().contains(*position))
        .and_then(|position| viewport.cell_at(interaction.layout.body, position));
    let mut pointer_context = PointerContext {
        interaction,
        viewport: *viewport,
        terminal_mode,
        pointer_buttons,
        current_modifiers,
        hovered_point,
        from_global,
        active_pointer_pos,
        primary_selection,
        ui_ctx: ui.ctx().clone(),
        frame_time: ui.input(|input| input.time),
        input_blocked,
    };
    let selection_drag_threshold = ui.ctx().options(|options| options.input_options.max_click_dist);

    let selection_active_at_frame_start = selection_drag.active_for(panel_id);
    let selection_outcome = handle_terminal_body_pointer_actions(
        panel,
        &mut pointer_context,
        &frame_events,
        selection_drag,
        scroll_state.as_deref_mut(),
        selection_drag_threshold,
        input_blocked_triggered,
    );
    let local_scrollback_changed = handle_pointer_events(
        &events,
        panel,
        &mut pointer_context,
        selection_drag,
        scroll_state.as_deref_mut(),
        selection_active_at_frame_start,
        &selection_outcome,
    );
    update_active_selection_after_scrollback(local_scrollback_changed, panel, &pointer_context, selection_drag);
    maybe_copy_selection_to_primary(
        panel,
        interaction,
        primary_selection,
        selection_outcome.copy_completed_selection,
    );

    handle_scrollbar_drag(
        ui,
        panel,
        interaction,
        &mut pointer_context.viewport,
        scroll_state.as_deref_mut(),
    );
    handle_horizontal_scrollbar_drag(ui, interaction, &mut pointer_context.viewport, scroll_state);
    update_hyperlink_hover_cursor(ui, panel, &pointer_context);
    *viewport = pointer_context.viewport;
}

fn update_hyperlink_hover_cursor(ui: &egui::Ui, panel: &Panel, pointer: &PointerContext<'_>) {
    // OSC 8 hyperlinks are plain-clickable; URLs and paths still need Ctrl/Cmd.
    if let Some(point) = pointer.hovered_point
        && let Some(terminal) = panel.terminal()
    {
        let modifiers = ui.input(|input| input.modifiers);
        let has_hyperlink = terminal.has_hyperlink_at_point(point.line, point.column);
        if (pointer_button_opens_osc8_hyperlink(PointerButton::Primary, modifiers) && has_hyperlink)
            || ((modifiers.ctrl || modifiers.command)
                && (has_hyperlink || terminal.clickable_at_point(point.line, point.column).is_some()))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
}

pub(super) fn terminal_may_claim_tab(ui: &egui::Ui, interaction: &TerminalInteraction, is_active_panel: bool) -> bool {
    is_active_panel
        && ui.input(|input| input.key_pressed(Key::Tab))
        && ui
            .memory(egui::Memory::focused)
            .is_none_or(|focused| focused == interaction.body.id)
}

fn update_active_selection_after_scrollback(
    scrollback_changed: bool,
    panel: &mut Panel,
    pointer: &PointerContext<'_>,
    selection_drag: &TerminalSelectionDragState,
) {
    if scrollback_changed
        && selection_drag.active_for(panel.id)
        && pointer.pointer_buttons.primary
        && panel.terminal().is_some_and(horizon_core::Terminal::has_selection)
        && let Some(pos) = pointer
            .active_pointer_pos
            .or_else(|| response_pointer_pos(&pointer.interaction.body))
    {
        update_pointer_selection_endpoint(panel, pos, pointer.interaction.layout.body, &pointer.viewport);
    }
}

fn should_handle_terminal_pointer(
    ui: &egui::Ui,
    interaction: &TerminalInteraction,
    from_global: Option<TSTransform>,
    pointer_gesture_active: bool,
) -> bool {
    // Check cheap interaction-state conditions before cloning the event list.
    // For most panels the pointer is elsewhere, so we exit early and avoid the
    // per-panel Vec<Event> clone entirely.
    let horizontal_bar_active = interaction
        .horizontal_scrollbar
        .as_ref()
        .is_some_and(|sb| response_pointer_pos(sb).is_some() || sb.is_pointer_button_down_on() || sb.clicked());
    response_pointer_pos(&interaction.body).is_some()
        || response_pointer_pos(&interaction.scrollbar).is_some()
        || interaction.body.is_pointer_button_down_on()
        || interaction.scrollbar.is_pointer_button_down_on()
        || interaction.body.drag_stopped_by(PointerButton::Primary)
        || interaction.body.double_clicked()
        || interaction.body.triple_clicked()
        || interaction.body.clicked_by(PointerButton::Middle)
        || interaction.scrollbar.clicked()
        || horizontal_bar_active
        || pointer_gesture_active
        || ui.input(|input| {
            pointer_event_targets_rect(&input.events, from_global, interaction.body_hit_rect())
                || pointer_event_targets_rect(&input.events, from_global, interaction.scrollbar_hit_rect())
                || interaction
                    .horizontal_scrollbar_hit_rect()
                    .is_some_and(|rect| pointer_event_targets_rect(&input.events, from_global, rect))
        })
}

fn handle_pointer_events(
    events: &[egui::Event],
    panel: &mut Panel,
    pointer: &mut PointerContext<'_>,
    selection_drag: &mut TerminalSelectionDragState,
    mut scroll_state: Option<&mut TerminalScrollState>,
    selection_active_at_frame_start: bool,
    selection_outcome: &SelectionFrameOutcome,
) -> bool {
    let mut local_scrollback_changed = false;
    let mut local_selection_events = LocalSelectionEventTracker::new(selection_active_at_frame_start);
    let mut event_pointer_buttons = pointer_buttons_at_frame_start(events, pointer.pointer_buttons);
    let mut event_modifiers = pointer.current_modifiers;
    let body = pointer.interaction.layout.body;
    let body_hit = pointer.interaction.body_hit_rect();
    let frame = pointer.ui_ctx.cumulative_frame_nr();
    for (index, event) in events.iter().enumerate() {
        if let Some(modifiers) = modifiers_for_event(event) {
            event_modifiers = modifiers;
        }
        let pointer_buttons_before_event = event_pointer_buttons;
        update_pointer_buttons_for_event(&mut event_pointer_buttons, event);
        let local_selection_claimed =
            local_selection_events.claims(event, pointer.from_global, body_hit, pointer.terminal_mode);
        match event {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } => {
                let pos = transform_pos(pointer.from_global, *pos);
                let primary_released = *button == PointerButton::Primary && !*pressed;
                if primary_released
                    && selection_drag
                        .primary_gesture_for_event(panel.id, frame, index)
                        .is_some()
                {
                    finish_captured_primary_gesture(panel, pointer, selection_drag, pos, index);
                    continue;
                }
                if local_selection_claimed {
                    if selection_outcome.osc8_replay_index == Some(index)
                        && replay_osc8_press(panel, pointer, selection_drag, pos, *modifiers, index)
                    {
                        continue;
                    }
                    if *pressed && local_scrollback_changed {
                        start_local_selection_at(panel, pointer, pos);
                    } else if local_scrollback_changed && selection_outcome.release_replay_index == Some(index) {
                        update_pointer_selection_endpoint(panel, pos, body, &pointer.viewport);
                        local_scrollback_changed = false;
                    }
                    continue;
                }
                if primary_released {
                    continue;
                }
                if !body_hit.contains(pos)
                    || (*pressed && !body_layer_is_topmost_at(pointer, pos))
                    || !pointer_button_event_needs_handling(pointer.terminal_mode, *button, *pressed, *modifiers)
                {
                    continue;
                }
                if let Some(route) = handle_pointer_button(panel, pointer, pos, *button, *pressed, *modifiers) {
                    selection_drag.capture_primary_gesture(panel.id, route, frame, index);
                }
            }
            egui::Event::PointerMoved(pos) if !local_selection_claimed => {
                handle_pointer_motion(
                    panel,
                    pointer,
                    selection_drag,
                    *pos,
                    pointer_buttons_before_event,
                    event_modifiers,
                    index,
                );
            }
            egui::Event::MouseWheel {
                delta, unit, modifiers, ..
            } => {
                if modifiers.ctrl || modifiers.command {
                    continue;
                }
                if let Some(point) = pointer.hovered_point
                    && let Some(action) = input::wheel_action(
                        *delta,
                        *unit,
                        pointer.viewport.cell,
                        *modifiers,
                        pointer.terminal_mode,
                        point,
                        pointer.viewport.max_col0 > 0,
                    )
                {
                    local_scrollback_changed |= apply_wheel_action(
                        panel,
                        action,
                        pointer.input_blocked,
                        &mut pointer.viewport,
                        scroll_state.as_deref_mut(),
                    );
                }
            }
            _ => {}
        }
    }
    local_scrollback_changed
}

fn apply_wheel_action(
    panel: &mut Panel,
    action: input::WheelAction,
    input_blocked: bool,
    viewport: &mut GridViewport,
    mut scroll_state: Option<&mut TerminalScrollState>,
) -> bool {
    let apply_columns = |columns: i32, viewport: &mut GridViewport, state: Option<&mut TerminalScrollState>| -> bool {
        let Some(state) = state else {
            return false;
        };
        let moved = state.scroll_manual_columns(columns, viewport.max_col0);
        *viewport = viewport.with_col0(state.col0());
        moved
    };
    let apply_rows =
        |panel: &mut Panel, lines: i32, viewport: &mut GridViewport, state: Option<&mut TerminalScrollState>| -> bool {
            let Some(terminal) = panel.terminal_mut() else {
                return false;
            };
            scroll_rows(terminal, state, viewport, lines)
        };

    match action {
        input::WheelAction::Pty(bytes) => {
            if !input_blocked && !bytes.is_empty() {
                panel.write_input(&bytes);
            }
            false
        }
        input::WheelAction::Scrollback(lines) => apply_rows(panel, lines, viewport, scroll_state),
        input::WheelAction::HorizontalColumns(columns) => apply_columns(columns, viewport, scroll_state),
        input::WheelAction::PtyAndHorizontal { pty, columns } => {
            if !input_blocked && !pty.is_empty() {
                panel.write_input(&pty);
            }
            apply_columns(columns, viewport, scroll_state)
        }
        input::WheelAction::ScrollBoth { lines, columns } => {
            let v_moved = apply_rows(panel, lines, viewport, scroll_state.as_deref_mut());
            let h_moved = apply_columns(columns, viewport, scroll_state);
            v_moved || h_moved
        }
    }
}

fn finish_captured_primary_gesture(
    panel: &mut Panel,
    pointer: &PointerContext<'_>,
    selection_drag: &mut TerminalSelectionDragState,
    pos: Pos2,
    event_index: usize,
) {
    let Some(CapturedPrimaryGesture::Pty {
        terminal_mode,
        modifiers,
    }) = selection_drag.finish_primary_gesture(panel.id, pointer.ui_ctx.cumulative_frame_nr(), event_index)
    else {
        return;
    };
    if pointer.input_blocked {
        return;
    }
    let point = pointer.viewport.cell_at_clamped(pointer.interaction.layout.body, pos);
    if let Some(bytes) = input::mouse_button_report(PointerButton::Primary, false, modifiers, terminal_mode, point)
        && !bytes.is_empty()
    {
        panel.write_input(&bytes);
    }
}

fn handle_pointer_motion(
    panel: &mut Panel,
    pointer: &PointerContext<'_>,
    selection_drag: &TerminalSelectionDragState,
    pos: Pos2,
    pointer_buttons: input::PointerButtons,
    modifiers: egui::Modifiers,
    event_index: usize,
) {
    if pointer.input_blocked {
        return;
    }
    let frame = pointer.ui_ctx.cumulative_frame_nr();
    if suppress_unowned_primary_motion(selection_drag, panel.id, pointer_buttons, frame, event_index) {
        return;
    }
    let (terminal_mode, modifiers) = match selection_drag.primary_gesture_for_event(panel.id, frame, event_index) {
        Some(CapturedPrimaryGesture::Pty {
            terminal_mode,
            modifiers,
        }) if pointer_buttons.primary => (terminal_mode, modifiers),
        _ => (pointer.terminal_mode, modifiers),
    };
    let pos = transform_pos(pointer.from_global, pos);
    if pointer.interaction.body_hit_rect().contains(pos)
        && pointer_motion_routes_to_pty_mouse(terminal_mode, pointer_buttons, modifiers)
        && let Some(point) = pointer.viewport.cell_at(pointer.interaction.layout.body, pos)
        && let Some(bytes) = input::mouse_motion_report(pointer_buttons, modifiers, terminal_mode, point)
        && !bytes.is_empty()
        && let Some(terminal) = panel.terminal()
    {
        terminal.write_pointer_motion(&bytes);
    }
}

fn suppress_unowned_primary_motion(
    selection_drag: &TerminalSelectionDragState,
    panel_id: PanelId,
    pointer_buttons: input::PointerButtons,
    frame: u64,
    event_index: usize,
) -> bool {
    pointer_buttons.primary
        && !matches!(
            selection_drag.primary_gesture_for_event(panel_id, frame, event_index),
            Some(CapturedPrimaryGesture::Pty { .. })
        )
}

fn body_layer_is_topmost_at(pointer: &PointerContext<'_>, pos: Pos2) -> bool {
    let global_pos = pointer.from_global.map_or(pos, |transform| transform.inverse() * pos);
    pointer.ui_ctx.layer_id_at(global_pos) == Some(pointer.interaction.body.layer_id)
}

fn pointer_buttons_at_frame_start(
    events: &[egui::Event],
    final_buttons: input::PointerButtons,
) -> input::PointerButtons {
    let mut buttons = final_buttons;
    for event in events.iter().rev() {
        if let egui::Event::PointerButton { button, pressed, .. } = event {
            set_pointer_button_state(&mut buttons, *button, !pressed);
        }
    }
    buttons
}

fn has_primary_release(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::PointerButton {
                button: PointerButton::Primary,
                pressed: false,
                ..
            }
        )
    })
}

fn update_pointer_buttons_for_event(buttons: &mut input::PointerButtons, event: &egui::Event) {
    if let egui::Event::PointerButton { button, pressed, .. } = event {
        set_pointer_button_state(buttons, *button, *pressed);
    }
}

fn set_pointer_button_state(buttons: &mut input::PointerButtons, button: PointerButton, pressed: bool) {
    match button {
        PointerButton::Primary => buttons.primary = pressed,
        PointerButton::Middle => buttons.middle = pressed,
        PointerButton::Secondary => buttons.secondary = pressed,
        PointerButton::Extra1 | PointerButton::Extra2 => {}
    }
}

fn modifiers_for_event(event: &egui::Event) -> Option<egui::Modifiers> {
    match event {
        egui::Event::Key { modifiers, .. }
        | egui::Event::PointerButton { modifiers, .. }
        | egui::Event::MouseWheel { modifiers, .. } => Some(*modifiers),
        _ => None,
    }
}

fn handle_terminal_body_pointer_actions(
    panel: &mut Panel,
    pointer: &mut PointerContext<'_>,
    frame_events: &PointerFrameEvents,
    selection_drag: &mut TerminalSelectionDragState,
    mut scroll_state: Option<&mut TerminalScrollState>,
    selection_drag_threshold: f32,
    input_blocked_triggered: &mut bool,
) -> SelectionFrameOutcome {
    let mut outcome = SelectionFrameOutcome::default();
    let body_pointer_pos = pointer
        .active_pointer_pos
        .or_else(|| response_pointer_pos(&pointer.interaction.body));

    if frame_events
        .body_middle_press_pos
        .is_some_and(|pos| body_layer_is_topmost_at(pointer, pos))
        && !pty_mouse_reporting_enabled(pointer.terminal_mode, pointer.current_modifiers)
        && should_request_primary_paste(PointerButton::Middle, true, pointer.current_modifiers)
    {
        if pointer.input_blocked {
            *input_blocked_triggered = true;
        } else {
            pointer
                .primary_selection
                .request_paste(panel.id, pointer.ui_ctx.clone());
        }
        return outcome;
    }

    if let Some(pos) = frame_events.body_primary_press_pos
        && body_layer_is_topmost_at(pointer, pos)
    {
        outcome.osc8_replay_index = frame_events.osc8_replay_index;
        pointer.interaction.body.request_focus();
        start_local_selection_at(panel, pointer, pos);
        selection_drag.start(panel.id, pos);
    }

    // Collection only retains a release that follows the last local press.
    // A later outside press cannot suppress that completion, while a later
    // in-body press correctly restarts the drag.
    outcome.release_completes_drag =
        selection_drag.active_for(panel.id) && frame_events.primary_release_index.is_some();
    outcome.release_replay_index = outcome
        .release_completes_drag
        .then_some(frame_events.primary_release_index)
        .flatten();

    if selection_drag.active_for(panel.id)
        && !outcome.release_completes_drag
        && pointer.pointer_buttons.primary
        && panel.terminal().is_some_and(horizon_core::Terminal::has_selection)
        && let Some(pos) = body_pointer_pos
    {
        selection_drag.mark_dragged(panel.id, pos, selection_drag_threshold);
        update_active_selection_drag(panel, pointer, selection_drag, scroll_state.as_deref_mut(), pos, true);
    }

    if selection_drag.active_for(panel.id)
        && outcome.release_completes_drag
        && panel.terminal().is_some_and(horizon_core::Terminal::has_selection)
        && let Some(pos) = frame_events.primary_release_pos
    {
        selection_drag.mark_dragged(panel.id, pos, selection_drag_threshold);
        update_active_selection_drag(panel, pointer, selection_drag, scroll_state, pos, false);
    }

    if selection_drag.active_for(panel.id) && (outcome.release_completes_drag || !pointer.pointer_buttons.primary) {
        outcome.copy_completed_selection = selection_drag.finish(panel.id);
    }

    outcome
}

fn update_active_selection_drag(
    panel: &mut Panel,
    pointer: &mut PointerContext<'_>,
    selection_drag: &mut TerminalSelectionDragState,
    scroll_state: Option<&mut TerminalScrollState>,
    pos: Pos2,
    schedule_continuation: bool,
) {
    let body_rect = pointer.interaction.layout.body;
    let outside_vertical = pos.y < body_rect.min.y || pos.y > body_rect.max.y;
    let outside_horizontal = pointer.viewport.max_col0 > 0 && (pos.x < body_rect.min.x || pos.x > body_rect.max.x);
    let outside_body = outside_vertical || outside_horizontal;
    if !outside_body {
        selection_drag.clear_auto_scroll_cadence(panel.id);
        update_pointer_selection_endpoint(panel, pos, body_rect, &pointer.viewport);
        return;
    }

    if let Some(AutoScrollCadence::Waiting(wait)) = selection_drag.auto_scroll_cadence(panel.id, pointer.frame_time) {
        update_pointer_selection_endpoint(panel, pos, body_rect, &pointer.viewport);
        if schedule_continuation {
            pointer.ui_ctx.request_repaint_after(wait);
        }
        return;
    }

    let auto_scrolled = handle_pointer_selection_drag(panel, pos, body_rect, &mut pointer.viewport, scroll_state);
    if auto_scrolled {
        selection_drag.record_auto_scroll(panel.id, pointer.frame_time, SELECTION_AUTO_SCROLL_INTERVAL);
        if schedule_continuation {
            pointer.ui_ctx.request_repaint_after(SELECTION_AUTO_SCROLL_INTERVAL);
        }
    } else {
        selection_drag.clear_auto_scroll_cadence(panel.id);
    }
}

fn handle_pointer_button(
    panel: &mut Panel,
    pointer: &PointerContext<'_>,
    pos: Pos2,
    button: egui::PointerButton,
    pressed: bool,
    modifiers: egui::Modifiers,
) -> Option<CapturedPrimaryGesture> {
    if pressed {
        pointer.interaction.body.request_focus();
    }
    // Ctrl+click / Cmd+click opens URLs, file paths, and OSC 8 hyperlinks
    // regardless of mouse mode.
    if (modifiers.ctrl || modifiers.command)
        && button == egui::PointerButton::Primary
        && pressed
        && let Some(point) = pointer.viewport.cell_at(pointer.interaction.layout.body, pos)
        && let Some(terminal) = panel.terminal()
        && let Some(target) = terminal.clickable_at_point(point.line, point.column)
    {
        open_terminal_target(&pointer.ui_ctx, panel, &target);
        return Some(CapturedPrimaryGesture::Horizon);
    }

    if pressed
        && pointer_button_opens_osc8_hyperlink(button, modifiers)
        && let Some(uri) = osc8_hyperlink_at(panel, pointer, pos)
    {
        open_terminal_target(&pointer.ui_ctx, panel, &uri);
        return Some(CapturedPrimaryGesture::Horizon);
    }

    if pointer_button_starts_local_selection(pointer.terminal_mode, button, pressed, modifiers) {
        start_local_selection_at(panel, pointer, pos);
    } else if !pointer.input_blocked
        && pointer_button_routes_to_pty_mouse(pointer.terminal_mode, button, modifiers)
        && let Some(point) = pointer.viewport.cell_at(pointer.interaction.layout.body, pos)
        && let Some(bytes) = input::mouse_button_report(button, pressed, modifiers, pointer.terminal_mode, point)
        && !bytes.is_empty()
    {
        panel.write_input(&bytes);
        if button == PointerButton::Primary && pressed {
            return Some(CapturedPrimaryGesture::Pty {
                terminal_mode: pointer.terminal_mode,
                modifiers,
            });
        }
    }
    None
}

fn replay_osc8_press(
    panel: &mut Panel,
    pointer: &PointerContext<'_>,
    selection_drag: &mut TerminalSelectionDragState,
    pos: Pos2,
    modifiers: egui::Modifiers,
    event_index: usize,
) -> bool {
    if !body_layer_is_topmost_at(pointer, pos)
        || !pointer_button_opens_osc8_hyperlink(PointerButton::Primary, modifiers)
    {
        return false;
    }
    let Some(uri) = osc8_hyperlink_at(panel, pointer, pos) else {
        return false;
    };
    open_terminal_target(&pointer.ui_ctx, panel, &uri);
    let _ = selection_drag.finish(panel.id);
    if let Some(terminal) = panel.terminal() {
        terminal.clear_selection();
    }
    selection_drag.capture_primary_gesture(
        panel.id,
        CapturedPrimaryGesture::Horizon,
        pointer.ui_ctx.cumulative_frame_nr(),
        event_index,
    );
    true
}

fn osc8_hyperlink_at(panel: &Panel, pointer: &PointerContext<'_>, pos: Pos2) -> Option<String> {
    let point = pointer.viewport.cell_at(pointer.interaction.layout.body, pos)?;
    panel.terminal()?.hyperlink_at_point(point.line, point.column)
}

fn maybe_copy_selection_to_primary(
    panel: &Panel,
    interaction: &TerminalInteraction,
    primary_selection: &PrimarySelection,
    selection_drag_completed: bool,
) {
    if !selection_copy_completed(
        selection_drag_completed || interaction.body.drag_stopped_by(PointerButton::Primary),
        interaction.body.double_clicked(),
        interaction.body.triple_clicked(),
    ) {
        return;
    }

    if let Some(text) = panel.terminal().and_then(horizon_core::Terminal::selection_to_string) {
        primary_selection.copy(&text);
    }
}

fn selection_copy_completed(drag_stopped: bool, double_clicked: bool, triple_clicked: bool) -> bool {
    drag_stopped || double_clicked || triple_clicked
}

fn should_request_primary_paste(button: egui::PointerButton, pressed: bool, modifiers: egui::Modifiers) -> bool {
    cfg!(target_os = "linux")
        && button == egui::PointerButton::Middle
        && pressed
        && !modifiers.ctrl
        && !modifiers.command
}

fn handle_scrollbar_drag(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    interaction: &TerminalInteraction,
    viewport: &mut GridViewport,
    scroll_state: Option<&mut TerminalScrollState>,
) {
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    if (interaction.scrollbar.dragged() || interaction.scrollbar.clicked())
        && let Some(pointer_position) = ui
            .input(|input| input.pointer.interact_pos())
            .map(|position| transform_pos(from_global, position))
        && let Some(terminal) = panel.terminal_mut()
    {
        let history_size = terminal.history_size();
        let scroll_limit = viewport.vertical_scroll_limit(history_size);
        let target_v = scrollbar_pointer_to_scrollback(
            pointer_position,
            interaction.scrollbar.rect.shrink2(Vec2::new(2.0, 2.0)),
            scrollbar_thumb_height(
                interaction.scrollbar.rect.height() - 4.0,
                viewport.visible.rows,
                scroll_limit,
            ),
            scroll_limit,
        );
        let _ = set_rows(
            terminal,
            scroll_state,
            viewport,
            target_v,
            VerticalReattach::IfLandedOnTarget,
        );
    }
}

fn handle_horizontal_scrollbar_drag(
    ui: &mut egui::Ui,
    interaction: &TerminalInteraction,
    viewport: &mut GridViewport,
    scroll_state: Option<&mut TerminalScrollState>,
) {
    let (Some(h_bar), Some(track_rect), Some(state)) = (
        interaction.horizontal_scrollbar.as_ref(),
        interaction.layout.horizontal_scrollbar,
        scroll_state,
    ) else {
        return;
    };
    if viewport.max_col0 == 0 {
        return;
    }
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    if (h_bar.dragged() || h_bar.clicked())
        && let Some(pointer_position) = ui
            .input(|input| input.pointer.interact_pos())
            .map(|position| transform_pos(from_global, position))
    {
        let thumb_width = horizontal_scrollbar_thumb_width(
            h_bar.rect.width() - (2.0 * SCROLLBAR_HIT_PADDING),
            viewport.visible.cols,
            viewport.max_col0,
        );
        let target_col0 =
            horizontal_scrollbar_pointer_to_col0(pointer_position, track_rect, thumb_width, viewport.max_col0);
        let _ = state.set_manual_col0(target_col0, viewport.max_col0);
        *viewport = viewport.with_col0(state.col0());
    }
}

fn response_pointer_pos(response: &egui::Response) -> Option<Pos2> {
    response.interact_pointer_pos().or_else(|| response.hover_pos())
}

#[cfg(test)]
mod mouse_tests;

#[cfg(test)]
mod selection_tests;

#[cfg(test)]
mod tests {
    use super::{
        pointer_buttons_at_frame_start, selection_copy_completed, should_request_primary_paste,
        update_pointer_buttons_for_event,
    };
    use crate::input::PointerButtons;
    use egui::{Event, Modifiers, PointerButton, Pos2};

    #[test]
    fn middle_click_requests_primary_paste_only_on_linux_without_ctrl_or_cmd() {
        assert_eq!(
            should_request_primary_paste(PointerButton::Middle, true, Modifiers::NONE),
            cfg!(target_os = "linux")
        );
    }

    #[test]
    fn middle_click_does_not_request_primary_paste_with_ctrl_or_cmd() {
        assert!(!should_request_primary_paste(
            PointerButton::Middle,
            true,
            Modifiers::CTRL
        ));
        assert!(!should_request_primary_paste(
            PointerButton::Middle,
            true,
            Modifiers::COMMAND
        ));
    }

    #[test]
    fn selection_completion_triggers_primary_copy() {
        assert!(selection_copy_completed(true, false, false));
        assert!(selection_copy_completed(false, true, false));
        assert!(selection_copy_completed(false, false, true));
        assert!(!selection_copy_completed(false, false, false));
    }

    #[test]
    fn event_order_clears_primary_before_move_that_precedes_later_press() {
        let position = Pos2::new(4.0, 4.0);
        let events = [
            Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
            Event::PointerMoved(position),
            Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::ALT,
            },
        ];
        let mut buttons = pointer_buttons_at_frame_start(
            &events,
            PointerButtons {
                primary: true,
                ..PointerButtons::default()
            },
        );
        assert!(buttons.primary);

        update_pointer_buttons_for_event(&mut buttons, &events[0]);
        assert!(
            !buttons.primary,
            "the move between release and press must see the button up"
        );
        update_pointer_buttons_for_event(&mut buttons, &events[1]);
        assert!(!buttons.primary);
        update_pointer_buttons_for_event(&mut buttons, &events[2]);
        assert!(buttons.primary);
    }
}
