use thiserror::Error;

use crate::{
    MAX_BROWSER_COORD, MAX_BROWSER_FRAME_DIM, MAX_BROWSER_FRAME_PIXELS, MAX_BROWSER_KEY_BYTES,
    MAX_BROWSER_PNG_B64_BYTES, MAX_BROWSER_TEXT_BYTES, MAX_BROWSER_URL_BYTES, MAX_COMMAND_BYTES, MAX_ID_BYTES,
    MAX_LABEL_CHARS, MAX_SYNC_LINE_BYTES, MAX_SYNC_PANEL_ANSI_BYTES, MAX_SYNC_PANELS_PER_WORKSPACE,
    MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_TOKEN_BYTES, MAX_SYNC_TOTAL_PANELS, MAX_SYNC_WORKSPACES,
    MAX_TERMINAL_INPUT_B64_BYTES, MIN_SYNC_TOKEN_BYTES, SyncBrowserAction, SyncBrowserFrame, SyncClientCommand,
    SyncEventPayload, SyncPanelKind, SyncPanelSummary, SyncTerminalContent, SyncTerminalDelta, SyncWorkspace,
};

const MAX_SGR_PARAM_BYTES: usize = 48;
const SGR_RESET: &str = "\x1b[0m";

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ProtocolValidationError {
    #[error("invalid identifier for {field}")]
    InvalidId { field: &'static str },
    #[error("authentication token must be {MIN_SYNC_TOKEN_BYTES}..={MAX_SYNC_TOKEN_BYTES} printable ASCII bytes")]
    InvalidToken,
    #[error("workspace count {count} exceeds maximum {MAX_SYNC_WORKSPACES}")]
    TooManyWorkspaces { count: usize },
    #[error("panel count {count} in workspace exceeds maximum {MAX_SYNC_PANELS_PER_WORKSPACE}")]
    TooManyPanelsInWorkspace { count: usize },
    #[error("total panel count {count} exceeds maximum {MAX_SYNC_TOTAL_PANELS}")]
    TooManyTotalPanels { count: usize },
    #[error("non-finite geometry coordinate in {field}")]
    NonFiniteCoordinate { field: &'static str },
    #[error("coordinate out of bounds in {field}")]
    CoordinateOutOfBounds { field: &'static str },
    #[error("terminal delta line count {count} exceeds maximum {MAX_SYNC_SCROLLBACK_LINES}")]
    TooManyTerminalLines { count: usize },
    #[error("terminal delta payload size {bytes} exceeds maximum {MAX_SYNC_PANEL_ANSI_BYTES}")]
    TerminalPayloadTooLarge { bytes: usize },
    #[error("browser frame dimensions {width}x{height} are outside allowed bounds")]
    InvalidBrowserFrameDimensions { width: u32, height: u32 },
    #[error("browser frame payload size {bytes} exceeds maximum {MAX_BROWSER_PNG_B64_BYTES}")]
    BrowserFrameTooLarge { bytes: usize },
    #[error("invalid base64 payload in {field}")]
    InvalidBase64 { field: &'static str },
    #[error("browser URL exceeds maximum {MAX_BROWSER_URL_BYTES} bytes or uses a forbidden scheme")]
    InvalidBrowserUrl,
    #[error("field {field} exceeds maximum length of {max} bytes")]
    FieldTooLong { field: &'static str, max: usize },
}

/// Validate that a token uses bounded, single-line, non-whitespace ASCII bytes.
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidToken`] when outside bounds or containing control/whitespace bytes.
pub fn validate_token_format(token: &str) -> Result<(), ProtocolValidationError> {
    let bytes = token.as_bytes();
    if bytes.len() < MIN_SYNC_TOKEN_BYTES || bytes.len() > MAX_SYNC_TOKEN_BYTES {
        return Err(ProtocolValidationError::InvalidToken);
    }
    if bytes.iter().any(|b| !b.is_ascii_graphic()) {
        return Err(ProtocolValidationError::InvalidToken);
    }
    Ok(())
}

/// Validate a wire identifier (`1..=MAX_ID_BYTES`, ASCII `[A-Za-z0-9._:-]`, not starting with `'-'`).
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidId`] if empty, too long, or containing disallowed bytes.
pub fn validate_sync_id(raw: &str, field: &'static str) -> Result<(), ProtocolValidationError> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_ID_BYTES || bytes[0] == b'-' {
        return Err(ProtocolValidationError::InvalidId { field });
    }
    let valid = bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if !valid {
        return Err(ProtocolValidationError::InvalidId { field });
    }
    Ok(())
}

/// Strip all control characters, collapse line breaks/tabs to spaces, trim outer whitespace,
/// and cap at `max_chars` Unicode scalar values.
#[must_use]
pub fn sanitize_label(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(max_chars));
    let mut count = 0;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        if matches!(ch, '\n' | '\r' | '\t') {
            cleaned.push(' ');
            count += 1;
        } else if !ch.is_control() {
            cleaned.push(ch);
            count += 1;
        }
    }
    cleaned.trim().to_string()
}

/// Strip dangerous terminal control sequences (OSC 52 clipboard writes, OSC titles,
/// DSR queries, cursor/mode mutations, C0/C1 controls) while preserving printable
/// Unicode text, tabs, and bounded SGR color/attribute CSI sequences (`\x1b[...m`).
#[must_use]
pub fn sanitize_ansi_sgr_line(raw: &str) -> String {
    let budget = MAX_SYNC_LINE_BYTES.saturating_sub(SGR_RESET.len());
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().min(MAX_SYNC_LINE_BYTES));
    let mut saw_sgr = false;
    let mut idx = 0;

    while idx < bytes.len() {
        if bytes[idx] == 0x1b {
            let Some(&next) = bytes.get(idx + 1) else {
                break;
            };
            match next {
                b'[' => {
                    let params_start = idx + 2;
                    let mut scan = params_start;
                    while scan < bytes.len() && (bytes[scan].is_ascii_digit() || bytes[scan] == b';') {
                        scan += 1;
                    }
                    let param_len = scan - params_start;
                    if scan < bytes.len() && bytes[scan] == b'm' && param_len <= MAX_SGR_PARAM_BYTES {
                        let seq_len = (scan + 1) - idx;
                        if out.len() + seq_len > budget {
                            break;
                        }
                        if let Ok(seq) = std::str::from_utf8(&bytes[idx..=scan]) {
                            out.push_str(seq);
                            saw_sgr = seq != SGR_RESET;
                        }
                        idx = scan + 1;
                    } else {
                        // Skip non-SGR CSI sequence through its final byte (0x40..=0x7E).
                        while scan < bytes.len() && !(0x40..=0x7e).contains(&bytes[scan]) {
                            scan += 1;
                        }
                        idx = (scan + 1).min(bytes.len());
                    }
                }
                b']' | b'P' | b'_' | b'^' | b'X' => {
                    // Skip OSC, DCS, APC, PM, SOS string sequences until BEL (0x07) or ST (ESC \).
                    idx += 2;
                    while idx < bytes.len() {
                        if bytes[idx] == 0x07 {
                            idx += 1;
                            break;
                        }
                        if bytes[idx] == 0x1b && bytes.get(idx + 1) == Some(&b'\\') {
                            idx += 2;
                            break;
                        }
                        idx += 1;
                    }
                }
                _ => {
                    // Skip standalone 2-byte ESC sequence.
                    idx = (idx + 2).min(bytes.len());
                }
            }
            continue;
        }

        let Some(ch) = raw.get(idx..).and_then(|tail| tail.chars().next()) else {
            idx += 1;
            continue;
        };
        let ch_len = ch.len_utf8();
        if ch == '\t' || !ch.is_control() {
            if out.len() + ch_len > budget {
                break;
            }
            out.push(ch);
        }
        idx += ch_len;
    }

    if saw_sgr && !out.ends_with(SGR_RESET) {
        out.push_str(SGR_RESET);
    }
    out
}

