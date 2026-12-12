//! Bind a click to the request that was on screen, even if the driver observes
//! another request before it reads the unqualified `HandoffDone` command.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use std::{fmt, io};

use browserctl_core::{
    AgentActionResult, BrowserAuditEntry, BrowserCoordination, CoordinationOwnership, CoordinationSignals,
    CoordinationState, HandoffRequest, RemoteAllocation,
};
use uuid::Uuid;

use super::manifest::ManifestCoordination;
use super::{BrowserCommand, BrowserPanelState};

#[derive(Default)]
pub(super) struct PanelHandoff {
    pub(super) token: u64,
    pub(super) home_failed: bool,
    driver: Option<Arc<DriverHandoff>>,
}

impl PanelHandoff {
    pub(super) fn new_driver(&mut self, allocation: Option<RemoteAllocation>) -> Arc<dyn BrowserCoordination> {
        let driver = Arc::new(DriverHandoff::default());
        self.driver = Some(Arc::clone(&driver));
        Arc::new(HandoffCoordination {
            inner: ManifestCoordination::with_remote_allocation(allocation),
            driver,
        })
    }

    #[cfg(test)]
    pub(super) fn has_driver(&self) -> bool {
        self.driver.is_some()
    }
}

impl BrowserPanelState {
    /// The identity of the handoff on screen. Zero means no handoff.
    #[must_use]
    pub fn handoff_token(&self) -> u64 {
        self.handoff.token
    }

    /// Change the request on an inert panel for catalog tests in the UI crate.
    #[doc(hidden)]
    pub fn set_handoff_for_tests(&mut self, token: u64) {
        if self.session.is_some() || self.is_sync_mirror() {
            return;
        }
        self.handoff.token = token;
        self.handoff_reason = (token != 0).then(String::new);
        self.handoff_error = None;
    }

    pub(super) fn show_driver_handoff(&mut self) {
        // The driver event carries only a reason. Take both fields together,
        // never the reason of an old event with the token of a newer request.
        let Some((token, reason)) = self.handoff.driver.as_ref().and_then(|d| d.snapshot()) else {
            return;
        };
        if token != self.handoff.token {
            self.handoff.token = token;
            self.handoff_reason = Some(reason);
            self.handoff_error = None;
            self.handoff_resolution_pending = false;
        }
    }

    /// The home and all its mirrors keep the request until the driver confirms it.
    pub fn hand_back(&mut self) {
        if self.handoff_resolution_pending {
            return;
        }
        let token = self.handoff.token;
        if let Some(mirror) = &self.sync_mirror {
            // Queueing an input is no acknowledgement. The input can expire,
            // so leave the button available for a retry until the home clears it.
            if !mirror.dispatch_hand_back(token) {
                self.handoff_error = Some("The home did not receive the request. Try again.".into());
            } else if !self.handoff.home_failed {
                self.handoff_error = None;
            }
            return;
        }
        self.handoff_error = None;
        if let Some(driver) = &self.handoff.driver
            && driver.set_confirmation(token, true)
        {
            if self.try_send(BrowserCommand::HandoffDone) {
                self.handoff_resolution_pending = true;
                return;
            }
            driver.set_confirmation(token, false);
        }
        self.handoff_error = Some("The browser or the request changed. Try again.".into());
    }
}

struct Observed {
    request: HandoffRequest,
    token: u64,
    confirmed: bool,
}

/// The manifest adapter owns all I/O. Only the current request and the
/// person's confirmation share a short in-memory lock with the UI.
#[derive(Default)]
struct DriverHandoff {
    observed: Mutex<Option<Observed>>,
}

impl DriverHandoff {
    fn observe(&self, request: Option<&HandoffRequest>) {
        let mut current = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        if current.as_ref().map(|c| &c.request.request_id) != request.map(|r| &r.request_id) {
            *current = request.map(|request| Observed {
                request: request.clone(),
                // A v4 UUID has a nonzero version nibble in the first half.
                token: Uuid::new_v4().as_u64_pair().0,
                confirmed: false,
            });
        }
    }

    fn snapshot(&self) -> Option<(u64, String)> {
        let current = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        current.as_ref().map(|c| (c.token, c.request.reason.clone()))
    }

