mod launch;
mod preferences;
mod shortcuts;
#[cfg(test)]
mod tests;

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_core::{RemoteHostCatalog, summarize_remote_host_connections};

use crate::remote_hosts_overlay::{
    RemoteHostsOverlay, RemoteHostsOverlayAction, RemoteHostsOverlayInputs, WorkspaceOption,
};

use self::launch::RemoteLaunch;
use super::HorizonApp;

const DEFAULT_REMOTE_HOSTS_REFRESH_INTERVAL: Duration = Duration::from_mins(1);

impl HorizonApp {
    pub(super) fn toggle_remote_hosts_overlay(&mut self, ctx: &egui::Context) {
        if self.remote_hosts_overlay.is_some() {
            self.dismiss_remote_hosts_overlay(ctx);
        } else {
            self.remote_hosts_overlay = Some(RemoteHostsOverlay::new());
            self.maybe_start_remote_hosts_refresh(ctx);
        }
    }

    pub(super) fn render_remote_hosts_overlay(&mut self, ctx: &egui::Context) {
        if self.remote_hosts_overlay.is_none() {
            return;
        }
        let workspaces = self.destination_workspaces();
        let Some(overlay) = self.remote_hosts_overlay.as_mut() else {
            return;
        };

        let next_refresh_secs = if self.remote_hosts_refresh_in_flight {
            None
        } else {
            self.remote_hosts_last_refresh.map(|t| {
                DEFAULT_REMOTE_HOSTS_REFRESH_INTERVAL
                    .saturating_sub(t.elapsed())
                    .as_secs()
            })
        };
        let connection_summaries = summarize_remote_host_connections(&self.board, &self.remote_hosts_catalog);
        let action = overlay.show(
            ctx,
            &RemoteHostsOverlayInputs {
                catalog: &self.remote_hosts_catalog,
                connection_summaries: &connection_summaries,
                refresh_in_flight: self.remote_hosts_refresh_in_flight,
                next_refresh_secs,
                workspaces: &workspaces,
                default_workspace: self.template_config.remote_hosts.default_workspace_name(),
            },
        );
        match action {
            RemoteHostsOverlayAction::None => {}
            RemoteHostsOverlayAction::Cancelled => {
                self.dismiss_remote_hosts_overlay(ctx);
            }
            RemoteHostsOverlayAction::Open {
                label,
                connection,
                mode,
                destination,
                vnc_port,
            } => {
                self.dismiss_remote_hosts_overlay(ctx);
                let launch = RemoteLaunch {
                    label,
                    connection,
                    mode,
                    vnc_port,
                };
                self.open_remote_host(ctx, launch, &destination);
            }
            RemoteHostsOverlayAction::OpenTmux {
                mut host,
                connection,
                preset,
                destination,
            } => {
                self.dismiss_remote_hosts_overlay(ctx);
                host.ssh_connection = connection;
                self.open_remote_host_tmux(ctx, &host, preset, &destination);
            }
            RemoteHostsOverlayAction::PlaceWorkspace { label, destination } => {
                self.dismiss_remote_hosts_overlay(ctx);
                self.place_workspace_from_overlay(ctx, label, &destination);
            }
            RemoteHostsOverlayAction::SetDefaultWorkspace(name) => {
                let notice = if self.set_remote_hosts_default_workspace(&name) {
                    format!("Default workspace: {name}")
                } else if self.settings_has_unsaved_edits() {
                    "Save or discard the Settings edits first".to_string()
                } else {
                    "Could not update the config file; see the log".to_string()
                };
                if let Some(overlay) = self.remote_hosts_overlay.as_mut() {
                    overlay.set_notice(notice);
                }
            }
            RemoteHostsOverlayAction::SaveShortcut {
                label,
                connection,
                mode,
                vnc_port,
            } => {
                let launch = RemoteLaunch {
                    label,
                    connection,
                    mode,
                    vnc_port,
                };
                let notice = match self.save_remote_host_shortcut(launch) {
                    Some(name) => format!("Saved preset \"{name}\""),
                    None if self.settings_has_unsaved_edits() => "Save or discard the Settings edits first".to_string(),
                    None => "Could not save the shortcut; see the log".to_string(),
                };
                if let Some(overlay) = self.remote_hosts_overlay.as_mut() {
                    overlay.set_notice(notice);
                }
            }
        }
    }

    pub(super) fn poll_remote_hosts_refresh(&mut self, ctx: &egui::Context) {
        self.poll_inflight_refresh();

        // Auto-refresh while the overlay is open.
        if self.remote_hosts_overlay.is_some() {
            self.maybe_start_remote_hosts_refresh(ctx);
        }
    }

