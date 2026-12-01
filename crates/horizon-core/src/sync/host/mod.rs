mod worker;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use browserctl_core::frames::FrameData;
use horizon_sync_protocol::{
    MAX_LABEL_CHARS, MAX_SYNC_PANELS_PER_WORKSPACE, MAX_SYNC_TOTAL_PANELS, MAX_SYNC_WORKSPACES, SyncAttention,
    SyncClientCommand, SyncPanelKind, is_safe_browser_url, sanitize_label, validate_and_sanitize_client_command,
};

use self::worker::host_worker_loop;
use super::browser_bridge::sync_action_to_commands;
use super::{
    SyncConfig, SyncConfigError, SyncTickOutcome, SyncWake, derive_fast_panel_attention, from_sync_panel_kind,
    noop_sync_wake, to_sync_panel_kind,
};
use crate::Attention;
use crate::board::Board;
use crate::panel::{Panel, PanelKind, PanelOptions};
use crate::terminal::SyncTermHandle;

const MAX_DECODED_TERMINAL_INPUT_BYTES: usize = 12_288;

#[derive(Clone)]
pub(super) struct HostBoardMeta {
    pub(super) workspaces: Vec<HostWorkspaceMeta>,
}

#[derive(Clone)]
pub(super) struct HostWorkspaceMeta {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) color_idx: usize,
    pub(super) position: [f32; 2],
    pub(super) layout: Option<String>,
    pub(super) active: bool,
    pub(super) panels: Vec<HostPanelMeta>,
}

#[derive(Clone)]
pub(super) struct HostPanelMeta {
    pub(super) id: String,
    pub(super) workspace_id: String,
    pub(super) name: String,
    pub(super) title: String,
    pub(super) kind: SyncPanelKind,
    pub(super) base_attention: SyncAttention,
    pub(super) check_tail_prompt: bool,
    pub(super) rows: u16,
    pub(super) cols: u16,
    pub(super) position: [f32; 2],
    pub(super) size: [f32; 2],
    pub(super) browser_url: Option<String>,
    pub(super) browser_loading: bool,
    pub(super) handoff_reason: Option<String>,
    pub(super) term_handle: Option<SyncTermHandle>,
}

#[derive(PartialEq)]
struct UiWorkspaceSignature {
    id: String,
    name: String,
    color_idx: usize,
    position: [f32; 2],
    layout: Option<String>,
    active: bool,
    panels: Vec<UiPanelSignature>,
}

#[derive(PartialEq)]
struct UiPanelSignature {
    id: String,
    workspace_id: String,
    name: String,
    title: String,
    kind: SyncPanelKind,
    base_attention: SyncAttention,
    check_tail_prompt: bool,
    rows: u16,
    cols: u16,
    position: [f32; 2],
    size: [f32; 2],
    browser_url: Option<String>,
    browser_loading: bool,
    handoff_reason: Option<String>,
}

#[derive(Clone)]
pub(super) struct PendingBrowserFrame {
    pub(super) panel_id: String,
    pub(super) frame_seq: u64,
    pub(super) frame: Arc<FrameData>,
    pub(super) url: String,
    pub(super) title: String,
}

pub(super) struct PendingCommandResult {
    pub(super) conn_epoch: u64,
    pub(super) command_id: String,
    pub(super) accepted: bool,
    pub(super) reason: Option<String>,
}

#[derive(Default)]
pub(super) struct HostMailbox {
    pub(super) board_meta: Option<HostBoardMeta>,
    pub(super) browser_frames: HashMap<String, PendingBrowserFrame>,
    pub(super) command_results: Vec<PendingCommandResult>,
    pub(super) inbound_commands: VecDeque<(u64, SyncClientCommand)>,
    pub(super) terminal_revs: HashMap<String, u64>,
    pub(super) force_full_sync: bool,
}

