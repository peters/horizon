//! Host-side handling of `browser_credentials` MCP and CLI requests.
//!
//! Claims and answers run on `HostIo` so no file lock or disk write touches the
//! UI thread. Unlock prompts run on the credential workbench's own worker
//! thread and settle across frames or pump ticks without blocking rendering.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::{
    self,
    credentials::{self, CredentialsOperation, CredentialsOutcome, outcome_from_unlock, status_from_workbench},
};
use horizon_core::remote_browser_credential::UnlockOutcome;
use horizon_core::{BackgroundWork, PeriodicGate};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;
use super::device_requests::HostCallerError;

/// How often Horizon asks `HostIo` for waiting `browser_credentials` requests.
const CREDENTIALS_POLL: Duration = Duration::from_millis(200);

/// One answer to a claimed `browser_credentials` request.
pub(in crate::app) struct CredentialsAnswer {
    root: PathBuf,
    request: credentials::Request,
    outcome: CredentialsOutcome,
}

enum PendingWork {
    /// Waiting for an initial OS-store open or probe to settle before reporting status.
    Status { provider: Option<String> },
    /// Waiting for an interactive OS-store unlock prompt to finish.
    Unlock { receiver: Receiver<UnlockOutcome> },
    /// Waiting for post-unlock credential re-probes to settle before reporting fresh readiness.
    PostUnlockProbe { outcome: UnlockOutcome },
}

struct PendingCredentialsRequest {
    root: PathBuf,
    request: credentials::Request,
    work: PendingWork,
}

/// Outstanding `browser_credentials` coordination work owed by this host.
#[derive(Default)]
pub(in crate::app) struct BrowserCredentialsClaimState {
    work: BackgroundWork,
    poll_gate: PeriodicGate,
    claiming: bool,
    claimed: Vec<(PathBuf, credentials::Request)>,
    pending: Vec<PendingCredentialsRequest>,
    writing: usize,
    refused: RefusedAnswers<CredentialsAnswer>,
}

impl BrowserCredentialsClaimState {
    /// Whether this host still owes a claim, pending unlock/probe, or answer.
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming
            || !self.claimed.is_empty()
            || !self.pending.is_empty()
            || self.writing > 0
            || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Frame poll for `browser_credentials` requests in the default runtime root.
    pub(in crate::app) fn poll_browser_credentials_requests(&mut self) -> bool {
        self.drain_browser_credentials_requests(None)
    }

