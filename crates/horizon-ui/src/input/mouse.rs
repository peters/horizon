use alacritty_terminal::term::TermMode;
use egui::{Modifiers, MouseWheelUnit, PointerButton, Vec2};

use super::keyboard::control_modifier;
use super::{GridPoint, PointerButtons};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WheelAction {
    Pty(Vec<u8>),
    Scrollback(i32),
    /// Horizontal viewport scroll in whole columns: positive moves right
    /// (increases `col0`), negative moves left (decreases `col0`).
    HorizontalColumns(i32),
    /// Vertical alternate-scroll arrows to the PTY combined with horizontal
    /// viewport scroll when horizontal overflow is active.
    PtyAndHorizontal {
        pty: Vec<u8>,
        columns: i32,
    },
    /// Simultaneous vertical scrollback and horizontal column scroll.
    ScrollBoth {
        lines: i32,
        columns: i32,
    },
}

pub fn mouse_button_report(
    button: PointerButton,
    pressed: bool,
    modifiers: Modifiers,
    mode: TermMode,
    point: GridPoint,
) -> Option<Vec<u8>> {
    if modifiers.shift || !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }

    let code = match button {
        PointerButton::Primary => 0,
        PointerButton::Middle => 1,
        PointerButton::Secondary => 2,
        PointerButton::Extra1 | PointerButton::Extra2 => return None,
    };

    Some(mouse_report(code, pressed, modifiers, mode, point))
}

pub fn mouse_motion_report(
    buttons: PointerButtons,
    modifiers: Modifiers,
    mode: TermMode,
    point: GridPoint,
) -> Option<Vec<u8>> {
    if modifiers.shift || !mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG) {
        return None;
    }

    let code = if buttons.primary {
        Some(32)
    } else if buttons.middle {
        Some(33)
    } else if buttons.secondary {
        Some(34)
    } else if mode.contains(TermMode::MOUSE_MOTION) {
        Some(35)
    } else {
        None
    }?;

    Some(mouse_report(code, true, modifiers, mode, point))
}

pub fn wheel_action(
    delta: Vec2,
    unit: MouseWheelUnit,
    cell_size: Vec2,
    modifiers: Modifiers,
    mode: TermMode,
    point: GridPoint,
    has_horizontal_overflow: bool,
) -> Option<WheelAction> {
    let vertical = discrete_scroll_steps(delta.y, unit, cell_size.y);
    let horizontal = discrete_scroll_steps(delta.x, unit, cell_size.x);

    if vertical == 0 && horizontal == 0 {
        return None;
    }

    let mouse_mode = mode.intersects(TermMode::MOUSE_MODE);
    let alt_scroll = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL);

    // 1. Mouse reporting on (no Shift): program gets both axes.
    if !modifiers.shift && mouse_mode {
        let mut bytes = Vec::new();
        append_wheel_reports(&mut bytes, vertical, horizontal, modifiers, mode, point);
        return Some(WheelAction::Pty(bytes));
    }

    // 2. Alternate screen + alternate scroll (no Shift): vertical sends up/down
    // arrows; horizontal scrolls view columns when overflow exists, or sends
    // left/right arrows otherwise.
    if !modifiers.shift && alt_scroll {
        if !has_horizontal_overflow {
            let mut bytes = Vec::new();
            append_alternate_scroll(&mut bytes, vertical, horizontal);
            return Some(WheelAction::Pty(bytes));
        }
        let columns = horizontal.saturating_neg();
        if vertical != 0 {
            let mut bytes = Vec::new();
            append_alternate_scroll(&mut bytes, vertical, 0);
            return if columns != 0 {
                Some(WheelAction::PtyAndHorizontal { pty: bytes, columns })
            } else {
                Some(WheelAction::Pty(bytes))
            };
        }
        return Some(WheelAction::HorizontalColumns(columns));
    }

    // 3. Shift + wheel under mouse reporting or alternate scroll: vertical is
    // local scrollback bypass; a native horizontal delta moves columns when H.
    if modifiers.shift && (mouse_mode || alt_scroll) {
        let columns = if has_horizontal_overflow {
            horizontal.saturating_neg()
        } else {
            0
        };
        return combine_local_scroll(vertical, columns);
    }

    // 4. Shift + vertical-only wheel outside mouse/alt-scroll with H: view columns.
    if modifiers.shift && has_horizontal_overflow && horizontal == 0 && vertical != 0 {
        return Some(WheelAction::HorizontalColumns(vertical.saturating_neg()));
    }

    // 5. Plain horizontal delta with H -> view columns; vertical -> scrollback.
    let columns = if has_horizontal_overflow {
        horizontal.saturating_neg()
    } else {
        0
    };
    combine_local_scroll(vertical, columns)
}