pub struct SyncHost {
    host_name: String,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    mailbox: Arc<Mutex<HostMailbox>>,
    last_ui_signature: Vec<UiWorkspaceSignature>,
    last_browser_seqs: HashMap<String, u64>,
    seeded_meta: bool,
}

impl SyncHost {
    /// Validate `config` and start a `SyncHost` worker with `wake`.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start(config: SyncConfig, wake: SyncWake) -> Result<Self, SyncConfigError> {
        config.validate()?;
        Ok(Self::start_validated(config, wake))
    }

    /// Validate `config` and start a headless `SyncHost` worker.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start_headless(config: SyncConfig) -> Result<Self, SyncConfigError> {
        Self::try_start(config, noop_sync_wake())
    }

    #[must_use]
    pub(super) fn start_validated(config: SyncConfig, wake: SyncWake) -> Self {
        let connected = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let mailbox = Arc::new(Mutex::new(HostMailbox::default()));

        let connected_flag = Arc::clone(&connected);
        let stop_flag = Arc::clone(&stop);
        let worker_mailbox = Arc::clone(&mailbox);
        let host_name = sanitize_label(&config.device_name, MAX_LABEL_CHARS);
        let resolved_host_name = if host_name.is_empty() {
            "Horizon Host".to_string()
        } else {
            host_name
        };

        if let Err(error) = std::thread::Builder::new()
            .name("horizon-sync-host".to_string())
            .spawn(move || {
                host_worker_loop(&config, &worker_mailbox, &connected_flag, &stop_flag, &wake);
            })
        {
            tracing::warn!("failed to spawn Horizon Sync host worker thread: {error}");
        }

        Self {
            host_name: resolved_host_name,
            connected,
            stop,
            mailbox,
            last_ui_signature: Vec::new(),
            last_browser_seqs: HashMap::new(),
            seeded_meta: false,
        }
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn status_label(&self) -> String {
        if self.is_online() {
            format!("Sync Host \u{25CF} {} (Online)", self.host_name)
        } else {
            format!("Sync Host \u{25CB} {} (Reconnecting)", self.host_name)
        }
    }

    pub fn tick(&mut self, board: &mut Board) -> SyncTickOutcome {
        self.tick_with_attention(board, |_| Attention::Idle)
    }

    /// Lightweight O(panels) UI-thread pass: executes inbound client commands and
    /// publishes cheap panel metadata + `Arc` handles to the background worker.
    /// Zero `Term` locks, cell scans, or diffing occur on the UI thread.
    pub fn tick_with_attention(
        &mut self,
        board: &mut Board,
        panel_attention: impl Fn(&Panel) -> Attention,
    ) -> SyncTickOutcome {
        let mut outcome = SyncTickOutcome::default();
        let (inbound, terminal_revs) = {
            let mut guard = self.mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (std::mem::take(&mut guard.inbound_commands), guard.terminal_revs.clone())
        };

        let mut cmd_results = Vec::with_capacity(inbound.len());
        let mut force_full = false;
        for (conn_epoch, cmd) in inbound {
            let raw_id = sanitize_label(cmd.command_id(), MAX_LABEL_CHARS);
            let (accepted, reason, changed) = match validate_and_sanitize_client_command(cmd) {
                Ok(valid_cmd) => self.apply_client_command(board, valid_cmd, &terminal_revs, &mut force_full),
                Err(err) => (false, Some(err.to_string()), false),
            };
            if changed {
                outcome.layout_changed = true;
            }
            cmd_results.push(PendingCommandResult {
                conn_epoch,
                command_id: raw_id,
                accepted,
                reason,
            });
        }

        let new_browser_frames = self.collect_new_browser_frames(board);
        let signature = build_ui_signature(board, &panel_attention);
        let meta_changed = !self.seeded_meta || signature != self.last_ui_signature || force_full;

        if meta_changed || !new_browser_frames.is_empty() || !cmd_results.is_empty() {
            let maybe_meta = meta_changed.then(|| build_host_board_meta(board, &panel_attention));
            let mut guard = self.mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(meta) = maybe_meta {
                guard.board_meta = Some(meta);
                self.last_ui_signature = signature;
                self.seeded_meta = true;
            }
            if force_full {
                guard.force_full_sync = true;
            }
            for bf in new_browser_frames {
                guard.browser_frames.insert(bf.panel_id.clone(), bf);
            }
            guard.command_results.extend(cmd_results);
        }

        outcome
    }

    fn collect_new_browser_frames(&mut self, board: &Board) -> Vec<PendingBrowserFrame> {
        let mut out = Vec::new();
        self.last_browser_seqs
            .retain(|id, _| board.panels.iter().any(|p| !p.transient && &p.local_id == id));

        for panel in board.panels.iter().filter(|p| !p.transient).take(MAX_SYNC_TOTAL_PANELS) {
            let Some(browser) = panel.browser() else {
                continue;
            };
            let Some(frame) = browser.frame_slot.latest() else {
                continue;
            };
            if self.last_browser_seqs.get(&panel.local_id).copied() != Some(frame.seq) {
                self.last_browser_seqs.insert(panel.local_id.clone(), frame.seq);
                out.push(PendingBrowserFrame {
                    panel_id: panel.local_id.clone(),
                    frame_seq: frame.seq,
                    frame,
                    url: browser.display_url().to_string(),
                    title: sanitize_label(&browser.title, MAX_LABEL_CHARS),
                });
            }
        }
        out
    }

    fn apply_client_command(
        &self,
        board: &mut Board,
        cmd: SyncClientCommand,
        terminal_revs: &HashMap<String, u64>,
        force_full: &mut bool,
    ) -> (bool, Option<String>, bool) {
        let _ = self;
        match cmd {
            SyncClientCommand::TerminalInput {
                panel_id,
                data_b64,
                expected_rev,
                ..
            } => apply_terminal_input_cmd(board, &panel_id, &data_b64, expected_rev, terminal_revs),
            SyncClientCommand::CreateWorkspace { name, .. } => {
                if board.workspaces.len() >= MAX_SYNC_WORKSPACES {
                    return (false, Some("maximum workspace count reached".to_string()), false);
                }
                let clean = sanitize_label(&name, MAX_LABEL_CHARS);
                let ws_name = if clean.is_empty() { "Workspace" } else { &clean };
                let _ = board.create_workspace(ws_name);
                *force_full = true;
                (true, None, true)
            }
            SyncClientCommand::CreatePanel {
                workspace_id,
                kind,
                command,
                name,
                ..
            } => apply_create_panel_cmd(board, &workspace_id, kind, command, name, force_full),
            SyncClientCommand::BrowserAction {
                panel_id,
                browser_action,
                ..
            } => apply_browser_action_cmd(board, &panel_id, &browser_action),
        }
    }
}

