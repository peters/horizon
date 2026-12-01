mod reconcile;
mod worker;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use base64::Engine as _;
use horizon_sync_protocol::{
    MAX_LABEL_CHARS, MAX_SYNC_TOTAL_PANELS, SyncAttention, SyncBrowserAction, SyncClientCommand, SyncEvent,
    SyncEventPayload, SyncPanelKind, SyncTerminalContent, SyncWorkspace, apply_terminal_delta, cap_scrollback_lines,
    sanitize_label, validate_and_sanitize_client_command, validate_and_sanitize_event_payload,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use self::worker::client_worker_loop;
use super::{SyncConfig, SyncConfigError, SyncTickOutcome, SyncWake, from_sync_attention, noop_sync_wake};
use crate::Attention;
use crate::board::Board;
use crate::panel::Panel;

#[derive(Clone, Debug)]
pub(super) struct DecodedBrowserFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct PersistedClientCache {
    pub last_seq: u64,
    pub host_name: Option<String>,
    pub workspaces: Vec<SyncWorkspace>,
    pub terminals: HashMap<String, SyncTerminalContent>,
    pub browsers: HashMap<String, horizon_sync_protocol::SyncBrowserFrame>,
}

pub(super) enum ClientInbound {
    CachedHydration {
        host_name: Option<String>,
        workspaces: Vec<SyncWorkspace>,
        terminals: Vec<SyncTerminalContent>,
        decoded_browsers: HashMap<String, DecodedBrowserFrame>,
    },
    Snapshot {
        host_online: bool,
        host_name: Option<String>,
        workspaces: Vec<SyncWorkspace>,
        terminals: Vec<SyncTerminalContent>,
        decoded_browsers: HashMap<String, DecodedBrowserFrame>,
    },
    Events {
        events: Vec<SyncEvent>,
        decoded_browsers: HashMap<String, DecodedBrowserFrame>,
    },
    HostStatus {
        host_online: bool,
        host_name: Option<String>,
    },
    Disconnected,
}

pub(super) struct LocalTerminalRelay {
    pub panel_local_id: String,
    pub rx: mpsc::Receiver<Vec<u8>>,
}

pub struct SyncClient {
    host_name: Option<String>,
    workspaces: Vec<SyncWorkspace>,
    terminals: HashMap<String, SyncTerminalContent>,
    browsers: HashMap<String, DecodedBrowserFrame>,
    panel_attentions: HashMap<String, SyncAttention>,
    cache_dirty_for_board: bool,
    dirty_terminals: HashSet<String>,
    dirty_browsers: HashSet<String>,
    relay_connected: bool,
    host_online: bool,
    writable: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    cmd_tx: mpsc::SyncSender<SyncClientCommand>,
    in_rx: mpsc::Receiver<ClientInbound>,
    terminal_inputs: Vec<LocalTerminalRelay>,
    browser_action_tx: mpsc::SyncSender<(String, SyncBrowserAction)>,
    browser_action_rx: mpsc::Receiver<(String, SyncBrowserAction)>,
}

impl SyncClient {
    /// Validate `config` and start a `SyncClient` worker with `wake`.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start(config: SyncConfig, wake: SyncWake) -> Result<Self, SyncConfigError> {
        config.validate()?;
        Ok(Self::start_validated(config, wake))
    }

    /// Validate `config` and start a headless `SyncClient` worker.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start_headless(config: SyncConfig) -> Result<Self, SyncConfigError> {
        Self::try_start(config, noop_sync_wake())
    }

    #[must_use]
    pub(super) fn start_validated(config: SyncConfig, wake: SyncWake) -> Self {
        let writable = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<SyncClientCommand>(128);
        let (in_tx, in_rx) = mpsc::sync_channel::<ClientInbound>(256);
        let (browser_action_tx, browser_action_rx) = mpsc::sync_channel::<(String, SyncBrowserAction)>(128);

        let stop_flag = Arc::clone(&stop);
        if let Err(error) = std::thread::Builder::new()
            .name("horizon-sync-client".to_string())
            .spawn(move || {
                client_worker_loop(&config, &cmd_rx, &in_tx, &stop_flag, &wake);
            })
        {
            tracing::warn!("failed to spawn Horizon Sync client worker thread: {error}");
        }

        Self {
            host_name: None,
            workspaces: Vec::new(),
            terminals: HashMap::new(),
            browsers: HashMap::new(),
            panel_attentions: HashMap::new(),
            cache_dirty_for_board: false,
            dirty_terminals: HashSet::new(),
            dirty_browsers: HashSet::new(),
            relay_connected: false,
            host_online: false,
            writable,
            stop,
            cmd_tx,
            in_rx,
            terminal_inputs: Vec::new(),
            browser_action_tx,
            browser_action_rx,
        }
    }

    #[must_use]
    pub const fn is_online(&self) -> bool {
        self.relay_connected && self.host_online
    }

    #[must_use]
    pub fn status_label(&self) -> String {
        let host = self.host_name.as_deref().unwrap_or("Host");
        if self.is_online() {
            format!("Sync Mirror \u{25CF} {host} (Online)")
        } else {
            format!("Sync Mirror \u{25CB} {host} (Offline \u{2014} Read-Only)")
        }
    }

    #[must_use]
    pub fn panel_attention(&self, panel_local_id: &str) -> Option<Attention> {
        self.panel_attentions
            .get(panel_local_id)
            .copied()
            .map(from_sync_attention)
    }

    #[must_use]
    pub fn request_create_panel(
        &self,
        workspace_local_id: &str,
        kind: SyncPanelKind,
        command: Option<String>,
        name: Option<String>,
    ) -> bool {
        if !self.is_online() {
            return false;
        }
        let raw = SyncClientCommand::CreatePanel {
            command_id: Uuid::new_v4().to_string(),
            workspace_id: workspace_local_id.to_string(),
            kind,
            command,
            name,
        };
        let Ok(validated) = validate_and_sanitize_client_command(raw) else {
            return false;
        };
        self.cmd_tx.try_send(validated).is_ok()
    }

    #[must_use]
    pub fn request_create_workspace(&self, name: &str) -> bool {
        if !self.is_online() {
            return false;
        }
        let raw = SyncClientCommand::CreateWorkspace {
            command_id: Uuid::new_v4().to_string(),
            name: name.to_string(),
        };
        let Ok(validated) = validate_and_sanitize_client_command(raw) else {
            return false;
        };
        self.cmd_tx.try_send(validated).is_ok()
    }

    pub fn tick(&mut self, board: &mut Board) -> SyncTickOutcome {
        let mut outcome = SyncTickOutcome::default();
        self.drain_inbound_messages(&mut outcome);

        let online = self.is_online();
        self.writable.store(online, Ordering::Release);
        self.forward_local_inputs(online);

        if self.cache_dirty_for_board {
            self.reconcile_board_structure(board, &mut outcome);
            self.cache_dirty_for_board = false;
        }

        self.flush_dirty_terminals(board, &mut outcome);
        self.flush_dirty_browsers(board, &mut outcome);

        outcome
    }

    fn drain_inbound_messages(&mut self, outcome: &mut SyncTickOutcome) {
        while let Ok(inbound) = self.in_rx.try_recv() {
            match inbound {
                ClientInbound::CachedHydration {
                    host_name,
                    workspaces,
                    terminals,
                    decoded_browsers,
                } => {
                    if self.workspaces.is_empty() && !self.relay_connected {
                        if let Some(name) = host_name {
                            self.set_host_name(&name);
                        }
                        self.replace_full_state(workspaces, terminals, decoded_browsers, outcome);
                    }
                }
                ClientInbound::Snapshot {
                    host_online,
                    host_name,
                    workspaces,
                    terminals,
                    decoded_browsers,
                } => {
                    self.relay_connected = true;
                    self.host_online = host_online;
                    if let Some(name) = host_name {
                        self.set_host_name(&name);
                    }
                    self.replace_full_state(workspaces, terminals, decoded_browsers, outcome);
                }
                ClientInbound::Events {
                    events,
                    mut decoded_browsers,
                } => {
                    self.relay_connected = true;
                    for event in events {
                        self.apply_event_to_state(event.payload, &mut decoded_browsers, outcome);
                    }
                }
                ClientInbound::HostStatus { host_online, host_name } => {
                    self.relay_connected = true;
                    self.host_online = host_online;
                    if let Some(name) = host_name {
                        self.set_host_name(&name);
                    }
                }
                ClientInbound::Disconnected => {
                    self.relay_connected = false;
                }
            }
        }
    }

    fn forward_local_inputs(&self, online: bool) {
        for relay in &self.terminal_inputs {
            while let Ok(bytes) = relay.rx.try_recv() {
                if online {
                    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let cmd = SyncClientCommand::TerminalInput {
                        command_id: Uuid::new_v4().to_string(),
                        panel_id: relay.panel_local_id.clone(),
                        data_b64,
                        expected_rev: None,
                    };
                    if let Ok(valid) = validate_and_sanitize_client_command(cmd) {
                        let _ = self.cmd_tx.try_send(valid);
                    }
                }
            }
        }

        while let Ok((panel_id, browser_action)) = self.browser_action_rx.try_recv() {
            if online {
                let cmd = SyncClientCommand::BrowserAction {
                    command_id: Uuid::new_v4().to_string(),
                    panel_id,
                    browser_action,
                };
                if let Ok(valid) = validate_and_sanitize_client_command(cmd) {
                    let _ = self.cmd_tx.try_send(valid);
                }
            }
        }
    }

    fn set_host_name(&mut self, raw: &str) {
        let clean = sanitize_label(raw, MAX_LABEL_CHARS);
        if !clean.is_empty() {
            self.host_name = Some(clean);
        }
    }

    fn replace_full_state(
        &mut self,
        workspaces: Vec<SyncWorkspace>,
        terminals: Vec<SyncTerminalContent>,
        decoded_browsers: HashMap<String, DecodedBrowserFrame>,
        outcome: &mut SyncTickOutcome,
    ) {
        self.update_panel_attentions(&workspaces, outcome);
        self.workspaces = workspaces;
        self.terminals = terminals
            .into_iter()
            .take(MAX_SYNC_TOTAL_PANELS)
            .map(|t| (t.panel_id.clone(), t))
            .collect();
        self.browsers = decoded_browsers;
        self.cache_dirty_for_board = true;
        self.dirty_terminals = self.terminals.keys().cloned().collect();
        self.dirty_browsers = self.browsers.keys().cloned().collect();
    }

    fn update_panel_attentions(&mut self, workspaces: &[SyncWorkspace], outcome: &mut SyncTickOutcome) {
        let next: HashMap<String, SyncAttention> = workspaces
            .iter()
            .flat_map(|ws| ws.panels.iter().map(|p| (p.id.clone(), p.attention)))
            .collect();
        if next != self.panel_attentions {
            self.panel_attentions = next;
            outcome.attention_changed = true;
        }
    }

    fn apply_event_to_state(
        &mut self,
        payload: SyncEventPayload,
        decoded_browsers: &mut HashMap<String, DecodedBrowserFrame>,
        outcome: &mut SyncTickOutcome,
    ) {
        let Ok(clean_payload) = validate_and_sanitize_event_payload(payload) else {
            return;
        };
        match clean_payload {
            SyncEventPayload::BoardUpdated { workspaces } => {
                self.update_panel_attentions(&workspaces, outcome);
                self.workspaces = workspaces;
                self.cache_dirty_for_board = true;
            }
            SyncEventPayload::TerminalFull { content } => {
                if self.terminals.len() >= MAX_SYNC_TOTAL_PANELS && !self.terminals.contains_key(&content.panel_id) {
                    return;
                }
                let id = content.panel_id.clone();
                self.terminals.insert(
                    id.clone(),
                    SyncTerminalContent {
                        panel_id: content.panel_id,
                        rev: content.rev,
                        lines: cap_scrollback_lines(content.lines),
                    },
                );
                self.dirty_terminals.insert(id);
            }
            SyncEventPayload::TerminalDelta { delta } => {
                if self.terminals.len() >= MAX_SYNC_TOTAL_PANELS && !self.terminals.contains_key(&delta.panel_id) {
                    return;
                }
                let id = delta.panel_id.clone();
                let entry = self.terminals.entry(id.clone()).or_insert_with(|| SyncTerminalContent {
                    panel_id: id.clone(),
                    rev: 0,
                    lines: Vec::new(),
                });
                apply_terminal_delta(&mut entry.lines, &delta);
                entry.rev = delta.rev;
                self.dirty_terminals.insert(id);
            }
            SyncEventPayload::BrowserFrame { frame } => {
                if let Some(decoded) = decoded_browsers.remove(&frame.panel_id)
                    && (self.browsers.len() < MAX_SYNC_TOTAL_PANELS || self.browsers.contains_key(&frame.panel_id))
                {
                    let id = frame.panel_id;
                    self.browsers.insert(id.clone(), decoded);
                    self.dirty_browsers.insert(id);
                }
            }
            SyncEventPayload::PanelRemoved { panel_id } => {
                self.terminals.remove(&panel_id);
                self.browsers.remove(&panel_id);
                if self.panel_attentions.remove(&panel_id).is_some() {
                    outcome.attention_changed = true;
                }
                self.cache_dirty_for_board = true;
            }
        }
    }

    fn flush_dirty_terminals(&mut self, board: &mut Board, outcome: &mut SyncTickOutcome) {
        if self.dirty_terminals.is_empty() {
            return;
        }
        let dirty: Vec<String> = self.dirty_terminals.drain().collect();
        for panel_local_id in dirty {
            if let Some(content) = self.terminals.get(&panel_local_id)
                && let Some(panel) = board.panels.iter_mut().find(|p| p.local_id == panel_local_id)
                && let Some(term) = panel.terminal_mut()
            {
                term.replace_synced_lines(&content.lines);
                outcome.changed_panels.push(panel.id);
            }
        }
    }

    fn flush_dirty_browsers(&mut self, board: &mut Board, outcome: &mut SyncTickOutcome) {
        if self.dirty_browsers.is_empty() {
            return;
        }
        let dirty: Vec<String> = self.dirty_browsers.drain().collect();
        for panel_local_id in dirty {
            if let Some(frame) = self.browsers.get(&panel_local_id)
                && let Some(panel) = board.panels.iter_mut().find(|p| p.local_id == panel_local_id)
                && let Some(browser) = Panel::browser_mut(panel)
            {
                let _ = browser
                    .frame_slot
                    .store_rgb(frame.width, frame.height, frame.rgb.clone());
                browser.url = Some(frame.url.clone());
                browser.title.clone_from(&frame.title);
                panel.terminal_title.clone_from(&frame.title);
                outcome.changed_panels.push(panel.id);
            }
        }
    }
}

impl Drop for SyncClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
