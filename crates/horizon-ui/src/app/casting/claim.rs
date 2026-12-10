//! Coordination-worker claim and answer delivery for Linux casting requests.
//!
//! Queue claims take the `cast-requests` lock and remove request files; answer
//! writes sync private result files to disk. Running both on `HostIo` keeps
//! blocking file I/O and lock waits off the UI thread while retrying transient
//! answer-write failures until each request's deadline.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::{
    self,
    cast::{self, CastOutcome},
};

use crate::app::HorizonApp;
use crate::app::answer_retries::{RefusedAnswer, RefusedAnswers};
use crate::app::browser_request_claims::HOST_RETIRING;

/// How often Horizon asks the coordination worker for waiting cast requests.
const CAST_REQUEST_POLL: Duration = Duration::from_millis(250);

/// A claimed cast request whose `.request.json` file was already removed.
pub(super) struct ClaimedCastRequest {
    pub(super) root: Option<PathBuf>,
    pub(super) request: cast::Request,
}

/// One answer to a claimed cast request and the queue root it belongs to.
pub(super) struct CastAnswer {
    root: Option<PathBuf>,
    request: cast::Request,
    outcome: CastOutcome,
}

impl CastAnswer {
    pub(super) fn new(root: Option<PathBuf>, request: cast::Request, outcome: CastOutcome) -> Self {
        Self { root, request, outcome }
    }
}

/// Outstanding cast coordination work owed by this host.
#[derive(Default)]
pub(super) struct CastClaimState {
    last_poll: Option<Instant>,
    pub(super) claiming: bool,
    pub(super) claimed: Vec<ClaimedCastRequest>,
    /// In-flight off-thread `paired` / `forget` jobs preparing an MCP answer.
    pub(super) async_ops: usize,
    /// In-flight `cast::complete*` answer writes on the coordination worker.
    writing: usize,
    /// Answers the worker could not write, retried until each request's deadline.
    refused: RefusedAnswers<CastAnswer>,
}

impl CastClaimState {
    pub(super) fn outstanding(&self) -> bool {
        self.claiming || self.has_active_work()
    }

    /// Whether claimed requests, async MCP operations, answer writes, or
    /// refused-answer retries need active frame polling. Routine empty
    /// directory scans (`self.claiming`) wake the UI through `then_if_wake`
    /// only when a request is actually claimed.
    pub(super) fn has_active_work(&self) -> bool {
        !self.claimed.is_empty() || self.async_ops > 0 || self.writing > 0 || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Claims waiting cast requests for this host on the coordination worker,
    /// at most one claim in flight and at most once per [`CAST_REQUEST_POLL`].
    /// A claim that takes nothing does not wake the UI; a later frame or tick
    /// applies it.
    pub(super) fn claim_cast_requests(&mut self, root: Option<&Path>) {
        let now = Instant::now();
        if self.casting.claim.claiming
            || self
                .casting
                .claim
                .last_poll
                .is_some_and(|last| now.duration_since(last) < CAST_REQUEST_POLL)
        {
            return;
        }
        self.casting.claim.last_poll = Some(now);
        self.casting.claim.claiming = true;
        let claiming = root.map(Path::to_path_buf);
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || board.holds().then(|| claim_requests(claiming.as_deref())),
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| app.apply_cast_claim(claimed.flatten()),
        );
    }

    fn apply_cast_claim(&mut self, claimed: Option<Vec<ClaimedCastRequest>>) {
        self.casting.claim.claiming = false;
        let Some(claimed) = claimed else { return };
        let retiring = self.browser_host_retiring();
        for item in claimed {
            if retiring {
                self.write_cast_answer(CastAnswer::new(
                    item.root,
                    item.request,
                    CastOutcome::failed(HOST_RETIRING.1),
                ));
            } else {
                self.casting.claim.claimed.push(item);
            }
        }
    }

