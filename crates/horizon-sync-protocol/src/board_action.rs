use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::agent_model::validate_set_agent_model;
use crate::desktop_targets::validate_open_desktop;
use crate::message_queue::validate_message_queue_action;
use crate::sanitize::{check_owner, clamp_coords, ensure, validate_opt_id};
use crate::{
    ArrangeWorkspaceAction, Attention, BoardAction, BoardActionKind, BrowserEngine, ClosePanelAction,
    CloseWorkspaceAction, CreatePanelAction, CreateWorkspaceAction, FitPanelAction, MAX_BOARD_ACTION_COMMAND_BYTES,
    MAX_LABEL_CHARS, MAX_MACHINE_NAME_BYTES, MAX_MACHINE_PRESET_BYTES, MAX_MACHINE_SESSION_BYTES,
    MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS, MAX_PATH_BYTES, MAX_SYNC_MACHINE_SESSIONS, MAX_SYNC_MACHINES,
    MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, MachineSessionSummary, MachineSummary, MovePanelAction, MoveWorkspaceAction,
    OpenMachinePanelAction, PanelKind, ProtocolValidationError, RenamePanelAction, RenameWorkspaceAction,
    RestartPanelAction, SetBrowserEngineAction, WorkspaceLayoutPreset, sanitize_label, sanitize_path_display,
    validate_sync_id,
};

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Validate a non-secret machine name identifier (`1..=64` ASCII `[A-Za-z0-9._-]`,
/// no leading `-` or `.`).
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidId`] if empty, oversized, or containing disallowed bytes.
pub fn validate_machine_name(raw: &str, field: &'static str) -> VResult {
    let b = raw.as_bytes();
    let is_byte = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-');
    let ok = (1..=MAX_MACHINE_NAME_BYTES).contains(&b.len()) && b[0] != b'-' && b[0] != b'.' && b.iter().all(is_byte);
    ensure(ok, VErr::InvalidId(field))
}

/// Validate a tmux session name (`1..=64` ASCII `[A-Za-z0-9._-]`, no leading `-`).
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidPayload`] or [`ProtocolValidationError::FieldTooLong`].
pub fn validate_machine_session(raw: &str, field: &'static str) -> VResult {
    let b = raw.as_bytes();
    ensure(!b.is_empty(), VErr::InvalidPayload(field))?;
    ensure(
        b.len() <= MAX_MACHINE_SESSION_BYTES,
        VErr::FieldTooLong(field, MAX_MACHINE_SESSION_BYTES),
    )?;
    let is_byte = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-');
    ensure(b[0] != b'-' && b.iter().all(is_byte), VErr::InvalidPayload(field))
}