impl Drop for SyncHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn build_ui_signature(board: &Board, panel_attention: &impl Fn(&Panel) -> Attention) -> Vec<UiWorkspaceSignature> {
    let mut remaining = MAX_SYNC_TOTAL_PANELS;
    board
        .workspaces
        .iter()
        .take(MAX_SYNC_WORKSPACES)
        .map(|ws| {
            let limit = remaining.min(MAX_SYNC_PANELS_PER_WORKSPACE);
            let panels: Vec<UiPanelSignature> = ws
                .panels
                .iter()
                .filter_map(|pid| board.panel(*pid))
                .filter(|p| !p.transient)
                .take(limit)
                .map(|p| {
                    let (base_attention, check_tail_prompt) = derive_fast_panel_attention(p, panel_attention(p));
                    let (rows, cols) = p.terminal().map_or((0, 0), |t| (t.rows(), t.cols()));
                    UiPanelSignature {
                        id: p.local_id.clone(),
                        workspace_id: ws.local_id.clone(),
                        name: sanitize_label(&p.title, MAX_LABEL_CHARS),
                        title: sanitize_label(&p.display_title(), MAX_LABEL_CHARS),
                        kind: to_sync_panel_kind(p.kind),
                        base_attention,
                        check_tail_prompt,
                        rows,
                        cols,
                        position: p.layout.position,
                        size: p.layout.size,
                        browser_url: p.browser().map(|b| b.display_url().to_string()),
                        browser_loading: p.browser().is_some_and(|b| b.loading),
                        handoff_reason: p
                            .browser()
                            .and_then(|b| b.handoff_reason.as_deref())
                            .map(|r| sanitize_label(r, MAX_LABEL_CHARS)),
                    }
                })
                .collect();
            remaining = remaining.saturating_sub(panels.len());
            UiWorkspaceSignature {
                id: ws.local_id.clone(),
                name: sanitize_label(&ws.name, MAX_LABEL_CHARS),
                color_idx: ws.color_idx,
                position: ws.position,
                layout: ws.layout.map(|l| format!("{l:?}")),
                active: board.active_workspace == Some(ws.id),
                panels,
            }
        })
        .collect()
}

