//! Coordination-worker claim, execution, and answer delivery for `machine` MCP
//! requests without running file I/O on the UI thread.
//!
//! Claims take the `<runtime-root>/runtime/machine-requests/` lock and remove
//! `.request.json` files; `machines.json` reads/writes, remote host catalog
//! refreshes, and `.result.json` writes all run on `HostIo`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::RemoteHostCatalog;
use horizon_core::browser::manifest::{
    self,
    machine::{self, MachineOperation, MachineOutcome, MachinePanelPreset},
};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;
use super::device_requests::{HostCaller, HostCallerError};

/// How often Horizon asks the coordination worker for waiting machine requests.
const MACHINE_REQUEST_POLL: Duration = Duration::from_millis(200);

/// A claimed machine request whose `.request.json` file was already removed.
pub(in crate::app) struct ClaimedMachineRequest {
    pub(in crate::app) root: Option<PathBuf>,
    pub(in crate::app) request: machine::Request,
}

/// One answer to a claimed machine request and the queue root it belongs to.
pub(in crate::app) struct MachineAnswer {
    root: Option<PathBuf>,
    request: machine::Request,
    outcome: MachineOutcome,
}

impl MachineAnswer {
    fn new(root: Option<PathBuf>, request: machine::Request, outcome: MachineOutcome) -> Self {
        Self { root, request, outcome }
    }
}

/// Outstanding machine MCP coordination work owed by this host.
#[derive(Default)]
pub(in crate::app) struct MachineClaimState {
    last_poll: Option<Instant>,
    pub(in crate::app) claiming: bool,
    pub(in crate::app) claimed: Vec<ClaimedMachineRequest>,
    /// In-flight off-thread `machines.json` read/write and catalog discovery jobs.
    async_ops: usize,
    /// In-flight `machine::complete*` answer writes on the coordination worker.
    writing: usize,
    /// Answers the worker could not write yet, retried until each request's deadline.
    refused: RefusedAnswers<MachineAnswer>,
}

impl MachineClaimState {
    /// Whether this host still owes a claim, background op, or result write for
    /// a `machine` request.
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming || !self.claimed.is_empty() || self.async_ops > 0 || self.writing > 0 || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Frame poll for `machine` MCP requests. See [`Self::drain_machine_requests`].
    pub(in crate::app) fn poll_machine_requests(&mut self, ctx: &Context) -> bool {
        self.drain_machine_requests(ctx, None)
    }