/// Validate an optional preset identifier (`shell`, `claude`, `codex`, etc.).
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidPayload`] or [`ProtocolValidationError::FieldTooLong`].
pub fn validate_machine_preset(raw: &str, field: &'static str) -> VResult {
    if raw.is_empty() {
        return Ok(());
    }
    let b = raw.as_bytes();
    ensure(
        b.len() <= MAX_MACHINE_PRESET_BYTES,
        VErr::FieldTooLong(field, MAX_MACHINE_PRESET_BYTES),
    )?;
    let is_byte = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-');
    ensure(b[0] != b'-' && b.iter().all(is_byte), VErr::InvalidPayload(field))
}

/// Validate an optional single-line string without control characters.
fn validate_clean_optional_text(raw: &str, max_bytes: usize, field: &'static str) -> VResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    ensure(trimmed.len() <= max_bytes, VErr::FieldTooLong(field, max_bytes))?;
    ensure(!trimmed.chars().any(char::is_control), VErr::InvalidPayload(field))?;
    Ok(trimmed.to_string())
}

/// Clamp a home-side machine timestamp (Unix epoch milliseconds) against
/// `now_ms`.
///
/// Returns `0` when the timestamp is `0` (unknown) or further in the future
/// than [`MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS`].
#[must_use]
pub const fn clamp_machine_timestamp_ms(timestamp_ms: u64, now_ms: u64) -> u64 {
    if timestamp_ms == 0 || timestamp_ms > now_ms.saturating_add(MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS) {
        0
    } else {
        timestamp_ms
    }
}

pub(crate) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

pub(crate) fn sanitize_machines(machines: &mut [MachineSummary], owner: Option<&str>) -> VResult {
    ensure(
        machines.len() <= MAX_SYNC_MACHINES,
        VErr::CountExceeded("machines", machines.len(), MAX_SYNC_MACHINES),
    )?;
    let now_ms = current_unix_ms();
    let mut seen_machines = HashSet::with_capacity(machines.len());
    for machine in machines {
        check_owner(&mut machine.node_id, owner, "machine.node_id")?;
        validate_machine_name(&machine.name, "machine.name")?;
        let uniq = seen_machines.insert((machine.node_id.clone(), machine.name.to_ascii_lowercase()));
        ensure(uniq, VErr::IdentityConflict("machines"))?;
        machine.provider = sanitize_label(&machine.provider, MAX_LABEL_CHARS);
        machine.size = sanitize_label(&machine.size, MAX_LABEL_CHARS);
        machine.place = sanitize_label(&machine.place, MAX_LABEL_CHARS);
        machine.price_per_hour = sanitize_label(&machine.price_per_hour, MAX_LABEL_CHARS);
        machine.folder = sanitize_path_display(&machine.folder);
        machine.status = sanitize_label(&machine.status, MAX_LABEL_CHARS);
        sanitize_machine_sessions(&mut machine.sessions)?;
        machine.started_at_ms = clamp_machine_timestamp_ms(machine.started_at_ms, now_ms);
        machine.last_agent_activity_ms = clamp_machine_timestamp_ms(machine.last_agent_activity_ms, now_ms);
    }
    Ok(())
}

fn sanitize_machine_sessions(sessions: &mut [MachineSessionSummary]) -> VResult {
    ensure(
        sessions.len() <= MAX_SYNC_MACHINE_SESSIONS,
        VErr::CountExceeded("machine.sessions", sessions.len(), MAX_SYNC_MACHINE_SESSIONS),
    )?;
    let mut seen = HashSet::with_capacity(sessions.len());
    for entry in sessions {
        validate_machine_session(&entry.session, "machine.session")?;
        ensure(
            seen.insert(entry.session.clone()),
            VErr::IdentityConflict("machine.sessions"),
        )?;
        entry.attention = Attention::try_from(entry.attention).map_or(0, |v| v as i32);
        entry.agent_kind = PanelKind::try_from(entry.agent_kind).map_or(0, |v| v as i32);
    }
    Ok(())
}

pub(crate) fn sanitize_board_action(mut action: BoardAction) -> VResult<BoardAction> {
    action.action = Some(match action.action {
        Some(BoardActionKind::CreatePanel(a)) => BoardActionKind::CreatePanel(sanitize_create_panel(a)?),
        Some(BoardActionKind::CreateWorkspace(a)) => BoardActionKind::CreateWorkspace(sanitize_create_workspace(a)?),
        Some(BoardActionKind::ClosePanel(a)) => BoardActionKind::ClosePanel(validate_close_panel(a)?),
        Some(BoardActionKind::RenamePanel(a)) => BoardActionKind::RenamePanel(sanitize_rename_panel(a)?),
        Some(BoardActionKind::MovePanel(a)) => BoardActionKind::MovePanel(sanitize_move_panel(a)?),
        Some(BoardActionKind::CloseWorkspace(a)) => BoardActionKind::CloseWorkspace(validate_close_workspace(a)?),
        Some(BoardActionKind::RenameWorkspace(a)) => BoardActionKind::RenameWorkspace(sanitize_rename_workspace(a)?),
        Some(BoardActionKind::MoveWorkspace(a)) => BoardActionKind::MoveWorkspace(sanitize_move_workspace(a)?),
        Some(BoardActionKind::OpenMachinePanel(a)) => {
            BoardActionKind::OpenMachinePanel(sanitize_open_machine_panel(a)?)
        }
        Some(BoardActionKind::FitPanel(a)) => BoardActionKind::FitPanel(validate_fit_panel(a)?),
        Some(BoardActionKind::ArrangeWorkspace(a)) => BoardActionKind::ArrangeWorkspace(validate_arrange_workspace(a)?),
        Some(BoardActionKind::SetAgentModel(a)) => BoardActionKind::SetAgentModel(validate_set_agent_model(a)?),
        Some(BoardActionKind::SetBrowserEngine(a)) => {
            BoardActionKind::SetBrowserEngine(validate_set_browser_engine(a)?)
        }
        Some(BoardActionKind::RestartPanel(a)) => BoardActionKind::RestartPanel(validate_restart_panel(a)?),
        Some(BoardActionKind::OpenDesktop(a)) => BoardActionKind::OpenDesktop(validate_open_desktop(a)?),
        Some(BoardActionKind::MessageQueue(a)) => BoardActionKind::MessageQueue(validate_message_queue_action(a)?),
        None => return Err(VErr::InvalidPayload("board_action")),
    });
    Ok(action)
}

fn sanitize_create_panel(mut a: CreatePanelAction) -> VResult<CreatePanelAction> {
    validate_sync_id(&a.workspace_id, "board_action.create_panel.workspace_id")?;
    a.kind = PanelKind::try_from(a.kind).map_or(0, |v| v as i32);
    a.name = sanitize_label(&a.name, MAX_LABEL_CHARS);
    a.cwd = validate_clean_optional_text(&a.cwd, MAX_PATH_BYTES, "board_action.create_panel.cwd")?;
    a.command = validate_clean_optional_text(
        &a.command,
        MAX_BOARD_ACTION_COMMAND_BYTES,
        "board_action.create_panel.command",
    )?;
    a.browser_engine = BrowserEngine::try_from(a.browser_engine).map_or(0, |v| v as i32);
    Ok(a)
}

fn sanitize_create_workspace(mut a: CreateWorkspaceAction) -> VResult<CreateWorkspaceAction> {
    a.name = sanitize_label(&a.name, MAX_LABEL_CHARS);
    ensure(
        !a.name.is_empty(),
        VErr::InvalidPayload("board_action.create_workspace.name"),
    )?;
    a.cwd = validate_clean_optional_text(&a.cwd, MAX_PATH_BYTES, "board_action.create_workspace.cwd")?;
    Ok(a)
}

fn validate_close_panel(a: ClosePanelAction) -> VResult<ClosePanelAction> {
    validate_sync_id(&a.panel_id, "board_action.close_panel.panel_id")?;
    Ok(a)
}

fn validate_restart_panel(a: RestartPanelAction) -> VResult<RestartPanelAction> {
    validate_sync_id(&a.panel_id, "board_action.restart_panel.panel_id")?;
    Ok(a)
}

fn sanitize_rename_panel(mut a: RenamePanelAction) -> VResult<RenamePanelAction> {
    validate_sync_id(&a.panel_id, "board_action.rename_panel.panel_id")?;
    a.name = sanitize_label(&a.name, MAX_LABEL_CHARS);
    ensure(
        !a.name.is_empty(),
        VErr::InvalidPayload("board_action.rename_panel.name"),
    )?;
    Ok(a)
}

fn sanitize_move_panel(mut a: MovePanelAction) -> VResult<MovePanelAction> {
    validate_sync_id(&a.panel_id, "board_action.move_panel.panel_id")?;
    validate_opt_id(&a.target_workspace_id, "board_action.move_panel.target_workspace_id")?;
    clamp_coords(&mut [&mut a.position_x, &mut a.position_y, &mut a.width, &mut a.height])?;
    ensure(
        a.width >= 0.0 && a.height >= 0.0,
        VErr::InvalidGeometry("board_action.move_panel"),
    )?;
    Ok(a)
}

fn validate_close_workspace(a: CloseWorkspaceAction) -> VResult<CloseWorkspaceAction> {
    validate_sync_id(&a.workspace_id, "board_action.close_workspace.workspace_id")?;
    Ok(a)
}

fn sanitize_rename_workspace(mut a: RenameWorkspaceAction) -> VResult<RenameWorkspaceAction> {
    validate_sync_id(&a.workspace_id, "board_action.rename_workspace.workspace_id")?;
    a.name = sanitize_label(&a.name, MAX_LABEL_CHARS);
    ensure(
        !a.name.is_empty(),
        VErr::InvalidPayload("board_action.rename_workspace.name"),
    )?;
    Ok(a)
}

fn sanitize_move_workspace(mut a: MoveWorkspaceAction) -> VResult<MoveWorkspaceAction> {
    validate_sync_id(&a.workspace_id, "board_action.move_workspace.workspace_id")?;
    clamp_coords(&mut [&mut a.position_x, &mut a.position_y])?;
    Ok(a)
}

fn sanitize_open_machine_panel(mut a: OpenMachinePanelAction) -> VResult<OpenMachinePanelAction> {
    a.machine_name = a.machine_name.trim().to_string();
    validate_machine_name(&a.machine_name, "board_action.open_machine_panel.machine_name")?;
    a.session = a.session.trim().to_string();
    if !a.session.is_empty() {
        validate_machine_session(&a.session, "board_action.open_machine_panel.session")?;
    }
    a.preset = a.preset.trim().to_string();
    validate_machine_preset(&a.preset, "board_action.open_machine_panel.preset")?;
    a.folder = validate_clean_optional_text(&a.folder, MAX_PATH_BYTES, "board_action.open_machine_panel.folder")?;
    validate_opt_id(&a.workspace_id, "board_action.open_machine_panel.workspace_id")?;
    Ok(a)
}

fn validate_fit_panel(a: FitPanelAction) -> VResult<FitPanelAction> {
    validate_sync_id(&a.panel_id, "board_action.fit_panel.panel_id")?;
    if a.release {
        let ok = a.rows <= MAX_TERMINAL_ROWS && a.cols <= MAX_TERMINAL_COLS;
        ensure(ok, VErr::InvalidGeometry("board_action.fit_panel"))?;
    } else {
        let ok = (1..=MAX_TERMINAL_ROWS).contains(&a.rows) && (2..=MAX_TERMINAL_COLS).contains(&a.cols);
        ensure(ok, VErr::InvalidGeometry("board_action.fit_panel"))?;
    }
    Ok(a)
}

fn validate_arrange_workspace(a: ArrangeWorkspaceAction) -> VResult<ArrangeWorkspaceAction> {
    validate_sync_id(&a.workspace_id, "board_action.arrange_workspace.workspace_id")?;
    let valid_layout = matches!(
        WorkspaceLayoutPreset::try_from(a.layout),
        Ok(WorkspaceLayoutPreset::Default
            | WorkspaceLayoutPreset::Rows
            | WorkspaceLayoutPreset::Columns
            | WorkspaceLayoutPreset::Grid)
    );
    ensure(
        valid_layout,
        VErr::InvalidPayload("board_action.arrange_workspace.layout"),
    )?;
    Ok(a)
}

fn validate_set_browser_engine(a: SetBrowserEngineAction) -> VResult<SetBrowserEngineAction> {
    validate_sync_id(&a.panel_id, "board_action.set_browser_engine.panel_id")?;
    let valid_engine = matches!(
        BrowserEngine::try_from(a.engine),
        Ok(BrowserEngine::Chromium | BrowserEngine::Firefox)
    );
    ensure(
        valid_engine,
        VErr::InvalidPayload("board_action.set_browser_engine.engine"),
    )?;
    Ok(a)
}