fn build_host_board_meta(board: &Board, panel_attention: &impl Fn(&Panel) -> Attention) -> HostBoardMeta {
    let mut remaining = MAX_SYNC_TOTAL_PANELS;
    let workspaces = board
        .workspaces
        .iter()
        .take(MAX_SYNC_WORKSPACES)
        .map(|ws| {
            let limit = remaining.min(MAX_SYNC_PANELS_PER_WORKSPACE);
            let panels: Vec<HostPanelMeta> = ws
                .panels
                .iter()
                .filter_map(|pid| board.panel(*pid))
                .filter(|p| !p.transient)
                .take(limit)
                .map(|p| {
                    let (base_attention, check_tail_prompt) = derive_fast_panel_attention(p, panel_attention(p));
                    let (rows, cols, term_handle) = p
                        .terminal()
                        .map_or((0, 0, None), |t| (t.rows(), t.cols(), Some(t.sync_term_handle())));
                    HostPanelMeta {
                        id: p.local_id.clone(),
                        workspace_id: ws.local_id.clone(),
                        name: sanitize_label(&p.title, MAX_LABEL_CHARS),
                        title: sanitize_label(&p.display_title(), MAX_LABEL_CHARS),
                        kind: to_sync_panel_kind(p.kind),
                        base_attention,
                        check_tail_prompt,
                        rows,
                        cols,
                        position: p.layout.position,
                        size: p.layout.size,
                        browser_url: p.browser().map(|b| b.display_url().to_string()),
                        browser_loading: p.browser().is_some_and(|b| b.loading),
                        handoff_reason: p
                            .browser()
                            .and_then(|b| b.handoff_reason.as_deref())
                            .map(|r| sanitize_label(r, MAX_LABEL_CHARS)),
                        term_handle,
                    }
                })
                .collect();
            remaining = remaining.saturating_sub(panels.len());
            HostWorkspaceMeta {
                id: ws.local_id.clone(),
                name: sanitize_label(&ws.name, MAX_LABEL_CHARS),
                color_idx: ws.color_idx,
                position: ws.position,
                layout: ws.layout.map(|l| format!("{l:?}")),
                active: board.active_workspace == Some(ws.id),
                panels,
            }
        })
        .collect();
    HostBoardMeta { workspaces }
}