    /// Applies claimed `machine` requests, retries failed answer writes, and
    /// asks the coordination worker for newly queued requests without blocking
    /// the UI thread. Returns whether any request was applied or retried.
    pub(in crate::app) fn drain_machine_requests(&mut self, ctx: &Context, root: Option<&Path>) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.machine_claim.claimed);
        let changed = !claimed.is_empty();
        for item in claimed {
            self.apply_claimed_machine_request(item, ctx);
        }
        let retried = self.retry_machine_answers();
        self.claim_machine_requests(root);
        changed || retried
    }

    /// Claims waiting `machine` requests for this host on `HostIo`, at most one
    /// claim in flight and at most once per [`MACHINE_REQUEST_POLL`]. A claim
    /// that takes nothing does not wake the UI; a later frame or tick applies
    /// it.
    fn claim_machine_requests(&mut self, root: Option<&Path>) {
        let now = Instant::now();
        if self.machine_claim.claiming
            || self
                .machine_claim
                .last_poll
                .is_some_and(|last| now.duration_since(last) < MACHINE_REQUEST_POLL)
        {
            return;
        }
        self.machine_claim.last_poll = Some(now);
        self.machine_claim.claiming = true;
        let claiming = root.map(Path::to_path_buf);
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || board.holds().then(|| claim_requests(claiming.as_deref())),
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| app.apply_machine_claim(claimed.flatten()),
        );
    }

    fn apply_machine_claim(&mut self, claimed: Option<Vec<ClaimedMachineRequest>>) {
        self.machine_claim.claiming = false;
        let Some(claimed) = claimed else { return };
        let retiring = self.browser_host_retiring();
        for item in claimed {
            if retiring {
                let op = item.request.operation.operation_name();
                let outcome = MachineOutcome::failed(op, HOST_RETIRING.0, HOST_RETIRING.1, true);
                self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            } else {
                self.machine_claim.claimed.push(item);
            }
        }
    }

    fn apply_claimed_machine_request(&mut self, item: ClaimedMachineRequest, ctx: &Context) {
        let op = item.request.operation.operation_name();
        if item.request.host_instance != manifest::host_instance() {
            let outcome = MachineOutcome::failed(op, "wrong_host", "Request belongs to another Horizon host", true);
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        }
        if item.request.deadline_at_millis <= manifest::now_millis() {
            let outcome =
                MachineOutcome::failed(op, "request_expired", "Machine request expired before dispatch", true);
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        }
        if let Err(error) = item.request.operation.validate() {
            let outcome = MachineOutcome::failed(op, "invalid_input", error.to_string(), true);
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        }

        let caller_result = self.resolve_host_caller(&item.request.actor);
        match &item.request.operation {
            MachineOperation::Set(_) | MachineOperation::Remove { .. } | MachineOperation::List => {
                if matches!(caller_result, Err(HostCallerError::CallerUnavailable)) {
                    let outcome = MachineOutcome::failed(
                        op,
                        "caller_unavailable",
                        "The calling agent panel is no longer in this host",
                        true,
                    );
                    self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
                    return;
                }
                self.dispatch_machine_file_request(item, ctx);
            }
            MachineOperation::Open { name, .. } => match caller_result {
                Ok(caller) => {
                    if self.remote_hosts_catalog.find(name).is_some() {
                        self.finish_machine_open_request(item, caller, ctx);
                    } else {
                        self.refresh_catalog_then_open_machine(item, caller, ctx);
                    }
                }
                Err(HostCallerError::SessionNotOpen) => {
                    let outcome = MachineOutcome::failed(
                        op,
                        "session_not_open",
                        "Select or create a session in the Horizon window before opening a machine panel",
                        true,
                    );
                    self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
                }
                Err(HostCallerError::CallerUnavailable) => {
                    let outcome = MachineOutcome::failed(
                        op,
                        "caller_unavailable",
                        "The calling agent panel is no longer in this host",
                        true,
                    );
                    self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
                }
            },
        }
    }

    fn dispatch_machine_file_request(&mut self, item: ClaimedMachineRequest, ctx: &Context) {
        let home = self.session_store.home().clone();
        let operation = item.request.operation.clone();
        let ctx = ctx.clone();
        self.machine_claim.async_ops += 1;
        self.browser_create_host.io.then(
            move || {
                let outcome = machine::execute_machines_file_operation(&home.machines_path(), &operation, true);
                let catalog = if outcome.ok {
                    Some(horizon_core::discover_remote_hosts_for_home(None, &home))
                } else {
                    None
                };
                (outcome, catalog)
            },
            move |app, result| {
                app.machine_claim.async_ops -= 1;
                let op = item.request.operation.operation_name();
                let outcome = match result {
                    Some((outcome, catalog)) => {
                        if outcome.ok {
                            app.apply_machine_catalog_update(&ctx, catalog, outcome.machines.clone());
                        }
                        outcome
                    }
                    None => MachineOutcome::failed(op, "host_error", "Machine file worker failed", true),
                };
                app.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            },
        );
    }

    fn refresh_catalog_then_open_machine(&mut self, item: ClaimedMachineRequest, caller: HostCaller, ctx: &Context) {
        let home = self.session_store.home().clone();
        let ctx = ctx.clone();
        self.machine_claim.async_ops += 1;
        self.browser_create_host.io.then(
            move || {
                let machines = horizon_core::machines_file::load_registered_machines(&home.machines_path()).ok();
                let catalog = horizon_core::discover_remote_hosts_for_home(None, &home);
                (machines, catalog)
            },
            move |app, result| {
                app.machine_claim.async_ops -= 1;
                if let Some((machines, catalog)) = result {
                    app.apply_machine_catalog_update(&ctx, Some(catalog), machines);
                }
                if app.browser_host_retiring() {
                    let outcome = MachineOutcome::failed("open", HOST_RETIRING.0, HOST_RETIRING.1, true);
                    app.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
                    return;
                }
                app.finish_machine_open_request(item, caller, &ctx);
            },
        );
    }

    fn apply_machine_catalog_update(
        &mut self,
        ctx: &Context,
        discovered: Option<horizon_core::Result<RemoteHostCatalog>>,
        fallback_machines: Option<Vec<horizon_core::RegisteredMachine>>,
    ) {
        match discovered {
            Some(Ok(catalog)) => self.apply_refreshed_remote_hosts_catalog(ctx, catalog),
            Some(Err(error)) => {
                tracing::warn!(%error, "remote host discovery failed during machine request; updating registered machines in place");
                if let Some(machines) = fallback_machines {
                    self.apply_registered_machines_fallback(ctx, machines);
                }
            }
            None => {}
        }
    }

    fn finish_machine_open_request(&mut self, item: ClaimedMachineRequest, caller: HostCaller, ctx: &Context) {
        if self.startup_chooser.is_some() {
            let outcome = MachineOutcome::failed(
                "open",
                "session_not_open",
                "Select or create a session in the Horizon window before opening a machine panel",
                true,
            );
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        }
        let MachineOperation::Open {
            ref name,
            ref session,
            preset,
            ref folder,
            place_workspace,
        } = item.request.operation
        else {
            return;
        };

        let Some(host) = self.remote_hosts_catalog.find(name).cloned() else {
            let outcome = MachineOutcome::failed(
                "open",
                "machine_not_found",
                format!("Machine '{name}' is not in Horizon's remote host catalog"),
                true,
            );
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        };

        let outcome_machine = host.to_registered_machine();
        let preferred_workspace = match caller {
            HostCaller::Panel { workspace_id, .. } => Some(workspace_id),
            HostCaller::External { workspace_id } => workspace_id,
        };
        let target_workspace = self.resolve_active_local_workspace(ctx, preferred_workspace);
        let should_focus_existing = session.is_some() || (preset.is_none() && folder.is_none());

        if should_focus_existing
            && let Some(panel_id) =
                self.find_open_machine_panel(&host.label, session.as_deref(), Some(target_workspace))
        {
            let outcome = self.focus_existing_machine_panel(
                ctx,
                panel_id,
                &host.label,
                target_workspace,
                place_workspace == Some(true),
                outcome_machine,
            );
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
            return;
        }

        let effective_preset = preset.unwrap_or(MachinePanelPreset::Shell);
        let outcome = match self.open_machine_tmux_panel_in_folder(
            ctx,
            &host,
            effective_preset,
            session.as_deref(),
            folder.as_deref(),
            target_workspace,
        ) {
            Ok((panel_id, opened_session)) => {
                if place_workspace == Some(true) {
                    let _ = self.set_workspace_machine_place(target_workspace, host.label.clone());
                }
                let panel_local_id = self
                    .board
                    .panel(panel_id)
                    .map(|panel| panel.local_id.clone())
                    .unwrap_or_default();
                MachineOutcome::opened(outcome_machine, panel_local_id, Some(opened_session))
            }
            Err(error) => MachineOutcome::failed("open", "open_failed", error.to_string(), true),
        };
        self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
    }

    fn focus_existing_machine_panel(
        &mut self,
        ctx: &Context,
        panel_id: horizon_core::PanelId,
        host_label: &str,
        target_workspace: horizon_core::WorkspaceId,
        place_workspace: bool,
        outcome_machine: Option<horizon_core::RegisteredMachine>,
    ) -> MachineOutcome {
        if place_workspace {
            let place_ws = self
                .board
                .panel_workspace_id(panel_id)
                .filter(|ws_id| {
                    self.board
                        .workspace(*ws_id)
                        .is_some_and(|ws| ws.remote_workspace.is_none())
                })
                .unwrap_or(target_workspace);
            let _ = self.set_workspace_machine_place(place_ws, host_label.to_owned());
        }
        self.board.focus(panel_id);
        self.reveal_selected_panel(ctx, panel_id);
        ctx.request_repaint();
        let panel_local_id = self
            .board
            .panel(panel_id)
            .map(|panel| panel.local_id.clone())
            .unwrap_or_default();
        let panel_session = self
            .board
            .panel(panel_id)
            .and_then(|panel| panel.machine_session().map(str::to_owned));
        MachineOutcome::opened(outcome_machine, panel_local_id, panel_session)
    }

    fn write_machine_answer(&mut self, answer: MachineAnswer) {
        let request_id = answer.request.request_id.clone();
        let deadline_at_millis = answer.request.deadline_at_millis;
        let root = answer.root.clone();
        let request = answer.request.clone();
        let outcome = answer.outcome.clone();
        self.machine_claim.writing += 1;
        self.browser_create_host.io.then(
            move || complete_machine_request(root.as_deref(), &request, outcome),
            move |app, written| {
                app.machine_claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "the coordination worker could not answer a machine request yet");
                app.machine_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    fn retry_machine_answers(&mut self) -> bool {
        let due = self.machine_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_machine_answer(answer.result);
        }
        retried
    }

    /// Refuses claimed machine requests that no frame will apply because the
    /// board is exiting or switching sessions.
    pub(in crate::app) fn refuse_claimed_machine_requests(&mut self) {
        for item in std::mem::take(&mut self.machine_claim.claimed) {
            let op = item.request.operation.operation_name();
            let outcome = if item.request.deadline_at_millis <= manifest::now_millis() {
                MachineOutcome::failed(op, "request_expired", "Machine request expired before dispatch", true)
            } else {
                MachineOutcome::failed(op, HOST_RETIRING.0, HOST_RETIRING.1, true)
            };
            self.write_machine_answer(MachineAnswer::new(item.root, item.request, outcome));
        }
    }
}