/// Sanitize every line and drop oldest entries so the buffer stays within both
/// [`MAX_SYNC_SCROLLBACK_LINES`] and [`MAX_SYNC_PANEL_ANSI_BYTES`].
#[must_use]
pub fn sanitize_and_cap_scrollback(lines: Vec<String>) -> Vec<String> {
    let skip_lines = lines.len().saturating_sub(MAX_SYNC_SCROLLBACK_LINES);
    let mut sanitized: Vec<String> = lines
        .into_iter()
        .skip(skip_lines)
        .map(|line| sanitize_ansi_sgr_line(&line))
        .collect();

    let mut total_bytes: usize = sanitized.iter().map(String::len).sum();
    if total_bytes > MAX_SYNC_PANEL_ANSI_BYTES {
        let mut drop_prefix = 0;
        for line in &sanitized {
            if total_bytes <= MAX_SYNC_PANEL_ANSI_BYTES {
                break;
            }
            total_bytes = total_bytes.saturating_sub(line.len());
            drop_prefix += 1;
        }
        sanitized.drain(0..drop_prefix);
    }
    sanitized
}

/// Check that a browser navigation URL is bounded, free of control bytes, and uses
/// only `http://`, `https://`, or `about:blank`.
#[must_use]
pub fn is_safe_browser_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_BROWSER_URL_BYTES {
        return false;
    }
    if trimmed.chars().any(char::is_control) {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Validate and sanitize an incoming `SyncEventPayload` before persistence or rendering.
///
/// # Errors
/// Returns a [`ProtocolValidationError`] when structural or size bounds are violated.
pub fn validate_and_sanitize_event_payload(
    payload: SyncEventPayload,
) -> Result<SyncEventPayload, ProtocolValidationError> {
    match payload {
        SyncEventPayload::BoardUpdated { workspaces } => sanitize_board_updated(workspaces),
        SyncEventPayload::TerminalFull { content } => {
            validate_sync_id(&content.panel_id, "terminal.panel_id")?;
            Ok(SyncEventPayload::TerminalFull {
                content: SyncTerminalContent {
                    panel_id: content.panel_id,
                    rev: content.rev,
                    lines: sanitize_and_cap_scrollback(content.lines),
                },
            })
        }
        SyncEventPayload::TerminalDelta { delta } => sanitize_terminal_delta_payload(delta),
        SyncEventPayload::BrowserFrame { frame } => sanitize_browser_frame_payload(frame),
        SyncEventPayload::PanelRemoved { panel_id } => {
            validate_sync_id(&panel_id, "panel_removed.panel_id")?;
            Ok(SyncEventPayload::PanelRemoved { panel_id })
        }
    }
}

fn sanitize_board_updated(workspaces: Vec<SyncWorkspace>) -> Result<SyncEventPayload, ProtocolValidationError> {
    if workspaces.len() > MAX_SYNC_WORKSPACES {
        return Err(ProtocolValidationError::TooManyWorkspaces {
            count: workspaces.len(),
        });
    }
    let mut total_panels = 0usize;
    let mut cleaned_workspaces = Vec::with_capacity(workspaces.len());
    for ws in workspaces {
        validate_sync_id(&ws.id, "workspace.id")?;
        if !ws.position[0].is_finite() || !ws.position[1].is_finite() {
            return Err(ProtocolValidationError::NonFiniteCoordinate {
                field: "workspace.position",
            });
        }
        if ws.panels.len() > MAX_SYNC_PANELS_PER_WORKSPACE {
            return Err(ProtocolValidationError::TooManyPanelsInWorkspace { count: ws.panels.len() });
        }
        total_panels = total_panels.saturating_add(ws.panels.len());
        if total_panels > MAX_SYNC_TOTAL_PANELS {
            return Err(ProtocolValidationError::TooManyTotalPanels { count: total_panels });
        }

        let mut cleaned_panels = Vec::with_capacity(ws.panels.len());
        for panel in ws.panels {
            cleaned_panels.push(sanitize_panel_summary(panel, &ws.id)?);
        }

        let ws_name = sanitize_label(&ws.name, MAX_LABEL_CHARS);
        cleaned_workspaces.push(SyncWorkspace {
            id: ws.id,
            name: if ws_name.is_empty() {
                "Workspace".to_string()
            } else {
                ws_name
            },
            color_idx: ws.color_idx,
            position: [
                ws.position[0].clamp(-1_000_000.0, 1_000_000.0),
                ws.position[1].clamp(-1_000_000.0, 1_000_000.0),
            ],
            layout: ws
                .layout
                .map(|layout| sanitize_label(&layout, 32))
                .filter(|s| !s.is_empty()),
            active: ws.active,
            panels: cleaned_panels,
        });
    }
    Ok(SyncEventPayload::BoardUpdated {
        workspaces: cleaned_workspaces,
    })
}

fn sanitize_terminal_delta_payload(delta: SyncTerminalDelta) -> Result<SyncEventPayload, ProtocolValidationError> {
    validate_sync_id(&delta.panel_id, "terminal_delta.panel_id")?;
    if delta.lines.len() > MAX_SYNC_SCROLLBACK_LINES {
        return Err(ProtocolValidationError::TooManyTerminalLines {
            count: delta.lines.len(),
        });
    }
    let mut sanitized_lines = Vec::with_capacity(delta.lines.len());
    let mut total_bytes = 0usize;
    for line in delta.lines {
        let clean = sanitize_ansi_sgr_line(&line);
        total_bytes = total_bytes.saturating_add(clean.len());
        if total_bytes > MAX_SYNC_PANEL_ANSI_BYTES {
            return Err(ProtocolValidationError::TerminalPayloadTooLarge { bytes: total_bytes });
        }
        sanitized_lines.push(clean);
    }
    Ok(SyncEventPayload::TerminalDelta {
        delta: SyncTerminalDelta {
            panel_id: delta.panel_id,
            base_rev: delta.base_rev,
            rev: delta.rev,
            dropped_top: delta.dropped_top.min(MAX_SYNC_SCROLLBACK_LINES),
            replace_from: delta.replace_from.min(MAX_SYNC_SCROLLBACK_LINES),
            lines: sanitized_lines,
        },
    })
}

fn sanitize_browser_frame_payload(frame: SyncBrowserFrame) -> Result<SyncEventPayload, ProtocolValidationError> {
    validate_sync_id(&frame.panel_id, "browser_frame.panel_id")?;
    if frame.width == 0
        || frame.height == 0
        || frame.width > MAX_BROWSER_FRAME_DIM
        || frame.height > MAX_BROWSER_FRAME_DIM
        || u64::from(frame.width).saturating_mul(u64::from(frame.height)) > MAX_BROWSER_FRAME_PIXELS
    {
        return Err(ProtocolValidationError::InvalidBrowserFrameDimensions {
            width: frame.width,
            height: frame.height,
        });
    }
    if frame.png_b64.is_empty() || frame.png_b64.len() > MAX_BROWSER_PNG_B64_BYTES {
        return Err(ProtocolValidationError::BrowserFrameTooLarge {
            bytes: frame.png_b64.len(),
        });
    }
    if !is_plausible_base64(&frame.png_b64) {
        return Err(ProtocolValidationError::InvalidBase64 {
            field: "browser_frame.png_b64",
        });
    }
    let clean_url = sanitize_url_display(&frame.url);
    let clean_title = sanitize_label(&frame.title, MAX_LABEL_CHARS);
    Ok(SyncEventPayload::BrowserFrame {
        frame: SyncBrowserFrame {
            panel_id: frame.panel_id,
            rev: frame.rev,
            width: frame.width,
            height: frame.height,
            png_b64: frame.png_b64,
            url: clean_url,
            title: clean_title,
        },
    })
}

/// Validate and sanitize an incoming `SyncClientCommand` before forwarding or executing.
///
/// # Errors
/// Returns a [`ProtocolValidationError`] when command IDs, sizes, coordinates, or URLs violate bounds.
pub fn validate_and_sanitize_client_command(
    command: SyncClientCommand,
) -> Result<SyncClientCommand, ProtocolValidationError> {
    match command {
        SyncClientCommand::TerminalInput {
            command_id,
            panel_id,
            data_b64,
            expected_rev,
        } => {
            validate_sync_id(&command_id, "command_id")?;
            validate_sync_id(&panel_id, "panel_id")?;
            if data_b64.is_empty() || data_b64.len() > MAX_TERMINAL_INPUT_B64_BYTES {
                return Err(ProtocolValidationError::FieldTooLong {
                    field: "terminal_input.data_b64",
                    max: MAX_TERMINAL_INPUT_B64_BYTES,
                });
            }
            if !is_plausible_base64(&data_b64) {
                return Err(ProtocolValidationError::InvalidBase64 {
                    field: "terminal_input.data_b64",
                });
            }
            Ok(SyncClientCommand::TerminalInput {
                command_id,
                panel_id,
                data_b64,
                expected_rev,
            })
        }
        SyncClientCommand::CreatePanel {
            command_id,
            workspace_id,
            kind,
            command,
            name,
        } => {
            validate_sync_id(&command_id, "command_id")?;
            if !workspace_id.is_empty() {
                validate_sync_id(&workspace_id, "workspace_id")?;
            }
            if let Some(ref cmd_str) = command {
                if cmd_str.len() > MAX_COMMAND_BYTES {
                    return Err(ProtocolValidationError::FieldTooLong {
                        field: "create_panel.command",
                        max: MAX_COMMAND_BYTES,
                    });
                }
                if kind == SyncPanelKind::Browser && !is_safe_browser_url(cmd_str) {
                    return Err(ProtocolValidationError::InvalidBrowserUrl);
                }
            }
            let clean_name = name
                .map(|raw| sanitize_label(&raw, MAX_LABEL_CHARS))
                .filter(|s| !s.is_empty());
            Ok(SyncClientCommand::CreatePanel {
                command_id,
                workspace_id,
                kind,
                command,
                name: clean_name,
            })
        }
        SyncClientCommand::CreateWorkspace { command_id, name } => {
            validate_sync_id(&command_id, "command_id")?;
            let clean = sanitize_label(&name, MAX_LABEL_CHARS);
            Ok(SyncClientCommand::CreateWorkspace {
                command_id,
                name: if clean.is_empty() {
                    "Workspace".to_string()
                } else {
                    clean
                },
            })
        }
        SyncClientCommand::BrowserAction {
            command_id,
            panel_id,
            browser_action,
        } => {
            validate_sync_id(&command_id, "command_id")?;
            validate_sync_id(&panel_id, "panel_id")?;
            let validated_action = validate_browser_action(browser_action)?;
            Ok(SyncClientCommand::BrowserAction {
                command_id,
                panel_id,
                browser_action: validated_action,
            })
        }
    }
}

fn sanitize_panel_summary(
    panel: SyncPanelSummary,
    expected_ws_id: &str,
) -> Result<SyncPanelSummary, ProtocolValidationError> {
    validate_sync_id(&panel.id, "panel.id")?;
    if !panel.workspace_id.is_empty() {
        validate_sync_id(&panel.workspace_id, "panel.workspace_id")?;
    }
    if !panel.position[0].is_finite()
        || !panel.position[1].is_finite()
        || !panel.size[0].is_finite()
        || !panel.size[1].is_finite()
    {
        return Err(ProtocolValidationError::NonFiniteCoordinate { field: "panel.layout" });
    }
    let clean_name = sanitize_label(&panel.name, MAX_LABEL_CHARS);
    let clean_title = sanitize_label(&panel.title, MAX_LABEL_CHARS);
    let clean_url = panel
        .browser_url
        .map(|u| sanitize_url_display(&u))
        .filter(|u| !u.is_empty());
    let clean_handoff = panel
        .handoff_reason
        .map(|r| sanitize_label(&r, MAX_LABEL_CHARS))
        .filter(|r| !r.is_empty());

    Ok(SyncPanelSummary {
        id: panel.id,
        workspace_id: if panel.workspace_id.is_empty() {
            expected_ws_id.to_string()
        } else {
            panel.workspace_id
        },
        name: if clean_name.is_empty() {
            "Panel".to_string()
        } else {
            clean_name
        },
        title: clean_title,
        kind: panel.kind,
        attention: panel.attention,
        rev: panel.rev,
        rows: panel.rows.clamp(1, 500),
        cols: panel.cols.clamp(2, 1000),
        position: [
            panel.position[0].clamp(-1_000_000.0, 1_000_000.0),
            panel.position[1].clamp(-1_000_000.0, 1_000_000.0),
        ],
        size: [panel.size[0].clamp(160.0, 8192.0), panel.size[1].clamp(120.0, 8192.0)],
        line_count: panel.line_count.min(MAX_SYNC_SCROLLBACK_LINES),
        browser_url: clean_url,
        browser_loading: panel.browser_loading,
        handoff_reason: clean_handoff,
    })
}

fn validate_browser_action(action: SyncBrowserAction) -> Result<SyncBrowserAction, ProtocolValidationError> {
    match action {
        SyncBrowserAction::Navigate { url } => {
            if !is_safe_browser_url(&url) {
                return Err(ProtocolValidationError::InvalidBrowserUrl);
            }
            Ok(SyncBrowserAction::Navigate {
                url: url.trim().to_string(),
            })
        }
        SyncBrowserAction::Back | SyncBrowserAction::Forward | SyncBrowserAction::Reload => Ok(action),
        SyncBrowserAction::HandoffDone => Ok(SyncBrowserAction::HandoffDone),
        SyncBrowserAction::Click { x, y, button } => {
            check_coord(x, "click.x")?;
            check_coord(y, "click.y")?;
            Ok(SyncBrowserAction::Click { x, y, button })
        }
        SyncBrowserAction::PointerDown { x, y, button } => {
            check_coord(x, "pointer_down.x")?;
            check_coord(y, "pointer_down.y")?;
            Ok(SyncBrowserAction::PointerDown { x, y, button })
        }
        SyncBrowserAction::PointerMove { x, y } => {
            check_coord(x, "pointer_move.x")?;
            check_coord(y, "pointer_move.y")?;
            Ok(SyncBrowserAction::PointerMove { x, y })
        }
        SyncBrowserAction::PointerUp { x, y, button } => {
            check_coord(x, "pointer_up.x")?;
            check_coord(y, "pointer_up.y")?;
            Ok(SyncBrowserAction::PointerUp { x, y, button })
        }
        SyncBrowserAction::Wheel { x, y, dx, dy } => {
            check_coord(x, "wheel.x")?;
            check_coord(y, "wheel.y")?;
            check_coord(dx, "wheel.dx")?;
            check_coord(dy, "wheel.dy")?;
            Ok(SyncBrowserAction::Wheel { x, y, dx, dy })
        }
        SyncBrowserAction::Text { text } => {
            if text.len() > MAX_BROWSER_TEXT_BYTES {
                return Err(ProtocolValidationError::FieldTooLong {
                    field: "browser_action.text",
                    max: MAX_BROWSER_TEXT_BYTES,
                });
            }
            let filtered: String = text.chars().filter(|ch| !ch.is_control() || *ch == '\n').collect();
            Ok(SyncBrowserAction::Text { text: filtered })
        }
        SyncBrowserAction::Key { key } => {
            if key.is_empty() || key.len() > MAX_BROWSER_KEY_BYTES || key.chars().any(char::is_control) {
                return Err(ProtocolValidationError::FieldTooLong {
                    field: "browser_action.key",
                    max: MAX_BROWSER_KEY_BYTES,
                });
            }
            Ok(SyncBrowserAction::Key { key })
        }
        SyncBrowserAction::Resize { width, height } => {
            if width == 0 || height == 0 || width > MAX_BROWSER_FRAME_DIM || height > MAX_BROWSER_FRAME_DIM {
                return Err(ProtocolValidationError::InvalidBrowserFrameDimensions { width, height });
            }
            Ok(SyncBrowserAction::Resize { width, height })
        }
    }
}

fn check_coord(val: f32, field: &'static str) -> Result<(), ProtocolValidationError> {
    if !val.is_finite() {
        return Err(ProtocolValidationError::NonFiniteCoordinate { field });
    }
    if val.abs() > MAX_BROWSER_COORD {
        return Err(ProtocolValidationError::CoordinateOutOfBounds { field });
    }
    Ok(())
}

fn sanitize_url_display(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_BROWSER_URL_BYTES));
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_BROWSER_URL_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