fn apply_terminal_input_cmd(
    board: &mut Board,
    panel_id: &str,
    data_b64: &str,
    expected_rev: Option<u64>,
    terminal_revs: &HashMap<String, u64>,
) -> (bool, Option<String>, bool) {
    if let Some(expected) = expected_rev {
        let current = terminal_revs.get(panel_id).copied().unwrap_or(1);
        if current != expected {
            return (
                false,
                Some(format!(
                    "panel changed before input arrived (expected rev {expected}, now {current})"
                )),
                false,
            );
        }
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data_b64) else {
        return (false, Some("invalid base64 terminal input".to_string()), false);
    };
    if bytes.is_empty() || bytes.len() > MAX_DECODED_TERMINAL_INPUT_BYTES {
        return (false, Some("terminal input exceeds size limit".to_string()), false);
    }
    let Some(pid) = board.panels.iter().find(|p| p.local_id == panel_id).map(|p| p.id) else {
        return (false, Some("panel not found on host".to_string()), false);
    };
    if let Some(panel) = board.panel_mut(pid) {
        panel.write_input(&bytes);
        return (true, None, false);
    }
    (false, Some("panel unavailable".to_string()), false)
}

fn apply_create_panel_cmd(
    board: &mut Board,
    workspace_id: &str,
    kind: SyncPanelKind,
    command: Option<String>,
    name: Option<String>,
    force_full: &mut bool,
) -> (bool, Option<String>, bool) {
    if board.panels.len() >= MAX_SYNC_TOTAL_PANELS {
        return (false, Some("maximum panel count reached".to_string()), false);
    }
    let ws_id = board
        .workspace_id_by_local_id(workspace_id)
        .or(board.active_workspace)
        .unwrap_or_else(|| board.create_workspace("Synced"));
    if board
        .workspace(ws_id)
        .is_some_and(|w| w.panels.len() >= MAX_SYNC_PANELS_PER_WORKSPACE)
    {
        return (
            false,
            Some("maximum panel count in workspace reached".to_string()),
            false,
        );
    }
    let panel_kind = from_sync_panel_kind(kind);
    let (launch_cmd, launch_args) = match (panel_kind, command) {
        (PanelKind::Browser, Some(url)) => {
            if !is_safe_browser_url(&url) {
                return (false, Some("unsafe browser URL rejected".to_string()), false);
            }
            (Some(url), Vec::new())
        }
        (PanelKind::Browser, None) => (Some("https://example.com".to_string()), Vec::new()),
        (PanelKind::Command, Some(shell_line)) => (Some("/bin/sh".to_string()), vec!["-lc".to_string(), shell_line]),
        (_, other) => (other, Vec::new()),
    };
    let clean_name = name
        .map(|n| sanitize_label(&n, MAX_LABEL_CHARS))
        .filter(|n| !n.is_empty());
    let opts = PanelOptions {
        kind: panel_kind,
        command: launch_cmd,
        args: launch_args,
        name: clean_name.clone(),
        name_is_custom: clean_name.as_ref().map(|_| true),
        ..PanelOptions::default()
    };
    match board.create_panel(opts, ws_id) {
        Ok(_) => {
            *force_full = true;
            (true, None, true)
        }
        Err(error) => (false, Some(error.to_string()), false),
    }
}

fn apply_browser_action_cmd(
    board: &mut Board,
    panel_id: &str,
    browser_action: &horizon_sync_protocol::SyncBrowserAction,
) -> (bool, Option<String>, bool) {
    let Some(pid) = board.panels.iter().find(|p| p.local_id == panel_id).map(|p| p.id) else {
        return (false, Some("browser panel not found on host".to_string()), false);
    };
    let Some(browser) = board.panel_mut(pid).and_then(Panel::browser_mut) else {
        return (false, Some("panel is not a browser".to_string()), false);
    };
    if let horizon_sync_protocol::SyncBrowserAction::Navigate { url } = browser_action {
        if !is_safe_browser_url(url) {
            return (false, Some("unsafe browser URL rejected".to_string()), false);
        }
        let ok = browser.submit_navigation(url);
        return (ok, (!ok).then(|| "browser navigation rejected".to_string()), false);
    }
    let commands = sync_action_to_commands(browser_action);
    if commands.is_empty() {
        return (false, Some("browser action rejected".to_string()), false);
    }
    let mut ok = true;
    for c in commands {
        ok &= browser.try_send(c);
    }
    (ok, (!ok).then(|| "browser command rejected".to_string()), false)
}