fn claim_requests(root: Option<&Path>) -> Vec<ClaimedMachineRequest> {
    let host = manifest::host_instance();
    let claimed = match root {
        Some(root) => machine::claim_at(root, host),
        None => machine::claim(host),
    };
    match claimed {
        Ok(requests) => requests
            .into_iter()
            .map(|request| ClaimedMachineRequest {
                root: root.map(Path::to_path_buf),
                request,
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "could not poll machine requests");
            Vec::new()
        }
    }
}

fn complete_machine_request(
    root: Option<&Path>,
    request: &machine::Request,
    outcome: MachineOutcome,
) -> std::io::Result<()> {
    match root {
        Some(root) => machine::complete_at(root, request, outcome),
        None => machine::complete(request, outcome),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use horizon_core::browser::manifest::{
        self,
        machine::{self, MachineOperation, MachineOutcome, MachinePanelPreset},
    };
    use horizon_core::{RuntimeState, StartupChooser, StartupDecision, StartupPromptReason, WorkspacePlace};

    use crate::app::DeviceRequestBridge;
    use crate::app::test_support::{test_app, test_app_with_startup, wake_counter};

    fn enqueue_and_wait(
        bridge: &DeviceRequestBridge,
        root: &std::path::Path,
        identity: manifest::AgentIdentity<'_>,
        operation: MachineOperation,
    ) -> MachineOutcome {
        let request = machine::enqueue_at(root, identity, operation, Duration::from_secs(10)).expect("enqueue");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            bridge.poll_on_ui_thread();
            if let Some(outcome) = machine::take_result_at(root, &request).expect("take result") {
                return outcome;
            }
            assert!(Instant::now() < deadline, "timed out waiting for machine response");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn live_host_handles_set_list_open_focus_and_remove_off_ui_thread() {
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let ws = app.board.create_workspace("Work");
        app.board.active_workspace = Some(ws);
        let root = tempfile::tempdir().expect("queue root");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);

        let actor = manifest::live_host::external_actor_with_nonce("test1234").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));

        // 1. Set registers gpu-box and updates the live catalog immediately.
        let set_outcome = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
                name: "gpu-box".into(),
                host: "127.0.0.1".into(),
                user: Some("root".into()),
                port: Some(1),
                folder: Some("/workspace".into()),
                provider: Some("RunPod".into()),
                size: Some("NVIDIA A40".into()),
                place: Some("EU-SE-1".into()),
                price_per_hour: Some("$0.59/h".into()),
                ..horizon_core::machines_file::RegisteredMachinePatch::default()
            })),
        );
        assert!(set_outcome.ok, "{set_outcome:?}");
        assert!(set_outcome.live_host_notified);
        assert_eq!(set_outcome.machines.as_ref().map(Vec::len), Some(1));
        bridge.with_app(|app| {
            let host = app.remote_hosts_catalog.find("gpu-box").expect("in live catalog");
            assert!(host.sources.machines_file);
            assert_eq!(
                host.machine_facts.as_ref().and_then(|f| f.size.as_deref()),
                Some("NVIDIA A40")
            );
        });

        // 2. List reflects the registered machine.
        let list_outcome = enqueue_and_wait(&bridge, root.path(), identity, MachineOperation::List);
        assert!(list_outcome.ok);
        assert_eq!(list_outcome.machines.as_ref().map(Vec::len), Some(1));

        // 3. Open spawns a tmux SSH panel and places the workspace when requested.
        let open_outcome = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: Some("work_1".into()),
                preset: Some(MachinePanelPreset::Shell),
                folder: None,
                place_workspace: Some(true),
            },
        );
        assert!(open_outcome.ok, "{open_outcome:?}");
        assert_eq!(open_outcome.session.as_deref(), Some("work_1"));
        let first_panel_id = open_outcome.panel_id.clone().expect("panel_id");
        bridge.with_app(|app| {
            assert_eq!(app.board.panels.len(), 1);
            assert_eq!(
                app.board.workspace(ws).map(|w| w.place.clone()),
                Some(WorkspacePlace::Machine("gpu-box".into()))
            );
        });

        // 4. Re-opening the same (machine, session) focuses the existing panel without creating a duplicate.
        let focus_outcome = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: Some("work_1".into()),
                preset: None,
                folder: None,
                place_workspace: None,
            },
        );
        assert!(focus_outcome.ok);
        assert_eq!(focus_outcome.panel_id.as_deref(), Some(first_panel_id.as_str()));
        bridge.with_app(|app| {
            assert_eq!(app.board.panels.len(), 1);
        });

        // 5. Remove deletes gpu-box from machines.json and refreshes the live catalog.
        let remove_outcome = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Remove { name: "gpu-box".into() },
        );
        assert!(remove_outcome.ok, "{remove_outcome:?}");
        assert_eq!(remove_outcome.machines.as_ref().map(Vec::len), Some(0));
        bridge.with_app(|app| {
            assert!(app.remote_hosts_catalog.find("gpu-box").is_none());
            app.board.shutdown_terminal_panels();
        });
    }

    fn install_ephemeral_bridge() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        std::sync::Arc<DeviceRequestBridge>,
        horizon_core::WorkspaceId,
    ) {
        let (home_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let ws = app.board.create_workspace("Work");
        app.board.active_workspace = Some(ws);
        let root = tempfile::tempdir().expect("queue root");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        (home_temp, root, bridge, ws)
    }

    #[test]
    fn partial_set_and_open_folder_override_preserve_stored_machine_fields() {
        let (_home, root, bridge, _ws) = install_ephemeral_bridge();

        let actor = manifest::live_host::external_actor_with_nonce("partial1").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let seeded = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
                name: "gpu-box".into(),
                host: "127.0.0.1".into(),
                user: Some("root".into()),
                port: Some(1),
                folder: Some("/workspace".into()),
                provider: Some("RunPod".into()),
                size: Some("NVIDIA A40".into()),
                place: Some("EU-SE-1".into()),
                price_per_hour: Some("$0.59/h".into()),
                ..horizon_core::machines_file::RegisteredMachinePatch::default()
            })),
        );
        assert!(seeded.ok);

        let partial = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
                name: "gpu-box".into(),
                host: "127.0.0.1".into(),
                folder: Some("/workspace/repo".into()),
                price_per_hour: Some(String::new()),
                ..horizon_core::machines_file::RegisteredMachinePatch::default()
            })),
        );
        assert!(partial.ok, "{partial:?}");

        let base_open = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: None,
                preset: None,
                folder: None,
                place_workspace: None,
            },
        );
        assert!(base_open.ok);
        let first_id = base_open.panel_id.expect("base panel");

        let folder_open = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: None,
                preset: None,
                folder: Some("/workspace/sub".into()),
                place_workspace: None,
            },
        );
        assert!(folder_open.ok, "{folder_open:?}");
        assert_ne!(folder_open.panel_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(
            folder_open.machine.as_ref().and_then(|m| m.folder.as_deref()),
            Some("/workspace/repo")
        );
        bridge.with_app(|app| {
            let host = app.remote_hosts_catalog.find("gpu-box").expect("in catalog");
            assert_eq!(host.ssh_connection.port, Some(1));
            assert_eq!(host.default_folder.as_deref(), Some("/workspace/repo"));
            assert_eq!(
                host.machine_facts.as_ref().and_then(|f| f.price_per_hour.as_deref()),
                None
            );
            let sub_panel = app
                .board
                .panels
                .iter()
                .find(|p| p.local_id != first_id)
                .expect("sub panel");
            let cmd = sub_panel
                .ssh_connection
                .as_ref()
                .and_then(|c| c.remote_command.as_deref())
                .expect("cmd");
            assert!(cmd.contains("-c '/workspace/sub'"), "{cmd}");
            app.board.shutdown_terminal_panels();
        });
    }

    #[test]
    fn open_refuses_when_startup_session_chooser_is_open() {
        let chooser = StartupChooser {
            reason: StartupPromptReason::MultipleRecoverable,
            config_path: String::new(),
            sessions: Vec::new(),
        };
        let (_temp, ctx, app) = test_app_with_startup(StartupDecision::Choose(chooser));
        let root = tempfile::tempdir().expect("queue root");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);

        let actor = manifest::live_host::external_actor_with_nonce("chooser1").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let outcome = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: None,
                preset: None,
                folder: None,
                place_workspace: None,
            },
        );
        assert!(!outcome.ok);
        assert_eq!(outcome.code.as_deref(), Some("session_not_open"));
    }

    fn register_test_machine(
        bridge: &DeviceRequestBridge,
        root: &std::path::Path,
        identity: manifest::AgentIdentity<'_>,
        name: &str,
        folder: &str,
    ) {
        let outcome = enqueue_and_wait(
            bridge,
            root,
            identity,
            MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
                name: name.into(),
                host: "127.0.0.1".into(),
                user: Some("root".into()),
                port: Some(1),
                folder: Some(folder.into()),
                ..horizon_core::machines_file::RegisteredMachinePatch::default()
            })),
        );
        assert!(outcome.ok, "{outcome:?}");
    }

    #[test]
    fn same_machine_replacement_preserves_remote_folder_across_mcp_and_ui_actions() {
        use crate::remote_hosts_overlay::WorkspaceChoice;

        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let ws = app.board.create_workspace("API");
        app.board.active_workspace = Some(ws);
        let api_place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api"));
        let ws_place = |app: &super::HorizonApp| app.board.workspace(ws).map(|w| w.place.clone());
        assert!(app.board.set_workspace_place(ws, api_place.clone()));

        let _ = app.place_workspace_from_overlay(&ctx, "gpu-box".into(), &WorkspaceChoice::Existing(ws));
        assert_eq!(ws_place(&app), Some(api_place.clone()));
        app.place_active_workspace_on_machine(&ctx, "gpu-box".into());
        assert_eq!(ws_place(&app), Some(api_place.clone()));

        let root = tempfile::tempdir().expect("queue root");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        let actor = manifest::live_host::external_actor_with_nonce("folder12").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        register_test_machine(&bridge, root.path(), identity, "gpu-box", "/workspace/default");
        register_test_machine(&bridge, root.path(), identity, "build-1", "/srv/build");

        let opened = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: Some("api_1".into()),
                preset: Some(MachinePanelPreset::Shell),
                folder: None,
                place_workspace: Some(true),
            },
        );
        assert!(opened.ok, "{opened:?}");
        bridge.with_app(|app| {
            assert_eq!(ws_place(app), Some(api_place.clone()));
            let cmd = app.board.panels[0]
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref())
                .unwrap_or_default();
            assert!(cmd.contains("-c '/workspace/api'"), "cmd: {cmd}");
        });

        let focused = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: Some("api_1".into()),
                preset: None,
                folder: None,
                place_workspace: Some(true),
            },
        );
        assert!(focused.ok, "{focused:?}");
        bridge.with_app(|app| assert_eq!(ws_place(app), Some(api_place.clone())));

        let switched = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "build-1".into(),
                session: Some("b_1".into()),
                preset: Some(MachinePanelPreset::Shell),
                folder: None,
                place_workspace: Some(true),
            },
        );
        assert!(switched.ok, "{switched:?}");
        bridge.with_app(|app| {
            assert_eq!(ws_place(app), Some(WorkspacePlace::Machine("build-1".into())));
            app.board.shutdown_terminal_panels();
        });
    }

    #[test]
    fn open_folder_override_beats_workspace_remote_folder_without_mutating_place() {
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let ws = app.board.create_workspace("API");
        app.board.active_workspace = Some(ws);
        let api_place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api"));
        assert!(app.board.set_workspace_place(ws, api_place.clone()));

        let root = tempfile::tempdir().expect("queue root");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        let actor = manifest::live_host::external_actor_with_nonce("folder34").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        register_test_machine(&bridge, root.path(), identity, "gpu-box", "/workspace/default");

        let sub_opened = enqueue_and_wait(
            &bridge,
            root.path(),
            identity,
            MachineOperation::Open {
                name: "gpu-box".into(),
                session: Some("api_sub".into()),
                preset: Some(MachinePanelPreset::Shell),
                folder: Some("/workspace/sub".into()),
                place_workspace: Some(true),
            },
        );
        assert!(sub_opened.ok, "{sub_opened:?}");
        bridge.with_app(|app| {
            assert_eq!(app.board.workspace(ws).map(|w| w.place.clone()), Some(api_place));
            let sub_cmd = app.board.panels[0]
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref())
                .unwrap_or_default();
            assert!(sub_cmd.contains("-c '/workspace/sub'"), "sub_cmd: {sub_cmd}");
            app.board.shutdown_terminal_panels();
        });
    }

    #[test]
    fn an_empty_machine_claim_does_not_wake_and_a_claim_that_took_a_request_wakes() {
        let (_home, mut app) = test_app();
        app.settle_browser_host_io();
        let (ctx, wakes) = wake_counter();
        app.browser_create_host.io.wake_with(&ctx);
        let root = tempfile::tempdir().expect("queue root");

        app.drain_machine_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(!app.machine_claim.claiming);

        let actor = manifest::live_host::external_actor_with_nonce("wake1234").expect("actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        machine::enqueue_at(root.path(), identity, MachineOperation::List, Duration::from_secs(10)).expect("enqueue");
        app.machine_claim.last_poll = None;

        app.drain_machine_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }
}
