use super::{
    super::{
        HorizonApp,
        browser_request_claims::HOST_RETIRING,
        device_requests::{HostCaller, HostCallerError},
    },
    Session,
    claim::{CastAnswer, ClaimedCastRequest},
};
use castctl_airplay::{CastSession, CastStatus, PairingStore};
use horizon_core::WorkspaceId;
use horizon_core::browser::manifest::{
    self,
    cast::{
        CastOperation, CastOrientation, CastOutcome, CastReceiver, CastResolution, CastSessionInfo, CastSource,
        CastSourceInfo,
    },
};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CastCaller {
    WorkspaceAgent,
    User,
}
/// The parts of a `CastOperation::Start` that `start_cast` needs.
#[derive(Clone, Copy)]
struct StartRequest<'a> {
    receiver_id: &'a str,
    source: &'a CastSource,
    orientation: CastOrientation,
    resolution: CastResolution,
}

impl HorizonApp {
    /// Applies claimed cast requests, retries any cast answers whose worker
    /// writes failed, and asks the coordination worker for newly queued
    /// requests without blocking the UI thread.
    pub(in crate::app) fn drain_cast_requests(&mut self, ctx: &egui::Context, root: Option<&Path>) {
        self.apply_browser_host_io();
        for item in std::mem::take(&mut self.casting.claim.claimed) {
            self.apply_claimed_cast_request(item, ctx);
        }
        self.retry_cast_answers();
        self.claim_cast_requests(root);
    }

