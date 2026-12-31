//! Claims of the agents' create, visibility and close requests. The claims
//! take the queues' locks and sync the claimed files to disk, so they run on
//! the coordination worker; a later frame starts what each claimed request
//! asks for.

use horizon_core::browser::manifest::{
    self, BrowserCloseRequest, BrowserCreateRequest, BrowserCreateResult, BrowserVisibilityRequest,
};
use horizon_core::browser_actor;

use super::HorizonApp;
use super::browser_create_failure::complete_result;
use super::browser_host_io::HostIo;
use super::browser_requests::actor_panel;

/// Why a request whose agent left the board since its claim is refused.
pub(super) const AGENT_GONE: &str = "the requesting agent's panel closed before Horizon could apply the request";

/// The refusal of a request whose claim failed inside Horizon, so it may
/// already be marked as claimed: it is answered rather than left waiting.
const CLAIM_FAILED: (&str, &str) = (
    "claim_failed",
    "Horizon could not claim the request; inspect local logs",
);

/// The refusal of a request that reaches the board while Horizon exits or
/// switches sessions.
pub(super) const HOST_RETIRING: (&str, &str) = (
    "host_shutdown",
    "Horizon is exiting or switching sessions; the request was not applied",
);

impl HorizonApp {
    /// Whether the process is shutting down, rather than replacing its board
    /// for a session switch.
    pub(super) const fn is_shutting_down(&self) -> bool {
        self.shutdown_progress.is_some() || self.exit_cleanup_complete
    }

    /// Whether the board is being torn down, for an exit or a session switch:
    /// no request applies to it any more.
    pub(super) fn browser_host_retiring(&self) -> bool {
        self.is_shutting_down() || self.pending_session_switch.is_some() || self.browser_create_host.io.applying_stale()
    }

    /// Ends what the board was asked for before an exit or a session switch
    /// tears it down: no change asked for earlier is published any more, and
    /// pending closes, starting creates and Device requests a claim took are
    /// refused with `host_shutdown`.
    pub(super) fn retire_browser_requests(&mut self) {
        self.browser_create_host.io.retire_board();
        self.retire_pending_browser_closes_for_shutdown();
        self.retire_starting_browser_creates();
        self.refuse_claimed_device_requests();
        self.refuse_claimed_machine_requests();
        self.refuse_claimed_browser_profile_requests();
        self.refuse_claimed_browser_route_requests();
        self.refuse_claimed_browser_credentials_requests();
        self.refuse_claimed_sync_sim_requests();
        self.refuse_claimed_notify_requests();
        #[cfg(target_os = "linux")]
        self.refuse_claimed_cast_requests();
    }

    /// Claims the create, visibility and close requests of the agents on this
    /// board on the coordination worker; a later frame applies them. One
    /// claim runs at a time, so a slow disk never queues one per tick.
    pub(super) fn claim_host_requests(&mut self) {
        if self.browser_create_host.claiming {
            return;
        }
        self.browser_create_host.claiming = true;
        let actors: Vec<String> = self
            .board
            .panels
            .iter()
            .filter(|panel| panel.kind.is_agent())
            .map(|panel| browser_actor(&panel.local_id))
            .collect();
        // A claim that starts after a session switch replaced the board takes nothing.
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || board.holds().then(|| ClaimedRequests::claim(&actors)),
            |claimed| claimed.as_ref().is_some_and(|requests| !requests.is_empty()),
            |app, claimed| app.apply_claimed_requests(claimed.flatten()),
        );
    }

    /// Starts what each claimed request asks for. An agent that left the
    /// board since its request was claimed gets a typed refusal, and so does
    /// every request while Horizon exits or switches sessions.
    fn apply_claimed_requests(&mut self, claimed: Option<ClaimedRequests>) {
        self.browser_create_host.claiming = false;
        let Some(claimed) = claimed else { return };
        for request in &claimed.creates.broken {
            fail_create(
                &mut self.browser_create_host.io,
                request,
                CLAIM_FAILED.0,
                CLAIM_FAILED.1,
            );
        }
        for request in &claimed.visibility.broken {
            self.fail_visibility(request, CLAIM_FAILED.0, CLAIM_FAILED.1);
        }
        for request in &claimed.closes.broken {
            self.fail_close(request, CLAIM_FAILED.0, CLAIM_FAILED.1);
        }
        let (creates, visibility, closes) = (
            claimed.creates.claimed,
            claimed.visibility.claimed,
            claimed.closes.claimed,
        );
        if self.browser_host_retiring() {
            for request in &creates {
                fail_create(
                    &mut self.browser_create_host.io,
                    request,
                    HOST_RETIRING.0,
                    HOST_RETIRING.1,
                );
            }
            for request in &visibility {
                self.fail_visibility(request, HOST_RETIRING.0, HOST_RETIRING.1);
            }
            for request in &closes {
                self.fail_close(request, HOST_RETIRING.0, HOST_RETIRING.1);
            }
            return;
        }
        for request in creates {
            self.start_claimed_browser_create(request);
        }
        for request in visibility {
            match actor_panel(&self.board, &request.actor) {
                Some(actor_panel) => self.apply_browser_visibility_request(&request, actor_panel),
                None => self.fail_visibility(&request, "workspace_unavailable", AGENT_GONE),
            }
        }
        for request in closes {
            match actor_panel(&self.board, &request.actor) {
                Some(actor_panel) => self.apply_browser_close_request(&request, actor_panel),
                None => self.fail_close(&request, "workspace_unavailable", AGENT_GONE),
            }
        }
    }
}