    fn set_confirmation(&self, token: u64, confirmed: bool) -> bool {
        let mut current = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(request) = current.as_mut().filter(|c| c.token == token) else {
            return false;
        };
        request.confirmed = confirmed;
        true
    }

    fn take_confirmation(&self, request_id: &str) -> bool {
        let mut current = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        current
            .as_mut()
            .is_some_and(|c| c.request.request_id == request_id && std::mem::take(&mut c.confirmed))
    }
}

struct HandoffCoordination {
    inner: ManifestCoordination,
    driver: Arc<DriverHandoff>,
}

impl fmt::Debug for HandoffCoordination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffCoordination").finish_non_exhaustive()
    }
}

impl BrowserCoordination for HandoffCoordination {
    fn signals(&self, panel: &str) -> io::Result<CoordinationSignals> {
        let signals = self.inner.signals(panel)?;
        self.driver.observe(signals.handoff.as_ref());
        Ok(signals)
    }

    fn observe_ownership(&self, panel: &str) -> io::Result<CoordinationOwnership> {
        let ownership = self.inner.observe_ownership(panel)?;
        self.driver.observe(ownership.handoff.as_ref());
        Ok(ownership)
    }

    fn acknowledge_handoff(&self, panel: &str, request_id: &str) -> io::Result<bool> {
        if !self.driver.take_confirmation(request_id) {
            return Ok(false);
        }
        self.inner.acknowledge_handoff(panel, request_id)
    }

    fn prepare(&self, panel: &str, timeout: Duration) -> bool {
        self.inner.prepare(panel, timeout)
    }

    fn initialize(&self, panel: &str, state: &CoordinationState) -> io::Result<()> {
        self.inner.initialize(panel, state)
    }

    fn update(&self, panel: &str, state: &CoordinationState) -> io::Result<()> {
        self.inner.update(panel, state)
    }

    fn set_user_active(&self, panel: &str, active: bool) -> io::Result<()> {
        self.inner.set_user_active(panel, active)
    }

    fn record_action(&self, panel: &str, entry: &BrowserAuditEntry) -> io::Result<()> {
        self.inner.record_action(panel, entry)
    }

    fn complete_action(&self, panel: &str, result: &AgentActionResult) -> io::Result<()> {
        self.inner.complete_action(panel, result)
    }

    fn retain_action_result_on_remove(&self, panel: &str, id: &str) {
        self.inner.retain_action_result_on_remove(panel, id);
    }

    fn prepare_network_capture(&self, panel: &str, directory: &Path, max: u64) -> io::Result<()> {
        self.inner.prepare_network_capture(panel, directory, max)
    }

    fn prepare_video_capture(&self, panel: &str, directory: &Path, max: u64) -> io::Result<()> {
        self.inner.prepare_video_capture(panel, directory, max)
    }

    fn remove(&self, panel: &str, timeout: Duration) -> bool {
        self.inner.remove(panel, timeout)
    }
}

#[cfg(test)]
mod tests {
    use browserctl_core::BrowserEvent;
    use horizon_sync_protocol::{BrowserAction, BrowserActionKind, DeviceRole};

    use super::*;
    use crate::browser::{BrowserDrainOutput, BrowserStatus};

    fn panel() -> (BrowserPanelState, Arc<DriverHandoff>) {
        let mut panel = BrowserPanelState::inert();
        panel.status = BrowserStatus::Ready;
        panel.handoff.new_driver(None);
        let driver = panel.handoff.driver.clone().expect("local driver");
        (panel, driver)
    }

    fn request(id: &str) -> HandoffRequest {
        HandoffRequest {
            request_id: id.into(),
            reason: "Private instructions".into(),
        }
    }

