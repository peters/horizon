//! Non-secret home machine catalog publishing (`SYNC-08`) and remote SSH/tmux open (`SYNC-27`).

use egui::Context;
use horizon_core::Config;
use horizon_core::browser::manifest::machine::MachinePanelPreset;
use horizon_core::sync::{
    SyncAttention, SyncBoardActionKind, SyncInputOutcome, SyncMachineSessionSummary, SyncMachineSummary,
    SyncOpenMachinePanelAction, SyncPanelKind,
};

use super::UNSUPPORTED_PANEL_KIND;
use crate::app::HorizonApp;

impl HorizonApp {
    /// Collect non-secret metadata for all registered local machines and their live watched
    /// `tmux` sessions so away devices can display and open them through this home node.
    ///
    /// Security invariant: SSH host, port, user, identity file, known-hosts file, and
    /// proxy-jump settings are never copied into [`SyncMachineSummary`].
    pub(in crate::app::sync) fn collect_sync_machines(&self) -> Vec<SyncMachineSummary> {
        let watch_snapshot = &self.machine_watch.snapshot;
        let mut out = Vec::new();
        for host in &self.remote_hosts_catalog.hosts {
            if !host.sources.machines_file {
                continue;
            }
            let facts = host.machine_facts.as_ref();
            let (conn_state, _) = self.machine_connection_state(&host.label);
            let watch_state = watch_snapshot.machine(&host.label);
            let status = if watch_state.is_some_and(|w| w.link.is_connected()) {
                "connected"
            } else {
                conn_state.spoken()
            };
            let sessions = watch_state
                .filter(|w| w.link.is_connected())
                .map(|w| {
                    w.sessions
                        .iter()
                        .map(|s| {
                            let (attention, agent_kind) = match &s.agent {
                                Some(agent) => (
                                    Config::to_sync_attention(false, agent.state.attention()) as i32,
                                    Config::to_sync_panel_kind(agent.kind) as i32,
                                ),
                                None => (SyncAttention::Idle as i32, SyncPanelKind::Unspecified as i32),
                            };
                            SyncMachineSessionSummary {
                                session: s.name.clone(),
                                attention,
                                agent_kind,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let started_at_ms = facts
                .and_then(|f| f.started_at_millis)
                .filter(|&ms| ms > 0)
                .and_then(|ms| u64::try_from(ms).ok())
                .unwrap_or(0);
            let last_agent_activity_ms = self
                .machine_watch
                .latest_agent_activity_millis(&host.label)
                .filter(|&ms| ms > 0)
                .and_then(|ms| u64::try_from(ms).ok())
                .unwrap_or(0);
            out.push(SyncMachineSummary {
                node_id: String::new(),
                name: host.label.clone(),
                provider: facts.and_then(|f| f.provider.clone()).unwrap_or_default(),
                size: facts.and_then(|f| f.size.clone()).unwrap_or_default(),
                place: facts.and_then(|f| f.place.clone()).unwrap_or_default(),
                price_per_hour: facts.and_then(|f| f.price_per_hour.clone()).unwrap_or_default(),
                folder: host.default_folder.clone().unwrap_or_default(),
                status: status.to_string(),
                sessions,
                started_at_ms,
                last_agent_activity_ms,
            });
        }
        out
    }

    pub(super) fn exec_open_machine_panel(
        &mut self,
        ctx: &Context,
        a: &SyncOpenMachinePanelAction,
    ) -> (SyncInputOutcome, String) {
        let Some(host) = self
            .remote_hosts_catalog
            .find(&a.machine_name)
            .filter(|h| h.sources.machines_file)
            .cloned()
        else {
            return (
                SyncInputOutcome::TargetMissing,
                format!("machine '{}' not found", a.machine_name),
            );
        };
        let target_ws = if a.workspace_id.is_empty() {
            self.resolve_active_local_workspace(ctx, None)
        } else {
            let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
                return (SyncInputOutcome::TargetMissing, "workspace not found".into());
            };
            ws_id
        };
        let session = (!a.session.is_empty()).then_some(a.session.as_str());
        let folder = (!a.folder.is_empty()).then_some(a.folder.as_str());
        let Some(preset) = parse_machine_preset(&a.preset) else {
            return (SyncInputOutcome::Refused, UNSUPPORTED_PANEL_KIND.into());
        };
        if session.is_some()
            && let Some(existing) = self.find_open_machine_panel(&host.label, session, Some(target_ws))
        {
            self.board.focus(existing);
            self.reveal_selected_panel(ctx, existing);
            return (SyncInputOutcome::Delivered, String::new());
        }
        match self.open_machine_tmux_panel_in_folder(ctx, &host, preset, session, folder, target_ws) {
            Ok(_) => (SyncInputOutcome::Delivered, String::new()),
            Err(error) => (SyncInputOutcome::TargetMissing, error.to_string()),
        }
    }

    /// Open a machine SSH/tmux panel through the owning home node (`SYNC-27`).
    pub(in crate::app) fn open_remote_machine_panel(
        &mut self,
        node_id: &str,
        machine_name: &str,
        session: Option<&str>,
        preset: MachinePanelPreset,
    ) -> bool {
        let workspace_id = self
            .board
            .active_workspace
            .and_then(|ws| self.sync.remote_workspace_key(ws))
            .filter(|(ws_node, _)| ws_node == node_id)
            .map(|(_, remote_ws)| remote_ws)
            .unwrap_or_default();
        self.send_sync_board_action(
            node_id,
            SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
                machine_name: machine_name.to_string(),
                session: session.unwrap_or_default().to_string(),
                preset: machine_preset_wire_name(preset).to_string(),
                folder: String::new(),
                workspace_id,
            }),
        )
    }
}

/// `None` for a program that this home does not know, for example an agent of an older device: a shell in its place
/// would look like a successful start.
fn parse_machine_preset(raw: &str) -> Option<MachinePanelPreset> {
    Some(match raw.trim().to_ascii_lowercase().as_str() {
        "" | "shell" => MachinePanelPreset::Shell,
        "claude" => MachinePanelPreset::Claude,
        "codex" => MachinePanelPreset::Codex,
        "agy" => MachinePanelPreset::Agy,
        "pi" => MachinePanelPreset::Pi,
        "grok" => MachinePanelPreset::Grok,
        _ => return None,
    })
}

const fn machine_preset_wire_name(preset: MachinePanelPreset) -> &'static str {
    match preset {
        MachinePanelPreset::Shell => "shell",
        MachinePanelPreset::Claude => "claude",
        MachinePanelPreset::Codex => "codex",
        MachinePanelPreset::Agy => "agy",
        MachinePanelPreset::Pi => "pi",
        MachinePanelPreset::Grok => "grok",
    }
}