    fn resolve_cast_workspace(&self, actor: &str) -> Result<WorkspaceId, &'static str> {
        match self.resolve_host_caller(actor) {
            Ok(
                HostCaller::Panel { workspace_id, .. }
                | HostCaller::External {
                    workspace_id: Some(workspace_id),
                },
            ) => Ok(workspace_id),
            Ok(HostCaller::External { workspace_id: None }) => {
                Err("Create a workspace in the Horizon window before using cast")
            }
            Err(HostCallerError::SessionNotOpen) => {
                Err("Select or create a session in the Horizon window before using cast")
            }
            Err(HostCallerError::CallerUnavailable) => Err("Calling agent is no longer available"),
        }
    }

    fn apply_claimed_cast_request(&mut self, item: ClaimedCastRequest, ctx: &egui::Context) {
        if item.request.deadline_at_millis <= manifest::now_millis() {
            self.write_cast_answer(CastAnswer::new(
                item.root,
                item.request,
                CastOutcome::failed("Request expired"),
            ));
            return;
        }
        let workspace = match self.resolve_cast_workspace(&item.request.actor) {
            Ok(workspace) => workspace,
            Err(message) => {
                self.write_cast_answer(CastAnswer::new(item.root, item.request, CastOutcome::failed(message)));
                return;
            }
        };
        match &item.request.operation {
            CastOperation::Paired => self.dispatch_paired_request(item, ctx),
            CastOperation::Forget { receiver_id } => {
                let receiver_id = receiver_id.clone();
                self.dispatch_forget_request(item, receiver_id, ctx);
            }
            _ => {
                let outcome = self.cast_operation(workspace, &item.request.operation, ctx);
                self.write_cast_answer(CastAnswer::new(item.root, item.request, outcome));
            }
        }
    }

    fn dispatch_paired_request(&mut self, item: ClaimedCastRequest, ctx: &egui::Context) {
        let directory = self.casting.pairing_directory.clone();
        let ctx = ctx.clone();
        self.casting.claim.async_ops += 1;
        self.browser_create_host.io.then(
            move || PairingStore::list(&directory).map_err(|error| error.to_string()),
            move |app, result| {
                app.casting.claim.async_ops -= 1;
                let error = match result {
                    Some(Ok(receivers)) => {
                        app.casting.paired_refresh = None;
                        app.casting.paired_refresh_pending = false;
                        app.casting.paired_receivers = receivers;
                        app.casting.pairing_error = None;
                        None
                    }
                    Some(Err(error)) => {
                        app.casting.pairing_error = Some(error.clone());
                        Some(error)
                    }
                    None => Some("Could not read saved pairings".into()),
                };
                app.finish_async_cast_request(item, &ctx, error);
            },
        );
    }

    fn dispatch_forget_request(&mut self, item: ClaimedCastRequest, receiver_id: String, ctx: &egui::Context) {
        if self.casting.receiver_busy(&receiver_id) {
            self.write_cast_answer(CastAnswer::new(
                item.root,
                item.request,
                CastOutcome::failed("Stop this TV's session before forgetting its pairing"),
            ));
            return;
        }
        let directory = self.casting.pairing_directory.clone();
        let ctx = ctx.clone();
        self.casting.forgetting.insert(receiver_id.clone());
        self.casting.claim.async_ops += 1;
        let worker_receiver_id = receiver_id.clone();
        self.browser_create_host.io.then(
            move || {
                PairingStore::new(directory, worker_receiver_id, String::new())
                    .forget()
                    .map_err(|error| error.to_string())
            },
            move |app, result| {
                app.casting.claim.async_ops -= 1;
                app.casting.forgetting.remove(&receiver_id);
                let error = match result {
                    Some(Ok(())) => {
                        app.casting.apply_forgotten_pairing(&receiver_id);
                        None
                    }
                    Some(Err(error)) => Some(error),
                    None => Some("Could not forget saved pairing".into()),
                };
                app.finish_async_cast_request(item, &ctx, error);
            },
        );
    }

    fn finish_async_cast_request(&mut self, item: ClaimedCastRequest, ctx: &egui::Context, error: Option<String>) {
        let outcome = if self.browser_host_retiring() {
            CastOutcome::failed(HOST_RETIRING.1)
        } else {
            match self.resolve_cast_workspace(&item.request.actor) {
                Ok(workspace) => {
                    let mut snapshot = self.cast_snapshot(workspace, ctx);
                    snapshot.error = error;
                    snapshot
                }
                Err(message) => CastOutcome::failed(message),
            }
        };
        ctx.request_repaint();
        self.write_cast_answer(CastAnswer::new(item.root, item.request, outcome));
    }

    /// Starts forgetting one saved receiver pairing on the coordination worker
    /// for UI controls. Returns an immediate error if that receiver is busy.
    pub(in crate::app) fn forget_cast_pairing_for_ui(&mut self, receiver_id: String) -> Option<String> {
        if self.casting.receiver_busy(&receiver_id) {
            return Some("Stop this TV's session before forgetting its pairing".into());
        }
        let directory = self.casting.pairing_directory.clone();
        self.casting.forgetting.insert(receiver_id.clone());
        let worker_receiver_id = receiver_id.clone();
        self.browser_create_host.io.then(
            move || {
                PairingStore::new(directory, worker_receiver_id, String::new())
                    .forget()
                    .map_err(|error| error.to_string())
            },
            move |app, result| {
                app.casting.forgetting.remove(&receiver_id);
                match result {
                    Some(Ok(())) => {
                        app.casting.apply_forgotten_pairing(&receiver_id);
                        app.set_remote_device_error(None);
                    }
                    Some(Err(error)) => {
                        app.set_remote_device_error(Some(error.clone()));
                        app.casting.notify(error);
                    }
                    None => {
                        let error = "Could not forget saved pairing".to_string();
                        app.set_remote_device_error(Some(error.clone()));
                        app.casting.notify(error);
                    }
                }
            },
        );
        None
    }

    pub(in crate::app) fn cast_operation(
        &mut self,
        workspace: WorkspaceId,
        operation: &CastOperation,
        ctx: &egui::Context,
    ) -> CastOutcome {
        self.cast_operation_for(workspace, operation, ctx, CastCaller::WorkspaceAgent)
    }
    pub(super) fn cast_user_operation(
        &mut self,
        workspace: WorkspaceId,
        operation: &CastOperation,
        ctx: &egui::Context,
    ) -> CastOutcome {
        self.cast_operation_for(workspace, operation, ctx, CastCaller::User)
    }
    pub(super) fn application_cast_approved(&self, workspace: WorkspaceId) -> bool {
        self.board
            .workspace(workspace)
            .is_some_and(|workspace| self.casting.application_approval.permits(&workspace.local_id))
    }
    pub(super) fn set_application_cast_approval(&mut self, workspace: WorkspaceId, approved: bool) {
        // A new grant replaces the old one. Revoke the old controller's sessions first.
        for session in &mut self.casting.sessions {
            if session.agent_controlled && matches!(session.source, CastSource::Application { .. }) {
                session.scaling = None;
                session.worker.stop();
            }
        }
        self.casting.application_approval.revoke();
        if approved && let Some(workspace) = self.board.workspace(workspace) {
            self.casting.application_approval.grant(workspace.local_id.clone());
        }
    }
    fn cast_operation_for(
        &mut self,
        workspace: WorkspaceId,
        operation: &CastOperation,
        ctx: &egui::Context,
        caller: CastCaller,
    ) -> CastOutcome {
        if self.casting.poll() {
            ctx.request_repaint();
        }
        let result = (|| -> Result<(), String> {
            match operation {
                CastOperation::Discover => self.casting.discover(),
                CastOperation::Sources | CastOperation::Status => {}
                CastOperation::Paired => self.casting.refresh_pairings(),
                CastOperation::Forget { receiver_id } => {
                    if let Some(error) = self.forget_cast_pairing_for_ui(receiver_id.clone()) {
                        return Err(error);
                    }
                }
                CastOperation::Start {
                    receiver_id,
                    source,
                    orientation,
                    resolution,
                } => self.start_cast(
                    workspace,
                    StartRequest {
                        receiver_id,
                        source,
                        orientation: *orientation,
                        resolution: *resolution,
                    },
                    ctx,
                    caller,
                )?,
                CastOperation::Pair { receiver_id, pin } => {
                    let session = self
                        .casting
                        .sessions
                        .iter()
                        .find(|session| session.receiver_id == *receiver_id && session.workspace == workspace)
                        .ok_or("No pairing session in this workspace")?;
                    session
                        .worker
                        .pair(zeroize::Zeroizing::new(pin.clone()))
                        .map_err(|error| error.to_string())?;
                }
                CastOperation::Stop { receiver_id } => {
                    if let Some(session) = self
                        .casting
                        .sessions
                        .iter_mut()
                        .find(|session| session.receiver_id == *receiver_id && session.workspace == workspace)
                    {
                        session.scaling = None;
                        session.worker.stop();
                    }
                }
            }
            Ok(())
        })();
        ctx.request_repaint();
        let mut outcome = self.cast_snapshot(workspace, ctx);
        outcome.error = result.err().or_else(|| {
            matches!(
                operation,
                CastOperation::Discover | CastOperation::Status | CastOperation::Sources
            )
            .then(|| self.casting.discovery_error.clone())
            .flatten()
        });
        outcome
    }
    fn start_cast(
        &mut self,
        workspace: WorkspaceId,
        request: StartRequest<'_>,
        ctx: &egui::Context,
        caller: CastCaller,
    ) -> Result<(), String> {
        let StartRequest {
            receiver_id,
            source,
            orientation,
            resolution,
        } = request;
        self.validate_cast_start(workspace, source, receiver_id, ctx, caller)?;
        let receiver = self
            .casting
            .receivers
            .iter()
            .find(|receiver| receiver.id == *receiver_id)
            .ok_or("Discover and select an Apple TV first")?;
        let store = PairingStore::new(
            self.casting.pairing_directory.clone(),
            receiver.id.clone(),
            receiver.name.clone(),
        );
        let format = super::video_format(orientation, resolution);
        let (width, height) = format.dimensions();
        let repaint = ctx.clone();
        let scaling = super::scaling::Scaler::new((usize::from(width), usize::from(height)), move || {
            repaint.request_repaint();
        })
        .map_err(|error| error.to_string())?;
        let worker =
            CastSession::start_remembered(receiver.address, format, store).map_err(|error| error.to_string())?;
        self.casting
            .sessions
            .retain(|session| session.receiver_id != *receiver_id);
        self.casting.sessions.push(Session {
            generation: std::time::Instant::now(),
            receiver_id: receiver_id.to_owned(),
            workspace,
            source: source.clone(),
            orientation,
            resolution,
            worker,
            scaling: Some(scaling),
            failure_notified: false,
            agent_controlled: caller == CastCaller::WorkspaceAgent,
        });
        self.casting.notice = None;
        if caller == CastCaller::WorkspaceAgent && matches!(source, CastSource::Application {}) {
            self.close_application_cast_controls(ctx);
        }
        Ok(())
    }
    fn close_application_cast_controls(&mut self, ctx: &egui::Context) {
        self.casting.dismiss_picker(ctx);
    }
    fn validate_cast_start(
        &self,
        workspace: WorkspaceId,
        source: &CastSource,
        receiver_id: &str,
        ctx: &egui::Context,
        caller: CastCaller,
    ) -> Result<(), String> {
        if matches!(source, CastSource::Application { .. })
            && caller == CastCaller::WorkspaceAgent
            && !self.application_cast_approved(workspace)
        {
            return Err("Entire Horizon requires user approval in the Cast picker for this workspace".into());
        }
        if self.casting.receiver_busy(receiver_id) {
            return Err("This TV already has a casting or pairing session".into());
        }
        self.cast_source_rect(workspace, source, ctx)?;
        Ok(())
    }
    pub(super) fn cast_snapshot(&self, workspace: WorkspaceId, ctx: &egui::Context) -> CastOutcome {
        let mut sources: Vec<_> = self
            .board
            .panels
            .iter()
            .filter(|panel| panel.workspace_id == workspace)
            .map(|panel| {
                let source = CastSource::Panel {
                    id: panel.local_id.clone(),
                };
                CastSourceInfo {
                    available: self.cast_source_rect(workspace, &source, ctx).is_ok(),
                    source,
                    name: panel.title.clone(),
                    requires_user_approval: false,
                }
            })
            .collect();
        if let Some(value) = self.board.workspace(workspace) {
            let source = CastSource::Workspace {
                id: value.local_id.clone(),
            };
            sources.push(CastSourceInfo {
                available: self.cast_source_rect(workspace, &source, ctx).is_ok(),
                source,
                name: value.name.clone(),
                requires_user_approval: false,
            });
        }
        sources.push(CastSourceInfo {
            source: CastSource::Application {},
            name: "Entire Horizon".into(),
            available: self
                .cast_source_rect(workspace, &CastSource::Application {}, ctx)
                .is_ok(),
            requires_user_approval: !self.application_cast_approved(workspace),
        });
        let sessions = self
            .casting
            .sessions
            .iter()
            .filter(|session| session.workspace == workspace)
            .map(|session| {
                let (state, error) = match session.worker.status() {
                    CastStatus::Connecting => ("connecting", None),
                    CastStatus::PinRequired => ("pin_required", None),
                    CastStatus::Starting => ("starting", None),
                    CastStatus::Streaming { .. } => ("streaming", None),
                    CastStatus::Stopping => ("stopping", None),
                    CastStatus::Stopped => ("stopped", None),
                    CastStatus::Failed(error) => ("failed", Some(error)),
                };
                let encoding = session.worker.encoding();
                CastSessionInfo {
                    receiver_id: session.receiver_id.clone(),
                    source: session.source.clone(),
                    orientation: session.orientation,
                    resolution: session.resolution,
                    state: state.into(),
                    frames: session.worker.frames_sent(),
                    encoder: encoding.as_ref().map(|selection| selection.backend.as_str().into()),
                    scaler: encoding.as_ref().map(|selection| selection.backend.scaler().into()),
                    encoder_fallback: encoding.and_then(|selection| selection.fallback_reason),
                    error,
                }
            })
            .collect();
        CastOutcome {
            paired_receivers: self
                .casting
                .paired_receivers
                .iter()
                .map(|receiver| CastReceiver {
                    id: receiver.id.clone(),
                    name: receiver.name.clone(),
                })
                .collect(),
            receivers: self
                .casting
                .receivers
                .iter()
                .map(|receiver| CastReceiver {
                    id: receiver.id.clone(),
                    name: receiver.name.clone(),
                })
                .collect(),
            sources,
            sessions,
            discovering: self.casting.discovery.is_some(),
            error: self.casting.discovery_error.clone(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::app::{
        DeviceRequestBridge,
        test_support::{editor_workspace_state, test_app_with_startup},
    };
    use crate::test_egui::DiscardTextures;
    use horizon_core::{PanelKind, RuntimeState, StartupDecision};
    use std::time::Duration;

    pub(in crate::app::casting) fn synthetic_pairing_receiver(
        ip: &str,
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind((ip, 0)).expect("private receiver");
        let address = listener.local_addr().expect("address");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let worker = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline, "receiver never connected");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("bounded receiver");
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).expect("pair request");
                request.push(byte[0]);
            }
            assert!(request.starts_with(b"POST /pair-pin-start "));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nCSeq: 1\r\nContent-Length: 0\r\n\r\n")
                .expect("pair response");
            assert_eq!(socket.read(&mut byte).expect("session closes"), 0);
        });
        (address, worker)
    }

    pub(in crate::app::casting) fn await_pairing(worker: &CastSession) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while worker.status() != CastStatus::PinRequired {
            assert!(
                std::time::Instant::now() < deadline,
                "pairing did not start: {:?}",
                worker.status()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn open_application_picker(app: &mut HorizonApp, workspace: WorkspaceId, receiver: &str) {
        app.casting.picker = Some(super::super::Picker {
            anchor: app
                .board
                .panels
                .iter()
                .find(|panel| panel.workspace_id == workspace)
                .map_or(super::super::Anchor::Workspace, |panel| {
                    super::super::Anchor::Panel(panel.id)
                }),
            anchor_rect: None,
            workspace,
            source: CastSource::Application {},
            receiver: Some(receiver.into()),
            orientation: CastOrientation::default(),
            resolution: CastResolution::default(),
            pin: zeroize::Zeroizing::new(String::new()),
            position: None,
            binding: None,
        });
        app.casting.control_menus = Some([egui::LayerId::background(); 2]);
    }

    #[test]
    fn replacing_and_revoking_consent_stops_only_agent_application_sessions() {
        let state = RuntimeState {
            workspaces: vec![
                editor_workspace_state("first", [0.0, 0.0]),
                editor_workspace_state("second", [600.0, 0.0]),
            ],
            ..RuntimeState::default()
        };
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(state),
        });
        let _ = ctx
            .run_ui(crate::app::test_support::raw_input([1600.0, 1000.0], None), |_| {})
            .discard_textures();
        let first = app.board.workspaces[0].id;
        let second = app.board.workspaces[1].id;
        let mut peers = Vec::new();
        for (id, ip) in [
            ("manual", "127.251.123.1"),
            ("first-agent", "127.251.123.2"),
            ("second-agent", "127.251.123.3"),
        ] {
            let (address, peer) = synthetic_pairing_receiver(ip);
            peers.push(peer);
            app.casting.receivers.push(castctl_airplay::Receiver {
                id: id.into(),
                name: id.into(),
                address,
            });
        }
        let start = |id: &str| CastOperation::Start {
            receiver_id: id.into(),
            source: CastSource::Application {},
            orientation: CastOrientation::default(),
            resolution: CastResolution::default(),
        };
        assert!(app.cast_user_operation(first, &start("manual"), &ctx).error.is_none());
        await_pairing(&app.casting.sessions[0].worker);
        assert!(
            !app.application_cast_approved(first),
            "manual casting must not grant agent permission"
        );
        app.set_application_cast_approval(first, true);
        open_application_picker(&mut app, first, "first-agent");
        assert!(app.cast_operation(first, &start("first-agent"), &ctx).error.is_none());
        assert!(
            app.casting.picker.is_none(),
            "the approved start must allow its first safe image"
        );
        assert!(
            app.casting.control_menus.is_some(),
            "retain known layers through the next frame"
        );
        await_pairing(&app.casting.sessions[1].worker);
        app.set_application_cast_approval(second, true);
        let replacement_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !app.casting.sessions[1].worker.finished() {
            assert!(
                std::time::Instant::now() < replacement_deadline,
                "replaced agent session did not stop"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !app.casting.sessions[0].worker.finished(),
            "replacement must preserve the manual session"
        );
        assert!(!app.application_cast_approved(first));
        assert!(app.application_cast_approved(second));
        assert!(app.cast_operation(second, &start("second-agent"), &ctx).error.is_none());
        await_pairing(&app.casting.sessions[2].worker);
        app.set_application_cast_approval(second, false);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while app
            .casting
            .sessions
            .iter()
            .filter(|session| session.agent_controlled)
            .any(|session| !session.worker.finished())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "revoked agent sessions did not stop"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !app.casting.sessions[0].worker.finished(),
            "manual session must remain independent"
        );
        assert!(app.casting.stop_and_wait(Duration::from_secs(3)));
        for peer in peers {
            peer.join().expect("clean receiver closure");
        }
    }

    #[test]
    fn removing_the_approved_workspace_stops_its_application_session() {
        let state = RuntimeState {
            workspaces: vec![
                editor_workspace_state("controller", [0.0, 0.0]),
                editor_workspace_state("remaining", [600.0, 0.0]),
            ],
            ..RuntimeState::default()
        };
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(state),
        });
        let workspace = app.board.workspaces[0].id;
        let (address, peer) = synthetic_pairing_receiver("127.251.123.4");
        app.casting.receivers.push(castctl_airplay::Receiver {
            id: "removed-controller".into(),
            name: "Synthetic TV".into(),
            address,
        });
        app.set_application_cast_approval(workspace, true);
        let start = CastOperation::Start {
            receiver_id: "removed-controller".into(),
            source: CastSource::Application {},
            orientation: CastOrientation::default(),
            resolution: CastResolution::default(),
        };
        assert!(app.cast_operation(workspace, &start, &ctx).error.is_none());
        await_pairing(&app.casting.sessions[0].worker);
        app.board.remove_workspace(workspace);
        assert!(!app.application_cast_approved(workspace));
        let _ = ctx
            .run_ui(crate::app::test_support::raw_input([1600.0, 1000.0], None), |ui| {
                assert!(
                    app.cast_source_rect(workspace, &CastSource::Application {}, ui.ctx())
                        .is_err()
                );
                app.cast_frame(ui.ctx());
            })
            .discard_textures();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !app.casting.sessions[0].worker.finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "removing consent scope must stop capture automatically"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.casting.sessions[0].worker.status(), CastStatus::Stopped);
        assert!(app.casting.stop_and_wait(Duration::from_secs(3)));
        peer.join().expect("removed workspace closes its receiver");
    }

    #[test]
    fn application_start_requires_the_users_workspace_grant() {
        let state = RuntimeState {
            workspaces: vec![
                editor_workspace_state("first", [0.0, 0.0]),
                editor_workspace_state("second", [600.0, 0.0]),
            ],
            ..RuntimeState::default()
        };
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(state),
        });
        let first = app.board.workspaces[0].id;
        let second = app.board.workspaces[1].id;
        let start = CastOperation::Start {
            receiver_id: "not-discovered".into(),
            source: CastSource::Application {},
            orientation: CastOrientation::default(),
            resolution: CastResolution::default(),
        };
        assert!(
            app.cast_operation(first, &start, &ctx)
                .error
                .expect("denied")
                .contains("user approval")
        );
        app.set_application_cast_approval(first, true);
        assert!(app.application_cast_approved(first));
        assert!(!app.application_cast_approved(second));
        assert!(
            !app.cast_operation(first, &start, &ctx)
                .error
                .expect("unavailable receiver")
                .contains("user approval")
        );
        assert!(
            app.cast_operation(second, &start, &ctx)
                .error
                .expect("other workspace")
                .contains("user approval")
        );
        app.set_application_cast_approval(first, false);
        assert!(!app.application_cast_approved(first));
        app.set_application_cast_approval(first, true);
        app.casting.reset_for_session_switch();
        assert!(!app.application_cast_approved(first));
        let source = app
            .cast_snapshot(first, &ctx)
            .sources
            .into_iter()
            .find(|source| matches!(source.source, CastSource::Application { .. }))
            .expect("application capability");
        assert!(source.requires_user_approval);
    }

    #[test]
    fn mcp_pump_answers_without_frames_and_resolves_current_workspace() {
        let state = RuntimeState {
            workspaces: vec![
                editor_workspace_state("first", [0.0, 0.0]),
                editor_workspace_state("second", [600.0, 0.0]),
            ],
            ..RuntimeState::default()
        };
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(state),
        });
        // Unit fixture supplies an agent identity without launching a real agent process.
        app.board.panels[0].kind = PanelKind::Codex;
        let actor = format!("horizon:{}", app.board.panels[0].local_id);
        let root = tempfile::tempdir().expect("root");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let request = horizon_core::browser::manifest::cast::enqueue_at(
            root.path(),
            identity,
            CastOperation::Sources,
            Duration::from_secs(5),
        )
        .expect("enqueue");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        let await_response = |request: &horizon_core::browser::manifest::cast::Request| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                bridge.poll_on_ui_thread();
                if let Some(response) =
                    horizon_core::browser::manifest::cast::take_result_at(root.path(), request).expect("result")
                {
                    return response;
                }
                assert!(std::time::Instant::now() < deadline, "answer without frame");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let response = await_response(&request);
        assert!(response.error.is_none());
        assert!(
            response
                .sources
                .iter()
                .any(|s| s.source == CastSource::Workspace { id: "first".into() })
        );
        assert!(
            !response
                .sources
                .iter()
                .any(|s| s.source == CastSource::Workspace { id: "second".into() })
        );
        let outsider = horizon_core::browser::manifest::cast::enqueue_at(
            root.path(),
            manifest::AgentIdentity::new("horizon:missing-agent", Some(manifest::host_instance())),
            CastOperation::Sources,
            Duration::from_secs(5),
        )
        .expect("enqueue outsider");
        assert!(await_response(&outsider).error.is_some());

        // External MCP caller scopes to the active workspace without granting application approval.
        let external = horizon_core::browser::manifest::cast::enqueue_at(
            root.path(),
            manifest::AgentIdentity::new("horizon:external:extsession1", Some(manifest::host_instance())),
            CastOperation::Sources,
            Duration::from_secs(5),
        )
        .expect("enqueue external");
        let external_sources = await_response(&external);
        assert!(external_sources.error.is_none());
        assert!(
            external_sources
                .sources
                .iter()
                .any(|s| s.source == CastSource::Workspace { id: "second".into() }),
            "external caller resolves to the active workspace: {external_sources:?}"
        );
        assert!(
            !external_sources
                .sources
                .iter()
                .any(|s| s.source == CastSource::Workspace { id: "first".into() })
        );
        assert!(
            external_sources
                .sources
                .iter()
                .find(|s| matches!(s.source, CastSource::Application {}))
                .is_some_and(|s| s.requires_user_approval)
        );
    }
}