    /// Writes one cast answer on the coordination worker, keeping failed writes
    /// for bounded retry until the request's deadline.
    pub(super) fn write_cast_answer(&mut self, answer: CastAnswer) {
        let request_id = answer.request.request_id.clone();
        let deadline_at_millis = answer.request.deadline_at_millis;
        let root = answer.root.clone();
        let request = answer.request.clone();
        let outcome = answer.outcome.clone();
        self.casting.claim.writing += 1;
        self.browser_create_host.io.then(
            move || complete_cast_request(root.as_deref(), &request, outcome),
            move |app, written| {
                app.casting.claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "the coordination worker could not answer a casting request yet");
                app.casting
                    .claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    /// Retries cast answers the worker could not write yet, until each request's deadline.
    pub(super) fn retry_cast_answers(&mut self) -> bool {
        let due = self.casting.claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_cast_answer(answer.result);
        }
        retried
    }

    /// Refuses claimed cast requests that no frame will apply because the board
    /// is exiting or switching sessions.
    pub(in crate::app) fn refuse_claimed_cast_requests(&mut self) {
        for item in std::mem::take(&mut self.casting.claim.claimed) {
            let outcome = if item.request.deadline_at_millis <= manifest::now_millis() {
                CastOutcome::failed("Request expired")
            } else {
                CastOutcome::failed(HOST_RETIRING.1)
            };
            self.write_cast_answer(CastAnswer::new(item.root, item.request, outcome));
        }
    }
}

fn claim_requests(root: Option<&Path>) -> Vec<ClaimedCastRequest> {
    let host = manifest::host_instance();
    let claimed = match root {
        Some(root) => cast::claim_at(root, host),
        None => cast::claim(host),
    };
    match claimed {
        Ok(requests) => requests
            .into_iter()
            .map(|request| ClaimedCastRequest {
                root: root.map(Path::to_path_buf),
                request,
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "could not poll casting requests");
            Vec::new()
        }
    }
}

fn complete_cast_request(root: Option<&Path>, request: &cast::Request, outcome: CastOutcome) -> std::io::Result<()> {
    match root {
        Some(root) => cast::complete_at(root, request, outcome),
        None => cast::complete(request, outcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        DeviceRequestBridge,
        answer_retries::RETRY_INTERVAL,
        casting::{
            Session,
            requests::tests::{await_pairing, synthetic_pairing_receiver},
        },
        test_support::{editor_workspace_state, test_app_with_startup, wake_counter},
    };
    use castctl_airplay::CastSession;
    use horizon_core::browser::manifest::cast::{CastOperation, CastOrientation, CastResolution, CastSource};
    use horizon_core::{PanelKind, RuntimeState, StartupDecision};
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::Ordering;

    fn agent_app() -> (tempfile::TempDir, egui::Context, HorizonApp, String) {
        let state = RuntimeState {
            workspaces: vec![editor_workspace_state("cast-ws", [0.0, 0.0])],
            ..RuntimeState::default()
        };
        let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(state),
        });
        let pairings = temp.path().join("cast-pairings");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&pairings)
            .expect("private pairing directory");
        app.casting.pairing_directory = pairings;
        app.board.panels[0].kind = PanelKind::Codex;
        let actor = format!("horizon:{}", app.board.panels[0].local_id);
        (temp, ctx, app, actor)
    }

    #[test]
    fn cast_answer_retries_on_worker_after_transient_write_failure() {
        let (_temp, ctx, mut app, actor) = agent_app();
        let root = tempfile::tempdir().expect("queue root");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let request =
            cast::enqueue_at(root.path(), identity, CastOperation::Status, Duration::from_secs(10)).expect("enqueue");

        // Claim on the coordination worker; request file is removed while answer is not yet written.
        app.drain_cast_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        assert_eq!(app.casting.claim.claimed.len(), 1);
        assert!(app.device_claims_outstanding());

        // Block the queue directory so the first answer write fails on the worker.
        let queue_dir = root.path().join("runtime/cast-requests");
        std::fs::remove_dir_all(&queue_dir).expect("remove queue dir");
        std::fs::write(&queue_dir, b"blocked").expect("block queue path");

        app.drain_cast_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        assert!(
            app.device_claims_outstanding(),
            "failed answer must stay queued for retry until deadline"
        );

        // Restore the queue directory and allow one retry interval to elapse.
        std::fs::remove_file(&queue_dir).expect("unblock queue path");
        std::fs::create_dir_all(&queue_dir).expect("restore queue dir");
        std::thread::sleep(RETRY_INTERVAL + Duration::from_millis(20));

        app.drain_cast_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        let answer = cast::take_result_at(root.path(), &request)
            .expect("read result")
            .expect("retried answer lands");
        assert!(answer.error.is_none());
        assert!(!app.device_claims_outstanding());
    }

    #[test]
    fn mcp_paired_and_forget_run_on_worker_and_refuse_busy_receivers() {
        let (_temp, ctx, mut app, actor) = agent_app();
        let root = tempfile::tempdir().expect("queue root");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));

        // Seed a busy receiver so forget refuses immediately without touching disk.
        let workspace = app.board.workspaces[0].id;
        let (address, peer) = synthetic_pairing_receiver("127.251.124.1");
        let worker = CastSession::start(address, castctl_airplay::VideoFormat::default()).expect("worker");
        await_pairing(&worker);
        app.casting.sessions.push(Session {
            generation: Instant::now(),
            receiver_id: "busy-tv".into(),
            workspace,
            source: CastSource::Panel {
                id: app.board.panels[0].local_id.clone(),
            },
            orientation: CastOrientation::Landscape,
            resolution: CastResolution::default(),
            worker,
            scaling: None,
            failure_notified: false,
            agent_controlled: false,
        });

        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        let await_response = |request: &cast::Request| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                bridge.poll_on_ui_thread();
                if let Some(outcome) = cast::take_result_at(root.path(), request).expect("result") {
                    return outcome;
                }
                assert!(Instant::now() < deadline, "timed out waiting for worker response");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // 1. Paired reads the pairing directory on the coordination worker.
        let paired_request =
            cast::enqueue_at(root.path(), identity, CastOperation::Paired, Duration::from_secs(10)).expect("paired");
        let paired_outcome = await_response(&paired_request);
        assert!(paired_outcome.error.is_none(), "{paired_outcome:?}");
        assert!(paired_outcome.paired_receivers.is_empty());

        // 2. Forget on an idle (absent) receiver runs on the worker and succeeds idempotently.
        let forget_idle = cast::enqueue_at(
            root.path(),
            identity,
            CastOperation::Forget {
                receiver_id: "absent-tv".into(),
            },
            Duration::from_secs(10),
        )
        .expect("forget idle");
        let idle_res = await_response(&forget_idle);
        assert!(idle_res.error.is_none(), "{idle_res:?}");

        // 3. Forget on a busy receiver is refused immediately.
        let forget_busy = cast::enqueue_at(
            root.path(),
            identity,
            CastOperation::Forget {
                receiver_id: "busy-tv".into(),
            },
            Duration::from_secs(10),
        )
        .expect("forget busy");
        let busy_res = await_response(&forget_busy);
        assert!(
            busy_res
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Stop this TV's session")),
            "{busy_res:?}"
        );

        drop(bridge);
        let _ = peer.join();
    }

    #[test]
    fn an_empty_cast_claim_does_not_wake_and_a_claim_that_took_a_request_wakes() {
        let (_temp, _initial_ctx, mut app, actor) = agent_app();
        app.settle_browser_host_io();
        let (ctx, wakes) = wake_counter();
        app.browser_create_host.io.wake_with(&ctx);
        let root = tempfile::tempdir().expect("queue root");

        app.drain_cast_requests(&ctx, Some(root.path()));
        assert!(!app.casting.claim.has_active_work());
        app.settle_browser_host_io();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(!app.casting.claim.claiming);

        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        cast::enqueue_at(root.path(), identity, CastOperation::Status, Duration::from_secs(10)).expect("enqueue");
        app.casting.claim.last_poll = None;

        app.drain_cast_requests(&ctx, Some(root.path()));
        app.settle_browser_host_io();
        assert!(wakes.load(Ordering::Relaxed) >= 1);
        assert!(app.casting.claim.has_active_work());
    }
}
