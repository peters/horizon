mod worker;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use browserctl_core::frames::FrameData;
use horizon_sync_protocol::{
    MAX_LABEL_CHARS, MAX_SYNC_PANELS_PER_WORKSPACE, MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_TOTAL_PANELS,
    MAX_SYNC_WORKSPACES, SyncClientCommand, SyncEventPayload, SyncPanelSummary, SyncTerminalContent, SyncWorkspace,
    compute_terminal_delta, is_safe_browser_url, sanitize_label, validate_and_sanitize_client_command,
};

use self::worker::host_worker_loop;
use super::browser_bridge::sync_action_to_commands;
use super::{
    SyncConfig, SyncConfigError, SyncTickOutcome, SyncWake, derive_panel_attention, from_sync_panel_kind,
    noop_sync_wake, to_sync_panel_kind,
};
use crate::Attention;
use crate::board::Board;
use crate::panel::{Panel, PanelKind, PanelOptions};

const TERMINAL_POLL_INTERVAL: Duration = Duration::from_millis(100);
const BROWSER_FRAME_INTERVAL: Duration = Duration::from_millis(160);
const MIN_COALESCE_DELAY: Duration = Duration::from_millis(16);
const MAX_DECODED_TERMINAL_INPUT_BYTES: usize = 12_288;

pub(super) enum WorkerOutbound {
    Updates(Vec<SyncEventPayload>),
    BrowserFrameRaw {
        panel_id: String,
        rev: u64,
        frame: Arc<FrameData>,
        url: String,
        title: String,
    },
    CommandResult {
        command_id: String,
        accepted: bool,
        reason: Option<String>,
    },
    ForceFullResyncAck,
}

pub(super) enum WorkerInbound {
    Connected,
    Command(SyncClientCommand),
}

struct TrackedTerminal {
    rev: u64,
    lines: Vec<String>,
    last_scan: Instant,
}

struct TrackedBrowser {
    rev: u64,
    frame_seq: u64,
    last_push: Instant,
}

pub struct SyncHost {
    host_name: String,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    out_tx: mpsc::SyncSender<WorkerOutbound>,
    in_rx: mpsc::Receiver<WorkerInbound>,
    last_board_snapshot: Vec<SyncWorkspace>,
    terminals: HashMap<String, TrackedTerminal>,
    browsers: HashMap<String, TrackedBrowser>,
    dirty_terminals: HashSet<String>,
    dirty_browsers: HashSet<String>,
    known_panels: HashSet<String>,
    force_full_sync: bool,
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
        let (out_tx, out_rx) = mpsc::sync_channel::<WorkerOutbound>(256);
        let (in_tx, in_rx) = mpsc::sync_channel::<WorkerInbound>(128);

        let connected_flag = Arc::clone(&connected);
        let stop_flag = Arc::clone(&stop);
        let host_name = sanitize_label(&config.device_name, MAX_LABEL_CHARS);
        let resolved_host_name = if host_name.is_empty() {
            "Horizon Host".to_string()
        } else {
            host_name
        };

        if let Err(error) = std::thread::Builder::new()
            .name("horizon-sync-host".to_string())
            .spawn(move || {
                host_worker_loop(&config, &out_rx, &in_tx, &connected_flag, &stop_flag, &wake);
            })
        {
            tracing::warn!("failed to spawn Horizon Sync host worker thread: {error}");
        }