    /// Applies claimed requests, advances pending status/unlock operations,
    /// retries refused answer writes, and asks `HostIo` for new requests.
    pub(in crate::app) fn drain_browser_credentials_requests(&mut self, root: Option<&Path>) -> bool {
        self.remote_browser_credentials.poll();
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.browser_credentials_claim.claimed);
        let mut changed = !claimed.is_empty();
        for (queue_root, request) in claimed {
            self.begin_credentials_request(queue_root, request);
        }
        changed |= self.advance_pending_credentials_requests();
        let due = self.browser_credentials_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_browser_credentials_answer(answer.result);
        }
        let claim_root = root.map_or_else(credentials::default_root, Path::to_path_buf);
        self.claim_browser_credentials_requests(&claim_root);
        changed || retried
    }

    fn claim_browser_credentials_requests(&mut self, root: &Path) {
        let state = &mut self.browser_credentials_claim;
        if state.claiming || !state.poll_gate.due(&state.work, Instant::now(), CREDENTIALS_POLL) {
            return;
        }
        state.claiming = true;
        let root = root.to_path_buf();
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || {
                board.holds().then(|| {
                    credentials::claim_at(&root, manifest::host_instance())
                        .inspect_err(|error| tracing::debug!(%error, "could not claim browser_credentials requests"))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|request| (root.clone(), request))
                        .collect::<Vec<_>>()
                })
            },
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| {
                app.browser_credentials_claim.claiming = false;
                if let Some(Some(claimed)) = claimed {
                    app.browser_credentials_claim.claimed.extend(claimed);
                }
                if app.browser_host_retiring() {
                    app.refuse_claimed_browser_credentials_requests();
                }
            },
        );
    }

    fn begin_credentials_request(&mut self, root: PathBuf, request: credentials::Request) {
        let op_name = request.operation.operation_name();
        if request.host_instance != manifest::host_instance() {
            let outcome = CredentialsOutcome::failed(
                op_name,
                "wrong_host",
                "the request belongs to another Horizon host",
                true,
            );
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
            return;
        }
        if self.browser_host_retiring() {
            let outcome = CredentialsOutcome::failed(op_name, HOST_RETIRING.0, HOST_RETIRING.1, true);
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
            return;
        }
        let clock = manifest::now_millis();
        if request.is_expired(clock) {
            let outcome = CredentialsOutcome::failed(op_name, "request_expired", "credential request expired", true);
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
            return;
        }
        if let Err(error) = self.resolve_host_caller(&request.actor) {
            let (code, message) = match error {
                HostCallerError::CallerUnavailable => ("caller_gone", "requesting agent panel is no longer open"),
                HostCallerError::SessionNotOpen => ("session_not_open", "Horizon session is not open yet"),
            };
            let outcome = CredentialsOutcome::failed(op_name, code, message, true);
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
            return;
        }
        self.remote_browser_credentials
            .track_remote_config(&self.template_config.browser.remote);
        match request.operation.clone() {
            CredentialsOperation::Status { provider } => {
                if let Some(name) = provider.as_deref()
                    && !self.template_config.browser.remote.providers.contains_key(name)
                {
                    let outcome = CredentialsOutcome::failed(
                        "status",
                        "provider_unknown",
                        format!("remote provider `{name}` is not configured"),
                        true,
                    );
                    self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
                    return;
                }
                for (name, profile) in &self.template_config.browser.remote.providers {
                    if provider.as_deref().is_none_or(|wanted| wanted == name.as_str()) {
                        let _ = self.remote_browser_credentials.readiness(profile);
                    }
                }
                if self.remote_browser_credentials.is_probing() {
                    self.browser_credentials_claim.pending.push(PendingCredentialsRequest {
                        root,
                        request,
                        work: PendingWork::Status { provider },
                    });
                } else {
                    let outcome = status_from_workbench(
                        &self.template_config.browser.remote,
                        &mut self.remote_browser_credentials,
                        provider.as_deref(),
                        true,
                    );
                    self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
                }
            }
            CredentialsOperation::Unlock { timeout_millis } => {
                let wait = request.bounded_unlock_wait(clock, timeout_millis);
                let receiver = self.remote_browser_credentials.request_unlock(wait);
                self.browser_credentials_claim.pending.push(PendingCredentialsRequest {
                    root,
                    request,
                    work: PendingWork::Unlock { receiver },
                });
            }
        }
    }

    fn advance_pending_credentials_requests(&mut self) -> bool {
        if self.browser_credentials_claim.pending.is_empty() {
            return false;
        }
        let clock = manifest::now_millis();
        let retiring = self.browser_host_retiring();
        let pending = std::mem::take(&mut self.browser_credentials_claim.pending);
        let mut waiting = Vec::new();
        let mut changed = false;
        for entry in pending {
            match self.step_pending_credentials_request(entry, clock, retiring) {
                Some(still_waiting) => waiting.push(still_waiting),
                None => changed = true,
            }
        }
        self.browser_credentials_claim.pending = waiting;
        changed
    }

    fn step_pending_credentials_request(
        &mut self,
        entry: PendingCredentialsRequest,
        clock: i64,
        retiring: bool,
    ) -> Option<PendingCredentialsRequest> {
        let PendingCredentialsRequest { root, request, work } = entry;
        if retiring {
            let outcome = CredentialsOutcome::failed(
                request.operation.operation_name(),
                HOST_RETIRING.0,
                HOST_RETIRING.1,
                true,
            );
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
            return None;
        }
        let expired = request.is_expired(clock);
        match work {
            PendingWork::Status { provider } => {
                if self.remote_browser_credentials.is_probing() && !expired {
                    return Some(PendingCredentialsRequest {
                        root,
                        request,
                        work: PendingWork::Status { provider },
                    });
                }
                let outcome = status_from_workbench(
                    &self.template_config.browser.remote,
                    &mut self.remote_browser_credentials,
                    provider.as_deref(),
                    true,
                );
                self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
                None
            }
            PendingWork::Unlock { receiver } => self.step_pending_unlock(root, request, receiver, expired),
            PendingWork::PostUnlockProbe { outcome } => {
                if self.remote_browser_credentials.is_probing() && !expired {
                    return Some(PendingCredentialsRequest {
                        root,
                        request,
                        work: PendingWork::PostUnlockProbe { outcome },
                    });
                }
                let answer = outcome_from_unlock(
                    &self.template_config.browser.remote,
                    &mut self.remote_browser_credentials,
                    &outcome,
                    true,
                );
                self.write_browser_credentials_answer(CredentialsAnswer {
                    root,
                    request,
                    outcome: answer,
                });
                None
            }
        }
    }

    fn step_pending_unlock(
        &mut self,
        root: PathBuf,
        request: credentials::Request,
        receiver: Receiver<UnlockOutcome>,
        expired: bool,
    ) -> Option<PendingCredentialsRequest> {
        match receiver.try_recv() {
            Ok(outcome) if outcome.is_unlocked() && self.remote_browser_credentials.is_probing() && !expired => {
                Some(PendingCredentialsRequest {
                    root,
                    request,
                    work: PendingWork::PostUnlockProbe { outcome },
                })
            }
            Ok(outcome) => {
                let answer = outcome_from_unlock(
                    &self.template_config.browser.remote,
                    &mut self.remote_browser_credentials,
                    &outcome,
                    true,
                );
                self.write_browser_credentials_answer(CredentialsAnswer {
                    root,
                    request,
                    outcome: answer,
                });
                None
            }
            Err(TryRecvError::Empty) if !expired => Some(PendingCredentialsRequest {
                root,
                request,
                work: PendingWork::Unlock { receiver },
            }),
            Err(TryRecvError::Empty) => {
                let outcome = UnlockOutcome::TimedOut {
                    collection: self.remote_browser_credentials.locked_collection().map(str::to_string),
                };
                let answer = outcome_from_unlock(
                    &self.template_config.browser.remote,
                    &mut self.remote_browser_credentials,
                    &outcome,
                    true,
                );
                self.write_browser_credentials_answer(CredentialsAnswer {
                    root,
                    request,
                    outcome: answer,
                });
                None
            }
            Err(TryRecvError::Disconnected) => {
                let outcome = CredentialsOutcome::failed(
                    "unlock",
                    "store_unavailable",
                    "OS credential store unlock worker ended without answering",
                    true,
                );
                self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
                None
            }
        }
    }

    fn write_browser_credentials_answer(&mut self, answer: CredentialsAnswer) {
        self.browser_credentials_claim.writing += 1;
        let root = answer.root.clone();
        let request = answer.request.clone();
        let outcome = answer.outcome.clone();
        let request_id = request.request_id.clone();
        let expire_millis = request.deadline_at_millis;
        self.browser_create_host.io.then(
            move || credentials::complete_at(&root, &request, outcome),
            move |app, result| {
                app.browser_credentials_claim.writing = app.browser_credentials_claim.writing.saturating_sub(1);
                if matches!(result, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(request_id = %request_id, "could not write browser_credentials answer yet");
                app.browser_credentials_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, expire_millis));
            },
        );
    }

    /// Answers claimed and in-flight `browser_credentials` requests when
    /// Horizon exits or switches sessions so callers never wait out deadlines.
    pub(in crate::app) fn refuse_claimed_browser_credentials_requests(&mut self) {
        let clock = manifest::now_millis();
        for (root, request) in std::mem::take(&mut self.browser_credentials_claim.claimed) {
            let op_name = request.operation.operation_name();
            let outcome = if request.is_expired(clock) {
                CredentialsOutcome::failed(op_name, "request_expired", "credential request expired", true)
            } else {
                CredentialsOutcome::failed(op_name, HOST_RETIRING.0, HOST_RETIRING.1, true)
            };
            self.write_browser_credentials_answer(CredentialsAnswer { root, request, outcome });
        }
        for entry in std::mem::take(&mut self.browser_credentials_claim.pending) {
            let op_name = entry.request.operation.operation_name();
            let outcome = CredentialsOutcome::failed(op_name, HOST_RETIRING.0, HOST_RETIRING.1, true);
            self.write_browser_credentials_answer(CredentialsAnswer {
                root: entry.root,
                request: entry.request,
                outcome,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;

    use horizon_core::browser::manifest::{AgentIdentity, live_host};
    use horizon_core::browser::remote::{
        ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
        RemoteAuthentication, RemoteProviderProfile, RemoteSessionLimits,
    };
    use horizon_core::remote_browser_credential::{
        CredentialLocator, CredentialWorkbench, FakeCredentialStore, RemoteCredentialStore,
    };

    use super::*;
    use crate::app::test_support::test_app;

    fn configure_os_provider(app: &mut HorizonApp, locked: &Arc<AtomicBool>) {
        let mut bindings = BTreeMap::new();
        bindings.insert(
            CredentialReference::from("key"),
            CredentialBinding {
                store: CredentialStoreKind::OsKeychain,
                slot: Some("remote-browser/grid/key".into()),
            },
        );
        let profile = RemoteProviderProfile {
            adapter: RemoteAdapterKind::Webdriver,
            endpoint: ControlEndpoint::parse("https://grid.example.net/wd/hub").expect("endpoint"),
            authentication: RemoteAuthentication::Bearer {
                token_ref: CredentialReference::from("key"),
            },
            credential_bindings: bindings,
            limits: RemoteSessionLimits::default(),
        };
        let key_ref = CredentialReference::from("key");
        let locator = CredentialLocator::new(&profile.endpoint, &key_ref, &profile.credential_bindings[&key_ref]);
        let mut store = FakeCredentialStore::with_shared_lock(Arc::clone(locked));
        let was_locked = locked.swap(false, Ordering::SeqCst);
        store.put(&locator, b"tok-en").expect("seed secret");
        locked.store(was_locked, Ordering::SeqCst);

        app.template_config
            .browser
            .remote
            .providers
            .insert("grid".into(), profile);
        app.remote_browser_credentials = CredentialWorkbench::with_opener(Box::new(move || {
            Ok(Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
        }));
        app.remote_browser_credentials
            .track_remote_config(&app.template_config.browser.remote);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.remote_browser_credentials.is_busy() {
            app.remote_browser_credentials.poll();
            assert!(Instant::now() < deadline, "workbench did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pump_credentials(app: &mut HorizonApp, root: &Path, request: &credentials::Request) -> CredentialsOutcome {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.browser_credentials_claim.work.force_gates_due();
            app.drain_browser_credentials_requests(Some(root));
            app.settle_browser_host_io();
            if let Some(outcome) = credentials::take_result_at(root, request).expect("take result") {
                return outcome;
            }
            assert!(Instant::now() < deadline, "credentials request was not answered");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn status_reports_locked_after_owner_change_and_unlock_recovers_readiness() {
        let (temp, mut app) = test_app();
        let locked = Arc::new(AtomicBool::new(false));
        configure_os_provider(&mut app, &locked);
        let actor = live_host::external_actor_with_nonce("cred0001").expect("actor");
        let identity = AgentIdentity::new(&actor, Some(manifest::host_instance()));

        // Initially unlocked and present.
        let req = credentials::enqueue_at(
            temp.path(),
            identity,
            CredentialsOperation::Status { provider: None },
            Duration::from_secs(10),
        )
        .expect("enqueue status");
        let initial = pump_credentials(&mut app, temp.path(), &req);
        assert!(initial.ok);
        assert_eq!(initial.store_state, "available");
        assert!(initial.providers[0].ready);
        assert_eq!(initial.providers[0].references[0].state, "present");

        // Secret Service restarts and relocks the login collection.
        locked.store(true, Ordering::SeqCst);
        app.remote_browser_credentials
            .notify_service_owner_changed_for_tests(true);
        let req_locked = credentials::enqueue_at(
            temp.path(),
            identity,
            CredentialsOperation::Status { provider: None },
            Duration::from_secs(10),
        )
        .expect("enqueue status after relock");
        let relocked = pump_credentials(&mut app, temp.path(), &req_locked);
        assert!(relocked.ok);
        assert_eq!(relocked.store_state, "locked");
        assert_eq!(relocked.locked_collection.as_deref(), Some("login"));
        assert!(!relocked.providers[0].ready);
        assert_eq!(relocked.providers[0].references[0].state, "locked");

        // Explicit unlock operation unlocks the collection and refreshes readiness.
        let req_unlock = credentials::enqueue_at(
            temp.path(),
            identity,
            CredentialsOperation::Unlock {
                timeout_millis: Some(10_000),
            },
            Duration::from_secs(10),
        )
        .expect("enqueue unlock");
        let unlocked = pump_credentials(&mut app, temp.path(), &req_unlock);
        assert!(unlocked.ok, "{unlocked:?}");
        assert_eq!(unlocked.unlocked, Some(true));
        assert_eq!(unlocked.already_unlocked, Some(false));
        assert_eq!(unlocked.collection.as_deref(), Some("login"));
        assert_eq!(unlocked.store_state, "available");
        assert!(unlocked.providers[0].ready);
        assert_eq!(unlocked.providers[0].references[0].state, "present");
    }

    #[test]
    fn a_waiting_unlock_prompt_never_stalls_the_ui_frame_that_drains_it() {
        let (temp, mut app) = test_app();
        let locked = Arc::new(AtomicBool::new(true));
        configure_os_provider(&mut app, &locked);

        let (release_tx, release_rx) = channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let unlock_flag = Arc::clone(&locked);
        app.remote_browser_credentials.set_unlocker(
            Arc::new(move |_| {
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv_timeout(Duration::from_secs(10));
                unlock_flag.store(false, Ordering::SeqCst);
                UnlockOutcome::Unlocked {
                    collection: Some("login".into()),
                    already_unlocked: false,
                }
            }),
            true,
        );

        let (signal_tx, signal_rx) = channel::<()>();
        let releaser = std::thread::spawn(move || {
            let _ = signal_rx.recv_timeout(Duration::from_secs(10));
            let _ = release_tx.send(());
        });

        let actor = live_host::external_actor_with_nonce("cred0002").expect("actor");
        let identity = AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let req = credentials::enqueue_at(
            temp.path(),
            identity,
            CredentialsOperation::Unlock {
                timeout_millis: Some(30_000),
            },
            Duration::from_secs(30),
        )
        .expect("enqueue unlock");

        app.browser_credentials_claim.work.force_gates_due();
        app.drain_browser_credentials_requests(Some(temp.path()));
        app.settle_browser_host_io();

        let started = Instant::now();
        app.drain_browser_credentials_requests(Some(temp.path()));
        let elapsed = started.elapsed();

        assert!(
            app.remote_browser_credentials.is_unlocking(),
            "unlock prompt is still running on its worker"
        );
        assert!(
            credentials::take_result_at(temp.path(), &req).expect("read").is_none(),
            "result is not published while prompt waits"
        );
        let _ = signal_tx.send(());
        assert!(
            elapsed < Duration::from_secs(2),
            "UI drain stalled {elapsed:?} waiting for unlock prompt"
        );

        let outcome = pump_credentials(&mut app, temp.path(), &req);
        releaser.join().expect("releaser thread");
        assert!(outcome.ok);
        assert_eq!(outcome.unlocked, Some(true));
    }

    #[test]
    fn status_answers_immediately_with_unlock_in_progress_while_prompt_waits() {
        let (temp, mut app) = test_app();
        let locked = Arc::new(AtomicBool::new(true));
        configure_os_provider(&mut app, &locked);

        let (release_tx, release_rx) = channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let unlock_flag = Arc::clone(&locked);
        app.remote_browser_credentials.set_unlocker(
            Arc::new(move |_| {
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv_timeout(Duration::from_secs(15));
                unlock_flag.store(false, Ordering::SeqCst);
                UnlockOutcome::Unlocked {
                    collection: Some("login".into()),
                    already_unlocked: false,
                }
            }),
            true,
        );

        let actor = live_host::external_actor_with_nonce("cred0003").expect("actor");
        let identity = AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let req_unlock = credentials::enqueue_at(
            temp.path(),
            identity,
            CredentialsOperation::Unlock {
                timeout_millis: Some(30_000),
            },
            Duration::from_secs(30),
        )
        .expect("enqueue unlock");

        app.browser_credentials_claim.work.force_gates_due();
        app.drain_browser_credentials_requests(Some(temp.path()));
        app.settle_browser_host_io();
        app.drain_browser_credentials_requests(Some(temp.path()));
        assert!(app.remote_browser_credentials.is_unlocking());
        assert!(!app.remote_browser_credentials.is_probing());

        // While the unlock prompt is waiting, a status request with a 10 s deadline
        // must answer immediately with unlock_in_progress=true instead of waiting 10 s.
        let status_actor = live_host::external_actor_with_nonce("cred0004").expect("status actor");
        let req_status = credentials::enqueue_at(
            temp.path(),
            AgentIdentity::new(&status_actor, Some(manifest::host_instance())),
            CredentialsOperation::Status { provider: None },
            Duration::from_secs(10),
        )
        .expect("enqueue status");
        let status_started = Instant::now();
        let mid_status = pump_credentials(&mut app, temp.path(), &req_status);
        assert!(
            status_started.elapsed() < Duration::from_secs(2),
            "status stalled while unlock prompt was open"
        );
        assert!(mid_status.ok);
        assert_eq!(mid_status.store_state, "locked");
        assert_eq!(mid_status.locked_collection.as_deref(), Some("login"));
        assert_eq!(mid_status.unlock_in_progress, Some(true));
        assert!(!mid_status.providers[0].ready);
        assert_eq!(mid_status.providers[0].references[0].state, "locked");
        assert!(
            credentials::take_result_at(temp.path(), &req_unlock)
                .expect("read unlock")
                .is_none()
        );

        let _ = release_tx.send(());
        let unlocked = pump_credentials(&mut app, temp.path(), &req_unlock);
        assert!(unlocked.ok);
        assert_eq!(unlocked.unlocked, Some(true));
        assert_eq!(unlocked.unlock_in_progress, None);
    }
}