/// The requests a claim took for this host's agents, in queue order.
struct ClaimedRequests {
    creates: Claimed<BrowserCreateRequest>,
    visibility: Claimed<BrowserVisibilityRequest>,
    closes: Claimed<BrowserCloseRequest>,
}

/// The requests of one queue that this host claimed, and those whose claim
/// panicked: one may be marked claimed already, so each is refused.
struct Claimed<R> {
    claimed: Vec<R>,
    broken: Vec<R>,
}

impl<R> Claimed<R> {
    fn is_empty(&self) -> bool {
        self.claimed.is_empty() && self.broken.is_empty()
    }
}

impl ClaimedRequests {
    fn is_empty(&self) -> bool {
        self.creates.is_empty() && self.visibility.is_empty() && self.closes.is_empty()
    }
    /// Claims, on the coordination worker, every request that this host
    /// launched for one of `actors`. The queues are independent: one that
    /// cannot be read (one malformed request is enough) must not stop the
    /// others from being claimed.
    fn claim(actors: &[String]) -> Self {
        let ours =
            |host: Option<&str>, actor: &str| launched_by_this_host(host) && actors.iter().any(|known| known == actor);
        let (host, pid) = (manifest::host_instance(), std::process::id());
        Self {
            creates: claim_queue(
                "create",
                manifest::list_create_requests,
                |request| ours(request.host_instance.as_deref(), &request.actor),
                |request| {
                    let claimed = manifest::claim_create_request(&request.request_id, &request.actor, host, pid);
                    (claimed, &request.request_id)
                },
            ),
            visibility: claim_queue(
                "visibility",
                manifest::list_visibility_requests,
                |request| ours(request.host_instance.as_deref(), &request.actor),
                |request| {
                    let claimed = manifest::claim_visibility_request(&request.request_id, &request.actor, host, pid);
                    (claimed, &request.request_id)
                },
            ),
            closes: claim_queue(
                "close",
                manifest::list_close_requests,
                |request| ours(request.host_instance.as_deref(), &request.actor),
                |request| {
                    let claimed = manifest::claim_close_request(&request.request_id, &request.actor, host, pid);
                    (claimed, &request.request_id)
                },
            ),
        }
    }
}

/// Requests name the host that launched the agent; a second Horizon process
/// hosting a copy of the same session must leave them alone.
pub(super) fn launched_by_this_host(host_instance: Option<&str>) -> bool {
    host_instance == Some(manifest::host_instance())
}

/// Publishes a refused create on the coordination worker.
pub(super) fn fail_create(io: &mut HostIo, request: &BrowserCreateRequest, code: &str, message: &str) {
    let result = BrowserCreateResult::failed(request, code, message);
    io.write(move || complete_result(&result));
}

pub(super) fn refuse_expired_create(io: &mut HostIo, request: &BrowserCreateRequest) -> bool {
    if request.deadline_at_millis >= manifest::now_millis() {
        return false;
    }
    fail_create(
        io,
        request,
        "request_expired",
        "browser create request expired before Horizon could accept it",
    );
    true
}

/// The requests of one queue that are `ours` and that this host claimed. A
/// claim that panics ends only its own request, which is refused, so every
/// request claimed before or after it is still answered; a listing that
/// panics claims nothing from its queue and leaves the other queues alone.
fn claim_queue<R: Clone>(
    kind: &str,
    list: impl FnOnce() -> std::io::Result<Vec<R>>,
    ours: impl Fn(&R) -> bool,
    claim: impl Fn(&R) -> (std::io::Result<Option<R>>, &String),
) -> Claimed<R> {
    let listed = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(list)) {
        Ok(Ok(listed)) => listed,
        Ok(Err(error)) => {
            tracing::warn!(%error, "could not poll browser {kind} requests");
            Vec::new()
        }
        Err(_) => {
            tracing::error!("listing browser {kind} requests panicked");
            Vec::new()
        }
    };
    let mut queue = Claimed {
        claimed: Vec::new(),
        broken: Vec::new(),
    };
    for request in listed.iter().filter(|request| ours(request)) {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| claim(request))) {
            Ok((Ok(claimed), _)) => queue.claimed.extend(claimed),
            Ok((Err(error), request_id)) => {
                tracing::warn!(%request_id, %error, "could not claim browser {kind} request");
            }
            Err(_) => {
                tracing::error!("claiming a browser {kind} request panicked");
                queue.broken.push(request.clone());
            }
        }
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_that_panics_is_refused_and_the_others_are_still_claimed() {
        let ids: Vec<String> = ["first", "broken", "last"].map(String::from).to_vec();
        let queue = claim_queue(
            "fixture",
            || Ok(ids),
            |_| true,
            |request| {
                assert_ne!(request, "broken", "a fixture claim fails");
                (Ok(Some(request.clone())), request)
            },
        );
        assert_eq!(queue.claimed, ["first", "last"]);
        assert_eq!(queue.broken, ["broken"]);
    }

    #[test]
    fn a_listing_that_panics_claims_nothing_from_its_queue() {
        let queue = claim_queue(
            "fixture",
            || -> std::io::Result<Vec<String>> { panic!("a fixture listing fails") },
            |_| true,
            |request| (Ok(Some(request.clone())), request),
        );
        assert!(queue.claimed.is_empty() && queue.broken.is_empty());
    }
}