        Self {
            host_name: resolved_host_name,
            connected,
            stop,
            out_tx,
            in_rx,
            last_board_snapshot: Vec::new(),
            terminals: HashMap::new(),
            browsers: HashMap::new(),
            dirty_terminals: HashSet::new(),
            dirty_browsers: HashSet::new(),
            known_panels: HashSet::new(),
            force_full_sync: true,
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

    pub fn tick_with_attention(
        &mut self,
        board: &mut Board,
        panel_attention: impl Fn(&Panel) -> Attention,
    ) -> SyncTickOutcome {
        let mut outcome = SyncTickOutcome::default();

        while let Ok(inbound) = self.in_rx.try_recv() {
            match inbound {
                WorkerInbound::Connected => {
                    self.force_full_sync = true;
                    let _ = self.out_tx.try_send(WorkerOutbound::ForceFullResyncAck);
                }
                WorkerInbound::Command(cmd) => {
                    let raw_id = sanitize_label(cmd.command_id(), MAX_LABEL_CHARS);
                    let (accepted, reason, changed) = match validate_and_sanitize_client_command(cmd) {
                        Ok(valid_cmd) => self.apply_client_command(board, valid_cmd),
                        Err(err) => (false, Some(err.to_string()), false),
                    };
                    if changed {
                        outcome.layout_changed = true;
                    }
                    let _ = self.out_tx.try_send(WorkerOutbound::CommandResult {
                        command_id: raw_id,
                        accepted,
                        reason,
                    });
                }
            }
        }

        // Record recent output even while offline so the first online pass or
        // throttled follow-up never misses terminal activity.
        for panel in &board.panels {
            if !panel.transient && panel.had_recent_output() && panel.terminal().is_some() {
                self.dirty_terminals.insert(panel.local_id.clone());
            }
        }

        if !self.is_online() {
            return outcome;
        }

        let now = Instant::now();
        let mut updates = Vec::new();
        let mut live_panel_ids = HashSet::new();
        let mut next_followup: Option<Duration> = None;

        for panel in board.panels.iter().filter(|p| !p.transient).take(MAX_SYNC_TOTAL_PANELS) {
            live_panel_ids.insert(panel.local_id.clone());
            if let Some(wait) = self.scan_panel_output(panel, now, &mut updates) {
                next_followup = Some(next_followup.map_or(wait, |cur| cur.min(wait)));
            }
        }

        for old_id in self.known_panels.difference(&live_panel_ids) {
            self.terminals.remove(old_id);
            self.browsers.remove(old_id);
            self.dirty_terminals.remove(old_id);
            self.dirty_browsers.remove(old_id);
            updates.push(SyncEventPayload::PanelRemoved {
                panel_id: old_id.clone(),
            });
        }
        self.known_panels = live_panel_ids;

        let snapshot = self.build_workspace_snapshot(board, &panel_attention);
        if self.force_full_sync || snapshot != self.last_board_snapshot {
            self.last_board_snapshot.clone_from(&snapshot);
            updates.insert(0, SyncEventPayload::BoardUpdated { workspaces: snapshot });
        }
        self.force_full_sync = false;

        if !updates.is_empty() {
            let _ = self.out_tx.try_send(WorkerOutbound::Updates(updates));
        }

        outcome.next_repaint_after = next_followup;
        outcome
    }

    fn scan_panel_output(
        &mut self,
        panel: &Panel,
        now: Instant,
        updates: &mut Vec<SyncEventPayload>,
    ) -> Option<Duration> {
        if let Some(terminal) = panel.terminal() {
            return self.scan_terminal_panel(&panel.local_id, terminal, now, updates);
        }
        self.scan_browser_panel(panel, now)
    }

    fn scan_terminal_panel(
        &mut self,
        local_id: &str,
        terminal: &crate::terminal::Terminal,
        now: Instant,
        updates: &mut Vec<SyncEventPayload>,
    ) -> Option<Duration> {
        let is_new = !self.terminals.contains_key(local_id);
        let is_dirty = self.dirty_terminals.contains(local_id);
        let elapsed = self
            .terminals
            .get(local_id)
            .map(|t| now.saturating_duration_since(t.last_scan));

        let due = self.force_full_sync || is_new || (is_dirty && elapsed.is_none_or(|dt| dt >= TERMINAL_POLL_INTERVAL));

        if due {
            self.dirty_terminals.remove(local_id);
            let (lines, _) = terminal.ansi_styled_lines(MAX_SYNC_SCROLLBACK_LINES);
            match self.terminals.get_mut(local_id) {
                Some(tracked) if !self.force_full_sync => {
                    tracked.last_scan = now;
                    if tracked.lines != lines {
                        tracked.rev = tracked.rev.wrapping_add(1);
                        let delta = compute_terminal_delta(local_id, &tracked.lines, &lines, tracked.rev);
                        tracked.lines = lines;
                        updates.push(SyncEventPayload::TerminalDelta { delta });
                    }
                }
                _ => {
                    let next_rev = self.terminals.get(local_id).map_or(1, |t| t.rev.wrapping_add(1));
                    self.terminals.insert(
                        local_id.to_string(),
                        TrackedTerminal {
                            rev: next_rev,
                            lines: lines.clone(),
                            last_scan: now,
                        },
                    );
                    updates.push(SyncEventPayload::TerminalFull {
                        content: SyncTerminalContent {
                            panel_id: local_id.to_string(),
                            rev: next_rev,
                            lines,
                        },
                    });
                }
            }
            return None;
        }
        if is_dirty && let Some(dt) = elapsed {
            return Some(TERMINAL_POLL_INTERVAL.saturating_sub(dt).max(MIN_COALESCE_DELAY));
        }
        None
    }

    fn scan_browser_panel(&mut self, panel: &Panel, now: Instant) -> Option<Duration> {
        let browser = panel.browser()?;
        let frame = browser.frame_slot.latest()?;
        let has_new_frame = self
            .browsers
            .get(&panel.local_id)
            .is_none_or(|tracked| tracked.frame_seq != frame.seq);
        if has_new_frame {
            self.dirty_browsers.insert(panel.local_id.clone());
        }
        let is_dirty = self.dirty_browsers.contains(&panel.local_id);
        let elapsed = self
            .browsers
            .get(&panel.local_id)
            .map(|b| now.saturating_duration_since(b.last_push));

        if self.force_full_sync || (is_dirty && elapsed.is_none_or(|dt| dt >= BROWSER_FRAME_INTERVAL)) {
            self.dirty_browsers.remove(&panel.local_id);
            let next_rev = self.browsers.get(&panel.local_id).map_or(1, |b| b.rev.wrapping_add(1));
            self.browsers.insert(
                panel.local_id.clone(),
                TrackedBrowser {
                    rev: next_rev,
                    frame_seq: frame.seq,
                    last_push: now,
                },
            );
            let _ = self.out_tx.try_send(WorkerOutbound::BrowserFrameRaw {
                panel_id: panel.local_id.clone(),
                rev: next_rev,
                frame,
                url: browser.display_url().to_string(),
                title: sanitize_label(&browser.title, MAX_LABEL_CHARS),
            });
            return None;
        }

        if is_dirty && let Some(dt) = elapsed {
            return Some(BROWSER_FRAME_INTERVAL.saturating_sub(dt).max(MIN_COALESCE_DELAY));
        }
        None
    }

    fn build_workspace_snapshot(
        &self,
        board: &Board,
        panel_attention: &impl Fn(&Panel) -> Attention,
    ) -> Vec<SyncWorkspace> {
        let mut remaining_panels = MAX_SYNC_TOTAL_PANELS;
        board
            .workspaces
            .iter()
            .take(MAX_SYNC_WORKSPACES)
            .map(|ws| {
                let take_limit = remaining_panels.min(MAX_SYNC_PANELS_PER_WORKSPACE);
                let panels: Vec<SyncPanelSummary> = ws
                    .panels
                    .iter()
                    .filter_map(|pid| board.panel(*pid))
                    .filter(|p| !p.transient)
                    .take(take_limit)
                    .map(|p| {
                        let (rev, rows, cols, line_count) = if let Some(term) = p.terminal() {
                            let tracked = self.terminals.get(&p.local_id);
                            (
                                tracked.map_or(1, |t| t.rev),
                                term.rows(),
                                term.cols(),
                                tracked.map_or(0, |t| t.lines.len()),
                            )
                        } else if p.browser().is_some() {
                            let rev = self.browsers.get(&p.local_id).map_or(1, |b| b.rev);
                            (rev, 0, 0, 0)
                        } else {
                            (1, 0, 0, 0)
                        };
                        let observed = panel_attention(p);
                        SyncPanelSummary {
                            id: p.local_id.clone(),
                            workspace_id: ws.local_id.clone(),
                            name: sanitize_label(&p.title, MAX_LABEL_CHARS),
                            title: sanitize_label(&p.display_title(), MAX_LABEL_CHARS),
                            kind: to_sync_panel_kind(p.kind),
                            attention: derive_panel_attention(p, observed),
                            rev,
                            rows,
                            cols,
                            position: p.layout.position,
                            size: p.layout.size,
                            line_count,
                            browser_url: p.browser().map(|b| b.display_url().to_string()),
                            browser_loading: p.browser().is_some_and(|b| b.loading),
                            handoff_reason: p
                                .browser()
                                .and_then(|b| b.handoff_reason.as_deref())
                                .map(|r| sanitize_label(r, MAX_LABEL_CHARS)),
                        }
                    })
                    .collect();
                remaining_panels = remaining_panels.saturating_sub(panels.len());
                SyncWorkspace {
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

    fn apply_client_command(&mut self, board: &mut Board, cmd: SyncClientCommand) -> (bool, Option<String>, bool) {
        match cmd {
            SyncClientCommand::TerminalInput {
                panel_id,
                data_b64,
                expected_rev,
                ..
            } => self.apply_terminal_input_cmd(board, &panel_id, &data_b64, expected_rev),
            SyncClientCommand::CreateWorkspace { name, .. } => {
                if board.workspaces.len() >= MAX_SYNC_WORKSPACES {
                    return (false, Some("maximum workspace count reached".to_string()), false);
                }
                let clean = sanitize_label(&name, MAX_LABEL_CHARS);
                let ws_name = if clean.is_empty() { "Workspace" } else { &clean };
                let _ = board.create_workspace(ws_name);
                self.force_full_sync = true;
                (true, None, true)
            }
            SyncClientCommand::CreatePanel {
                workspace_id,
                kind,
                command,
                name,
                ..
            } => self.apply_create_panel_cmd(board, &workspace_id, kind, command, name),
            SyncClientCommand::BrowserAction {
                panel_id,
                browser_action,
                ..
            } => Self::apply_browser_action_cmd(board, &panel_id, &browser_action),
        }
    }

    fn apply_terminal_input_cmd(
        &self,
        board: &mut Board,
        panel_id: &str,
        data_b64: &str,
        expected_rev: Option<u64>,
    ) -> (bool, Option<String>, bool) {
        if let Some(expected) = expected_rev {
            let current = self.terminals.get(panel_id).map_or(1, |t| t.rev);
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
        &mut self,
        board: &mut Board,
        workspace_id: &str,
        kind: horizon_sync_protocol::SyncPanelKind,
        command: Option<String>,
        name: Option<String>,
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
            (PanelKind::Command, Some(shell_line)) => {
                (Some("/bin/sh".to_string()), vec!["-lc".to_string(), shell_line])
            }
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
                self.force_full_sync = true;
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
}

impl Drop for SyncHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