    fn poll_inflight_refresh(&mut self) {
        let Some(rx) = self.remote_hosts_refresh_rx.take() else {
            return;
        };

        match rx.try_recv() {
            Ok(result) => {
                self.remote_hosts_refresh_in_flight = false;
                self.remote_hosts_last_refresh = Some(Instant::now());
                match result {
                    Ok(catalog) => {
                        self.remote_hosts_catalog = catalog;
                    }
                    Err(error) => {
                        tracing::warn!("remote host discovery failed: {error}");
                    }
                }
            }
            Err(TryRecvError::Empty) => {
                self.remote_hosts_refresh_rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {
                self.remote_hosts_refresh_in_flight = false;
                self.remote_hosts_last_refresh = Some(Instant::now());
                tracing::warn!("remote host refresh worker disconnected");
            }
        }
    }

    pub(super) fn maybe_start_remote_hosts_refresh(&mut self, ctx: &egui::Context) {
        if self.remote_hosts_refresh_in_flight {
            return;
        }

        let should_refresh = self
            .remote_hosts_last_refresh
            .is_none_or(|t| t.elapsed() >= DEFAULT_REMOTE_HOSTS_REFRESH_INTERVAL);

        if should_refresh {
            self.remote_hosts_refresh_rx = Some(self.spawn_remote_host_catalog_refresh(ctx));
            self.remote_hosts_refresh_in_flight = true;
        }
    }

    fn spawn_remote_host_catalog_refresh(
        &self,
        ctx: &egui::Context,
    ) -> Receiver<horizon_core::Result<RemoteHostCatalog>> {
        let (tx, rx) = mpsc::channel();
        let home = self.session_store.home().clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(horizon_core::discover_remote_hosts_for_home(None, &home));
            ctx.request_repaint();
        });
        rx
    }

    /// Workspaces a remote session can land in: ordinary local ones. A legacy
    /// remote workspace turns any new panel into a read-only restore-failure
    /// view, so it is neither listed nor matched by name.
    pub(in crate::app) fn destination_workspaces(&self) -> Vec<WorkspaceOption> {
        self.board
            .workspaces
            .iter()
            .filter(|workspace| workspace.remote_workspace.is_none())
            .map(|workspace| WorkspaceOption {
                id: workspace.id,
                name: workspace.name.clone(),
            })
            .collect()
    }

    /// Apply a freshly discovered catalog and request a repaint so the sidebar
    /// and overlay reflect changes immediately.
    pub(in crate::app) fn apply_refreshed_remote_hosts_catalog(
        &mut self,
        ctx: &egui::Context,
        catalog: RemoteHostCatalog,
    ) {
        // Discard any older in-flight background discovery so a stale snapshot
        // cannot overwrite a fresher catalog produced after a machines.json write.
        self.remote_hosts_refresh_rx = None;
        self.remote_hosts_refresh_in_flight = false;
        self.remote_hosts_catalog = catalog;
        self.remote_hosts_last_refresh = Some(Instant::now());
        ctx.request_repaint();
    }

    /// Replace only `machines.json` entries in place when full SSH/Tailscale
    /// discovery fails, discarding any older in-flight background discovery.
    pub(in crate::app) fn apply_registered_machines_fallback(
        &mut self,
        ctx: &egui::Context,
        machines: Vec<horizon_core::RegisteredMachine>,
    ) {
        self.remote_hosts_refresh_rx = None;
        self.remote_hosts_refresh_in_flight = false;
        self.remote_hosts_catalog.replace_registered_machines(machines, None);
        self.remote_hosts_last_refresh = Some(Instant::now());
        ctx.request_repaint();
    }

    /// Remove a registered machine from `machines.json` on the background
    /// coordination worker and refresh the live catalog without UI-thread I/O.
    pub(in crate::app) fn remove_registered_machine_async(&mut self, ctx: &egui::Context, name: String) {
        let home = self.session_store.home().clone();
        let ctx = ctx.clone();
        self.browser_create_host.io.then(
            move || {
                let outcome = horizon_core::machines_file::remove_registered_machine(&home.machines_path(), &name);
                match outcome {
                    Ok((_removed, machines)) => {
                        let discovered = horizon_core::discover_remote_hosts_for_home(None, &home);
                        Ok((machines, discovered))
                    }
                    Err(error) => Err(error.to_string()),
                }
            },
            move |app, result| match result {
                Some(Ok((_machines, Ok(catalog)))) => {
                    app.apply_refreshed_remote_hosts_catalog(&ctx, catalog);
                }
                Some(Ok((machines, Err(error)))) => {
                    tracing::warn!(%error, "remote host discovery failed after sidebar machine removal; updating registered machines in place");
                    app.apply_registered_machines_fallback(&ctx, machines);
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, "could not remove registered machine from machines.json");
                }
                None => {
                    tracing::warn!("sidebar machine removal worker panicked");
                }
            },
        );
    }

    fn dismiss_remote_hosts_overlay(&mut self, ctx: &egui::Context) {
        if self.remote_hosts_overlay.take().is_some() {
            ctx.memory_mut(egui::Memory::stop_text_input);
        }
    }
}