fn is_plausible_base64(raw: &str) -> bool {
    !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_ansi_sgr_preserves_colors_and_strips_osc_52_and_queries() {
        let hostile = "\x1b[0;1;32mOK\x1b[0m\x1b]52;c;cHduZWR=\x07\x1b[6n\x1b]0;spoof\x1b\\ tail\x00\x07";
        let clean = sanitize_ansi_sgr_line(hostile);
        assert_eq!(clean, "\x1b[0;1;32mOK\x1b[0m tail");
    }

    #[test]
    fn sanitize_ansi_sgr_closes_open_style_when_truncated() {
        let long = format!("\x1b[31m{}", "x".repeat(MAX_SYNC_LINE_BYTES + 200));
        let clean = sanitize_ansi_sgr_line(&long);
        assert!(clean.len() <= MAX_SYNC_LINE_BYTES);
        assert!(clean.ends_with("\x1b[0m"));
    }

    #[test]
    fn browser_url_validation_rejects_javascript_and_control_bytes() {
        assert!(is_safe_browser_url("https://example.com/path?q=1"));
        assert!(is_safe_browser_url("http://127.0.0.1:8080"));
        assert!(is_safe_browser_url("about:blank"));
        assert!(!is_safe_browser_url("javascript:alert(1)"));
        assert!(!is_safe_browser_url("file:///etc/passwd"));
        assert!(!is_safe_browser_url("data:text/html,<h1>hi</h1>"));
        assert!(!is_safe_browser_url("https://example.com/\nheader"));
    }

    #[test]
    fn event_validation_rejects_oversized_browser_frame_and_sanitizes_labels() {
        let bad_frame = SyncEventPayload::BrowserFrame {
            frame: SyncBrowserFrame {
                panel_id: "p1".to_string(),
                rev: 1,
                width: 8192,
                height: 8192,
                png_b64: "AAAA".to_string(),
                url: "https://example.com".to_string(),
                title: "Example".to_string(),
            },
        };
        assert!(matches!(
            validate_and_sanitize_event_payload(bad_frame),
            Err(ProtocolValidationError::InvalidBrowserFrameDimensions { .. })
        ));

        let dirty_ws = SyncEventPayload::BoardUpdated {
            workspaces: vec![SyncWorkspace {
                id: "ws-1".to_string(),
                name: "  main\x07\nws  ".to_string(),
                color_idx: 0,
                position: [0.0, 0.0],
                layout: None,
                active: true,
                panels: Vec::new(),
            }],
        };
        let SyncEventPayload::BoardUpdated { workspaces } =
            validate_and_sanitize_event_payload(dirty_ws).expect("valid")
        else {
            panic!("expected BoardUpdated");
        };
        assert_eq!(workspaces[0].name, "main ws");
    }
}