fn combine_local_scroll(lines: i32, columns: i32) -> Option<WheelAction> {
    match (lines != 0, columns != 0) {
        (true, true) => Some(WheelAction::ScrollBoth { lines, columns }),
        (true, false) => Some(WheelAction::Scrollback(lines)),
        (false, true) => Some(WheelAction::HorizontalColumns(columns)),
        (false, false) => None,
    }
}

fn append_wheel_reports(
    bytes: &mut Vec<u8>,
    vertical: i32,
    horizontal: i32,
    modifiers: Modifiers,
    mode: TermMode,
    point: GridPoint,
) {
    let vertical_code = if vertical > 0 { 64 } else { 65 };
    for _ in 0..vertical.unsigned_abs() {
        bytes.extend(mouse_report(vertical_code, true, modifiers, mode, point));
    }

    let horizontal_code = if horizontal > 0 { 66 } else { 67 };
    for _ in 0..horizontal.unsigned_abs() {
        bytes.extend(mouse_report(horizontal_code, true, modifiers, mode, point));
    }
}

fn append_alternate_scroll(bytes: &mut Vec<u8>, vertical: i32, horizontal: i32) {
    let vertical_code = if vertical > 0 { b'A' } else { b'B' };
    for _ in 0..vertical.unsigned_abs() {
        bytes.extend_from_slice(b"\x1bO");
        bytes.push(vertical_code);
    }

    let horizontal_code = if horizontal > 0 { b'D' } else { b'C' };
    for _ in 0..horizontal.unsigned_abs() {
        bytes.extend_from_slice(b"\x1bO");
        bytes.push(horizontal_code);
    }
}

fn mouse_report(button: u8, pressed: bool, modifiers: Modifiers, mode: TermMode, point: GridPoint) -> Vec<u8> {
    let mut code = button;
    if modifiers.shift {
        code += 4;
    }
    if modifiers.alt {
        code += 8;
    }
    if control_modifier(modifiers) {
        code += 16;
    }

    if mode.contains(TermMode::SGR_MOUSE) {
        let suffix = if pressed { 'M' } else { 'm' };
        return format!("\x1b[<{};{};{}{}", code, point.column + 1, point.line + 1, suffix).into_bytes();
    }

    let button = if pressed { code } else { 3 + code };
    let max_point = if mode.contains(TermMode::UTF8_MOUSE) { 2015 } else { 223 };
    let point = if pressed {
        point
    } else {
        GridPoint {
            line: point.line.min(max_point - 1),
            column: point.column.min(max_point - 1),
        }
    };
    normal_mouse_report(point, button, mode.contains(TermMode::UTF8_MOUSE))
}

fn normal_mouse_report(point: GridPoint, button: u8, utf8: bool) -> Vec<u8> {
    let max_point = if utf8 { 2015 } else { 223 };
    if point.line >= max_point || point.column >= max_point {
        return Vec::new();
    }

    let mut bytes = vec![b'\x1b', b'[', b'M', 32 + button];
    append_mouse_position(&mut bytes, point.column, utf8);
    append_mouse_position(&mut bytes, point.line, utf8);
    bytes
}

fn append_mouse_position(bytes: &mut Vec<u8>, position: usize, utf8: bool) {
    if utf8 && position >= 95 {
        let encoded = 32 + 1 + position;
        let first = 0xC0 + encoded / 64;
        let second = 0x80 + (encoded & 63);
        bytes.push(u8::try_from(first).unwrap_or(u8::MAX));
        bytes.push(u8::try_from(second).unwrap_or(u8::MAX));
        return;
    }

    bytes.push(32 + 1 + u8::try_from(position).unwrap_or(u8::MAX));
}

fn discrete_scroll_steps(delta: f32, unit: MouseWheelUnit, cell_extent: f32) -> i32 {
    if !delta.is_finite() {
        return 0;
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    match unit {
        MouseWheelUnit::Line | MouseWheelUnit::Page => delta.round().clamp(i32::MIN as f32, i32::MAX as f32) as i32,
        MouseWheelUnit::Point => {
            if !cell_extent.is_finite() || cell_extent <= 0.0 {
                return 0;
            }
            (delta / cell_extent).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
        }
    }
}
