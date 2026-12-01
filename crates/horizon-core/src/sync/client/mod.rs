mod reconcile;
mod worker;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use base64::Engine as _;
use horizon_sync_protocol::{
    MAX_LABEL_CHARS, SyncAttention, SyncBrowserAction, SyncClientCommand, SyncPanelKind, SyncTerminalContent,
    SyncWorkspace, sanitize_label, validate_and_sanitize_client_command,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use self::worker::client_worker_loop;
use super::{SyncConfig, SyncConfigError, SyncTickOutcome, SyncWake, from_sync_attention, noop_sync_wake};
use crate::Attention;
use crate::board::Board;
use crate::panel::Panel;
use crate::terminal::PreparedSyncedGrid;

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

/// Lossless coalescing state shared between `"horizon-sync-client"` and `SyncClient`.
///
/// The worker performs all JSON validation, ANSI SGR sanitization, `Term` grid
/// parsing/appending, PNG decoding, and disk cache persistence before briefly
/// locking this struct to publish pointer-sized results.
#[derive(Default)]
pub(super) struct ClientMailbox {
    pub relay_connected: bool,
    pub host_online: bool,
    pub host_name: Option<String>,
    pub workspaces: Vec<SyncWorkspace>,
    pub board_dirty: bool,
    pub all_grids: HashMap<String, PreparedSyncedGrid>,
    pub swapped_grids: HashMap<String, PreparedSyncedGrid>,
    pub appended_terminals: HashSet<String>,
    pub all_browsers: HashMap<String, DecodedBrowserFrame>,
    pub dirty_browsers: HashMap<String, DecodedBrowserFrame>,
    pub observed_dims: HashMap<String, (u16, u16)>,
}

pub(super) struct LocalTerminalRelay {
    pub panel_local_id: String,
    pub rx: mpsc::Receiver<Vec<u8>>,
}

pub struct SyncClient {
    host_name: Option<String>,
    workspaces: Vec<SyncWorkspace>,
    panel_attentions: HashMap<String, SyncAttention>,
    relay_connected: bool,
    host_online: bool,
    writable: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    mailbox: Arc<Mutex<ClientMailbox>>,
    cmd_tx: mpsc::SyncSender<SyncClientCommand>,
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
        let mailbox = Arc::new(Mutex::new(ClientMailbox::default()));
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<SyncClientCommand>(256);
        let (browser_action_tx, browser_action_rx) = mpsc::sync_channel::<(String, SyncBrowserAction)>(128);

        let stop_flag = Arc::clone(&stop);
        let worker_mailbox = Arc::clone(&mailbox);
        if let Err(error) = std::thread::Builder::new()
            .name("horizon-sync-client".to_string())
            .spawn(move || {
                client_worker_loop(&config, &cmd_rx, &worker_mailbox, &stop_flag, &wake);
            })
        {
            tracing::warn!("failed to spawn Horizon Sync client worker thread: {error}");
        }

        Self {
            host_name: None,
            workspaces: Vec::new(),
            panel_attentions: HashMap::new(),
            relay_connected: false,
            host_online: false,
            writable,
            stop,
            mailbox,
            cmd_tx,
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

    /// Lightweight O(changed panels) UI-thread pass: swaps pre-parsed `Term` `Arc`s
    /// and pre-decoded browser RGB buffers with zero sanitization or VT parsing.
    pub fn tick(&mut self, board: &mut Board) -> SyncTickOutcome {
        let mut outcome = SyncTickOutcome::default();
        let (board_dirty, mut swapped_grids, appended_terminals, dirty_browsers, initial_grids, initial_browsers) =
            self.pull_mailbox_deltas(&mut outcome);

        let online = self.is_online();
        self.writable.store(online, Ordering::Release);
        self.forward_local_inputs(online);

        if board_dirty {
            self.reconcile_board_structure(
                board,
                &initial_grids,
                &mut swapped_grids,
                &initial_browsers,
                &mut outcome,
            );
        }

        self.apply_terminal_updates(board, swapped_grids, &appended_terminals, &mut outcome);
        Self::apply_browser_updates(board, dirty_browsers, &mut outcome);
        self.record_observed_panel_dims(board);

        outcome
    }

    #[allow(clippy::type_complexity)]
    fn pull_mailbox_deltas(
        &mut self,
        outcome: &mut SyncTickOutcome,
    ) -> (
        bool,
        HashMap<String, PreparedSyncedGrid>,
        HashSet<String>,
        HashMap<String, DecodedBrowserFrame>,
        HashMap<String, PreparedSyncedGrid>,
        HashMap<String, DecodedBrowserFrame>,
    ) {
        let mut guard = self.mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.relay_connected = guard.relay_connected;
        self.host_online = guard.host_online;
        if let Some(ref name) = guard.host_name {
            let clean = sanitize_label(name, MAX_LABEL_CHARS);
            if !clean.is_empty() {
                self.host_name = Some(clean);
            }
        }
        let board_dirty = std::mem::replace(&mut guard.board_dirty, false);
        let maybe_workspaces = board_dirty.then(|| guard.workspaces.clone());
        let swapped = std::mem::take(&mut guard.swapped_grids);
        let appended = std::mem::take(&mut guard.appended_terminals);
        let dirty_browsers = std::mem::take(&mut guard.dirty_browsers);
        let initial_grids = if board_dirty {
            guard.all_grids.clone()
        } else {
            HashMap::new()
        };
        let initial_browsers = if board_dirty {
            guard.all_browsers.clone()
        } else {
            HashMap::new()
        };
        drop(guard);
        if let Some(ws) = maybe_workspaces {
            self.update_panel_attentions(&ws, outcome);
            self.workspaces = ws;
        }
        (
            board_dirty,
            swapped,
            appended,
            dirty_browsers,
            initial_grids,
            initial_browsers,
        )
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

    fn apply_terminal_updates(
        &self,
        board: &mut Board,
        mut swapped_grids: HashMap<String, PreparedSyncedGrid>,
        appended_terminals: &HashSet<String>,
        outcome: &mut SyncTickOutcome,
    ) {
        let _ = self;
        if swapped_grids.is_empty() && appended_terminals.is_empty() {
            return;
        }
        for panel in &mut board.panels {
            if let Some(grid) = swapped_grids.remove(&panel.local_id) {
                if let Some(term) = panel.terminal_mut() {
                    term.swap_synced_grid(grid);
                    outcome.changed_panels.push(panel.id);
                }
            } else if appended_terminals.contains(&panel.local_id) && panel.terminal().is_some() {
                outcome.changed_panels.push(panel.id);
            }
        }
    }

    fn apply_browser_updates(
        board: &mut Board,
        mut dirty_browsers: HashMap<String, DecodedBrowserFrame>,
        outcome: &mut SyncTickOutcome,
    ) {
        if dirty_browsers.is_empty() {
            return;
        }
        for panel in &mut board.panels {
            if let Some(frame) = dirty_browsers.remove(&panel.local_id)
                && let Some(browser) = Panel::browser_mut(panel)
            {
                let _ = browser.frame_slot.store_rgb(frame.width, frame.height, frame.rgb);
                browser.url = Some(frame.url);
                browser.title.clone_from(&frame.title);
                panel.terminal_title = frame.title;
                outcome.changed_panels.push(panel.id);
            }
        }
    }

    fn record_observed_panel_dims(&self, board: &Board) {
        let mut dims = HashMap::new();
        for panel in &board.panels {
            if let Some(term) = panel.terminal() {
                dims.insert(panel.local_id.clone(), (term.rows(), term.cols()));
            }
        }
        let mut guard = self.mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.observed_dims = dims;
    }
}

impl Drop for SyncClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