    #[test]
    fn handoff_confirmation_is_for_one_request_on_one_driver() {
        let (mut panel, driver) = panel();
        driver.observe(Some(&request("first")));
        panel.show_driver_handoff();
        let first = panel.handoff_token();
        assert_ne!(first, 0);
        assert!(driver.set_confirmation(first, true));
        driver.observe(Some(&request("first")));
        assert!(!driver.take_confirmation("wrong"));
        assert!(driver.take_confirmation("first"));
        assert!(!driver.take_confirmation("first"));

        // The driver can read the replacement before a queued HandoffDone.
        panel.handoff_resolution_pending = true;
        assert!(driver.set_confirmation(first, true));
        driver.observe(Some(&request("second")));
        assert!(!driver.take_confirmation("second"));
        assert!(!driver.take_confirmation("first"));
        assert!(!driver.set_confirmation(first, true));
        panel.apply_event(
            BrowserEvent::HandoffRequested("old text".into()),
            &mut BrowserDrainOutput::default(),
        );
        let second = panel.handoff_token();
        assert_ne!(first, second);
        panel.apply_event(
            BrowserEvent::HandoffResolutionFailed("old failure".into()),
            &mut BrowserDrainOutput::default(),
        );
        assert!(!panel.handoff_resolution_pending);
        assert!(panel.handoff_error.is_none());
        assert_eq!(panel.handoff_reason.as_deref(), Some("Private instructions"));
        assert!(driver.set_confirmation(second, true));
        driver.observe(None);
        assert!(!driver.take_confirmation("second"));
        panel.clear_agent_state_for_relaunch();
        assert!(panel.handoff.driver.is_none());
        assert!(panel.sync_handoff().is_none());
    }

    #[test]
    fn sync_handoff_rejects_stale_clicks_and_keeps_retry_until_the_home_clears() {
        let (mut home, driver) = panel();
        driver.observe(Some(&request("a")));
        home.show_driver_handoff();
        let pending = home.sync_browser_meta_with_available(&[]);
        let (mut away, link) = BrowserPanelState::synced_mirror("away", Some(&pending), DeviceRole::Full);
        assert_eq!(away.handoff_reason.as_deref(), Some(""));
        assert!(away.sync_handoff().is_none());
        away.hand_back();
        assert!(away.handoff_error.is_some(), "no connection");
        assert!(!away.handoff_resolution_pending);

        let sink = home.sync_handle();
        link.set_action_sink(Some(Arc::new(move |action| sink.dispatch_action(&action))));
        away.hand_back();
        assert!(away.handoff_error.is_none());
        assert!(away.handoff_reason.is_some(), "queueing does not clear the mirror");
        driver.observe(Some(&request("b")));
        home.show_driver_handoff();
        assert!(!home.drain_events().had_output, "stale click discarded by home");
        assert!(home.handoff_error.is_none());
        link.apply_meta(home.sync_browser_meta_with_available(&[]));
        away.hand_back();
        assert!(away.handoff_error.is_some(), "metadata changed before the repaint");
        away.drain_events();
        assert!(away.handoff_error.is_none());
        assert_eq!(away.handoff_token(), home.handoff_token());
        away.hand_back();
        assert!(home.drain_events().had_output);
        assert!(home.handoff_error.is_some(), "inert driver rejects the command");
        assert!(!driver.take_confirmation("b"), "no queued command");
        home.handoff_error = Some("private error".into());
        link.apply_meta(home.sync_browser_meta_with_available(&[]));
        away.drain_events();
        assert!(
            away.handoff_error
                .as_deref()
                .is_some_and(|s| s.contains("Try again") && !s.contains("private"))
        );
        assert!(away.handoff_reason.is_some());
        driver.observe(None);
        home.apply_event(BrowserEvent::HandoffCleared, &mut BrowserDrainOutput::default());
        link.apply_meta(home.sync_browser_meta_with_available(&[]));
        away.drain_events();
        assert!(away.handoff_reason.is_none());
        assert!(away.handoff_error.is_none());
        assert!(!link.dispatch_hand_back(0));
    }

    #[test]
    fn sync_handoff_requires_a_full_mirror_and_the_exact_token() {
        let (mut home, driver) = panel();
        driver.observe(Some(&request("a")));
        home.show_driver_handoff();
        let meta = home.sync_browser_meta_with_available(&[]);
        let token = home.handoff_token();
        let (mut view, handle) = BrowserPanelState::synced_mirror("view", Some(&meta), DeviceRole::ViewAndApprove);
        handle.set_action_sink(Some(Arc::new(|_| panic!("read-only device sent input"))));
        view.hand_back();
        assert!(view.handoff_reason.is_some());
        assert!(!handle.dispatch_hand_back(token));
        let action = BrowserAction {
            action: Some(BrowserActionKind::HandBack(token)),
        };
        assert!(crate::sync::browser_action_to_commands(&action, (640, 480)).is_empty());
        home.status = BrowserStatus::Stopped { code: None };
        assert!(home.sync_handoff().is_none());
    }
}
