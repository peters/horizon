//! Horizon board state for browser panels.
//!
//! Protocol, process, frame, input, and session ownership live in the
//! UI-independent `horizon-browser` crate. This module adapts that engine to
//! Horizon persistence, panels, and private MCP host coordination.

mod handoff;
#[doc(hidden)]
pub mod manifest;
mod orientation;
mod remote_identity;
#[cfg(target_os = "linux")]
mod x11_display;
pub use remote_identity::RemoteIdentityDisplay;
mod page;
pub use page::panel_title_for_url;
mod status;
pub use status::BrowserStatus;
mod remote_panel;
pub use remote_panel::RemoteFailure;
mod remote_host;
pub use remote_host::{
    HOST_INPUT_NOTE, KEPT_HOST_NOTE, PANEL_ACTOR, RemoteHostBackend, RemoteHostFailure, RemoteHostRefusal,
};
pub mod file_chooser;
pub mod remote_catalog;
pub mod remote_profile;
pub mod remote_recovery;
pub mod remote_session;
pub use browserctl_control::remote_release;
pub use browserctl_control::remote_slots;
mod backend_switch;
pub mod remote_usage;
pub mod route;
mod route_switch;
mod shared_session;
pub(crate) use shared_session::PersistentProfileShutdownGuard;
pub use shared_session::{
    DEFAULT_BROWSER_PROFILE_ID, LocalBrowserSessionOptions, is_persistent_profile, prune_idle_closing_profiles,
};
mod sync_mirror;
pub use sync_mirror::{
    MirrorEngineOffer, available_sync_browser_engines, backend_from_sync_browser_engine,
    sync_browser_engine_from_backend,
};
pub mod teach;

pub use browserctl_core::remote;
pub use browserctl_core::remote_config;
pub use browserctl_core::{cdp, frames, input, process, session};
use handoff::PanelHandoff;
use remote::RemoteOrientationView;
pub use remote_session::{RemoteRequestError, browser_family, build_remote_session_request};
pub use teach::{ReviewRow, TeachMode};

use std::path::{Path, PathBuf};

use std::sync::Arc;

pub use browserctl_core::{
    ActiveBackendCapabilities, AllocationRefusal, AutomationDisclosurePolicy, AutomationDisclosureStatus,
    BackendAvailability, BackendCapabilities, BackendKind, BrowserBounds, BrowserButton, BrowserCommand, BrowserConfig,
    BrowserEditCommand, BrowserEvent, BrowserEventWaker, BrowserInput, BrowserKey, BrowserModifiers, BrowserSession,
    BrowserShutdownSignal, BrowserVideoCapture, BrowserVideoCaptureOptions, BrowserVideoOperation, BrowserVideoState,
    DEFAULT_VIEWPORT, DEFAULT_ZOOM_PERCENT, FrameDelivery, FrameMetrics, FrameSlot, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT,
    NativeSelectOption, NativeSelectPopup, NestedScrollbar, PageScrollState, RemoteAllocation, RemoteRecoveryStatus,
    RemoteReleaseOutcome, RemoteSessionEvent, RemoteSessionRequest, normalize_navigation_target, zoomed_viewport,
};
const FORCED_CHROME_SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Panel content for `PanelKind::Browser` panels.
pub struct BrowserPanelState {
    pub status: BrowserStatus,
    /// Last URL Chrome actually committed. `Some("")` is a committed blank
    /// target; `None` means the requested startup navigation is still only a
    /// request and must not enter persistence.
    pub url: Option<String>,
    pub title: String,
    pub loading: bool,
    pub frame_slot: Arc<FrameSlot>,
    session: Option<Box<BrowserSession>>,
    /// Outlives the session handle so a final driver-side navigation can be
    /// folded into persistence after browser teardown completes.
    committed_url: session::CommittedUrl,
    /// Driver teardown that must finish before Retry or application exit can
    /// reuse/release this panel's Chrome profile.
    teardown_signal: Option<Box<BrowserShutdownSignal>>,
    /// One-click Retry waits for the prior Chrome profile lock to be released,
    /// then starts this replacement automatically.
    pending_relaunch: Option<PendingRelaunch>,
    pub panel_local_id: String,
    /// Initial URL requested at (re)start, for the URL bar.
    pub requested_url: Option<String>,
    /// Agent currently driving this panel (from manifest heartbeats).
    pub owner: Option<String>,
    handoff: PanelHandoff,
    /// A pending request. Only the local panel gets the agent's text.
    /// A mirror uses an empty reason so the same steering guards apply.
    pub handoff_reason: Option<String>,
    /// Manifest failure from the most recent hand-back attempt.
    pub handoff_error: Option<String>,
    /// The driver is persisting the user's hand-back acknowledgement.
    pub handoff_resolution_pending: bool,
    /// Latest page selection copied by Chrome and not yet written to the host
    /// clipboard by the UI.
    pending_clipboard_text: Option<String>,
    host_focus_request: Option<bool>,
    /// Most recent URL submission error; cleared after a committed navigation.
    pub navigation_error: Option<String>,
    /// Last page-pixel recording failure; cleared when a new recording starts.
    pub video_error: Option<String>,
    /// Latest remote-session lifecycle note (allocation, expiry, release), value-free.
    pub remote_status: Option<String>,
    pub orientation: RemoteOrientationView,
    orientation_pending_since: Option<std::time::Instant>,
    orientation_queue_rejection: Option<String>,
    /// The remote session this panel runs (or ran) at; `None` for a local
    /// browser. Carries the resolved authorization for this process only.
    remote: Option<remote_panel::RemoteLifecycle>,
    /// The browser host of another machine that holds the page of this panel,
    /// with the channel that reads its frames; `None` for a local browser.
    remote_host: Option<remote_host::RemoteHostSlot>,
    sync_mirror: Option<crate::sync::SyncBrowserMirrorHandle>,
    sync_publisher: Option<sync_mirror::SyncPublisherBridge>,
    backend_rollback: Option<Box<backend_switch::BackendRollback>>,
    /// User-typed navigation kept as the display and retry target until the
    /// driver commits a reachable page, so the input is never discarded.
    pending_user_navigation: Option<String>,
    /// User activity that can navigate (typed URL, back, forward, reload, a
    /// click, a key press) so far; lets a pending create tell a user takeover
    /// from the requested first page committing.
    user_navigations: std::sync::atomic::AtomicU32,
    /// A backend selection changed since the last output drain and must be
    /// folded into the persisted runtime state exactly once.
    persisted_config_changed: bool,
    config: BrowserConfig,
    shared_session: Option<Arc<shared_session::ProfileSession>>,
    retiring_profile_guard: Option<shared_session::PersistentProfileShutdownGuard>,
    retiring_teardowns: Vec<backend_switch::RetiringTeardown>,
    teach: Option<TeachMode>,
}

struct PendingRelaunch {
    initial_url: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrowserDrainOutput {
    pub had_output: bool,
    pub url_changed: bool,
    pub config_changed: bool,
}

impl BrowserPanelState {
    /// Whether the session has ended, rather than reporting a warning while
    /// its driver is still recovering or waiting to relaunch.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        if self.is_sync_mirror() {
            return false;
        }
        if self.is_remote_host() {
            return !self.status.is_alive();
        }
        !self.status.is_alive() && self.session.is_none() && self.pending_relaunch.is_none()
    }

    /// Driver-less panel for tests that only exercise command dispatch.
    #[doc(hidden)]
    #[must_use]
    pub fn inert() -> Self {
        Self {
            status: BrowserStatus::Stopped { code: None },
            url: None,
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "inert".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
            teach: None,
        }
    }

    /// Create the state and start the driver thread.
    ///
    /// # Errors
    ///
    /// Returns an error if a relative profile root cannot be resolved from
    /// the process launch directory.
    pub fn start(
        panel_local_id: impl Into<String>,
        config: &BrowserConfig,
        initial_url: Option<String>,
    ) -> crate::error::Result<Self> {
        Self::start_local(
            panel_local_id.into(),
            config,
            initial_url,
            LocalBrowserSessionOptions::default(),
        )
    }

    /// Restore a profile group or open a browser panel on the default profile.
    ///
    /// # Errors
    /// Invalid launch paths cannot be resolved.
    pub fn start_with_session(
        panel_local_id: String,
        config: &BrowserConfig,
        initial_url: Option<String>,
        session_id: Option<&str>,
    ) -> crate::error::Result<Self> {
        Self::start_local(
            panel_local_id,
            config,
            initial_url,
            LocalBrowserSessionOptions {
                session_id,
                ..LocalBrowserSessionOptions::default()
            },
        )
    }

    /// Start a local browser panel with explicit session, isolation, and
    /// restore semantics.
    ///
    /// # Errors
    /// Invalid launch paths or conflicting shared-profile routes are rejected.
    pub fn start_local(
        panel_local_id: String,
        config: &BrowserConfig,
        initial_url: Option<String>,
        options: LocalBrowserSessionOptions<'_>,
    ) -> crate::error::Result<Self> {
        let mut config = route::managed(config).map_err(|error| crate::error::Error::State(error.to_string()))?;
        config = config.resolved_for_launch()?;
        let home = crate::horizon_home::HorizonHome::resolve();
        let profile_root_resolved = retain_effective_profile_root(&mut config, &home.root().join("browser-profiles"));
        let initial_url = initial_url.map(|url| normalize_navigation_target(&url));
        let shared_session = if matches!(config.backend, BackendKind::ChromiumCdp | BackendKind::FirefoxBidi) {
            let profile_id = shared_session::resolve_profile_id(&config, &home, &panel_local_id, options);
            Some(
                shared_session::acquire_for_panel(&config, profile_id, &panel_local_id)
                    .map_err(|error| crate::error::Error::State(error.to_string()))?,
            )
        } else {
            None
        };
        let mut state = Self {
            status: BrowserStatus::Starting,
            url: None,
            title: String::new(),
            loading: true,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            requested_url: initial_url.clone(),
            panel_local_id,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: profile_root_resolved,
            config,
            shared_session,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
            teach: None,
        };
        state.launch_session(initial_url);
        Ok(state)
    }

    /// (Re)start the driver — used for the Retry action after a failure.
    /// Resumes at the last-viewed URL when one is known, so a crashed
    /// browser returns the user to where they were rather than the panel's
    /// initial URL.
    pub fn relaunch(&mut self) {
        if self.is_sync_mirror() {
            return;
        }
        if self.is_remote_host() {
            self.relaunch_remote_host();
            return;
        }
        self.launch_session(self.relaunch_target());
    }

    /// The URL the next relaunch should open: a navigation the user typed
    /// while the driver was absent wins over the last committed URL, which
    /// wins over the requested startup target.
    fn relaunch_target(&self) -> Option<String> {
        self.pending_user_navigation
            .clone()
            .or_else(|| self.url.clone().filter(|url| !url.is_empty()))
            .or_else(|| self.requested_url.clone().filter(|url| !url.is_empty()))
    }

    /// URL shown in browser chrome. A navigation typed while the driver was
    /// absent stays visible as the pending relaunch target; before Chrome
    /// commits anything, preserve the requested startup target as editable
    /// UI without treating it as persisted browser history.
    #[must_use]
    pub fn display_url(&self) -> &str {
        if let Some(pending) = self.pending_user_navigation.as_deref().filter(|url| !url.is_empty()) {
            return pending;
        }
        self.url.as_deref().unwrap_or_else(|| {
            self.requested_url
                .as_deref()
                .filter(|url| *url != "about:blank")
                .unwrap_or_default()
        })
    }

    /// Last URL Chrome actually committed. `Some("")` means Chrome committed
    /// a blank target; `None` means the requested startup navigation has not
    /// committed and must not enter runtime persistence yet.
    #[must_use]
    pub fn committed_url_for_persistence(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Profile root this panel was launched with. Persisting it separately
    /// keeps the profile reachable if the live config changes before the
    /// panel is next saved.
    #[must_use]
    pub fn profile_root_for_persistence(&self) -> Option<&Path> {
        self.config.profile_root.as_deref()
    }

    #[must_use]
    pub const fn backend(&self) -> BackendKind {
        self.config.backend
    }

    #[must_use]
    pub fn backend_capabilities(&self) -> BackendCapabilities {
        if self.is_sync_mirror() {
            Self::sync_mirror_capabilities()
        } else if self.is_remote() {
            BackendCapabilities::remote_session()
        } else if self.is_remote_host() {
            self.remote_host_capabilities()
        } else {
            self.config.backend.capabilities()
        }
    }

    #[must_use]
    pub fn active_backend_capabilities(&self) -> Option<ActiveBackendCapabilities> {
        self.frame_slot.active_backend_capabilities()
    }

    fn launch_session(&mut self, initial_url: Option<String>) {
        self.reset_orientation_view();
        self.navigation_error = None;
        let Ok(remote) = self.take_remote_request() else {
            self.refuse_remote_relaunch();
            return;
        };
        self.frame_slot.clear_backend_capabilities();
        // Drop the previous driver (if any) and wait for its Chrome to be
        // gone: the replacement reuses the same profile directory, and a
        // second instance would lose the profile lock race.
        if let Some(session) = self.session.take() {
            self.teardown_signal = Some(Box::new(BrowserSession::shutdown_signal(*session)));
        }
        self.clear_agent_state_for_relaunch();
        if !self.retry_ready() {
            debug_assert!(remote.is_none(), "a remote panel has no previous driver to wait for");
            self.pending_relaunch = Some(PendingRelaunch { initial_url });
            self.loading = true;
            self.status = BrowserStatus::Starting;
            return;
        }
        self.start_session(initial_url, remote);
    }

    fn start_session(&mut self, initial_url: Option<String>, remote: Option<RemoteSessionRequest>) {
        let browser = self.config.clone();
        #[cfg(target_os = "linux")]
        let browser = match x11_display::launch_config(browser, remote.is_some(), |key| std::env::var_os(key)) {
            Ok(config) => config,
            Err(error) => {
                self.loading = false;
                self.status = BrowserStatus::Error {
                    message: error.to_string(),
                };
                return;
            }
        };
        let home = crate::horizon_home::HorizonHome::resolve();
        let capture_directory = self.capture_directory(&home);
        self.frame_slot.file_chooser().register_consumer();
        let (width, height) = self.launch_viewport();
        let session_config = session::BrowserSessionConfig {
            browser,
            panel_local_id: self.panel_local_id.clone(),
            // A navigation typed while the driver was absent takes precedence
            // over the queued relaunch target: it is the freshest request.
            initial_url: self.pending_user_navigation.clone().or(initial_url),
            width,
            height,
            // Reuse the current slot across same-backend retries; cross-backend
            // parallel switches swap onto a fresh slot, and consumers key frame
            // upload deduplication on both slot identity and `seq`.
            frame_slot: Arc::clone(&self.frame_slot),
            coordination: Some(
                self.handoff
                    .new_driver(remote.as_ref().map(|request| request.recovery.clone())),
            ),
            capture_directory: Some(capture_directory),
            video: Arc::new(browserctl_core::VideoCaptureHandle::default()),
            remote,
        };
        let recovery = session_config.remote.as_ref().map(|request| request.recovery.clone());
        let started = if let Some(group) = &self.shared_session {
            session::start_shared_session(session_config, group.shared_group())
        } else {
            session::start_session(session_config)
        };
        match started {
            Ok(handle) => {
                self.committed_url = handle.committed_url();
                // The pending submission is only cleared once the session
                // commits a navigation (see sync_committed_url): a startup
                // that dies before navigate_to must keep it so Retry
                // re-targets the user's request, not the stale URL.
                self.status = BrowserStatus::Starting;
                self.loading = true;
                self.session = Some(Box::new(handle));
            }
            Err(error) => {
                if let Some(recovery) = recovery {
                    recovery.cancel_before_launch();
                }
                self.status = BrowserStatus::Error {
                    message: error.to_string(),
                };
            }
        }
    }

    fn continue_pending_relaunch(&mut self) -> bool {
        if self.pending_relaunch.is_none() || !self.retry_ready() {
            return false;
        }
        let Some(pending) = self.pending_relaunch.take() else {
            return false;
        };
        // A queued relaunch is always local: a remote panel launches once.
        self.start_session(pending.initial_url, None);
        true
    }

    fn clear_agent_state_for_relaunch(&mut self) {
        self.owner = None;
        self.handoff = PanelHandoff::default();
        self.handoff_reason = None;
        self.handoff_error = None;
        self.handoff_resolution_pending = false;
    }

    pub fn send(&self, command: BrowserCommand) {
        let _ = self.try_send(command);
    }

    #[must_use]
    pub fn video_capture(&self) -> Option<BrowserVideoCapture> {
        self.session.as_ref().and_then(|session| session.video_capture())
    }

    #[must_use]
    pub fn needs_event_waker(&self) -> bool {
        if self.is_sync_mirror() {
            return self.needs_sync_mirror_waker();
        }
        if self
            .sync_publisher
            .as_ref()
            .is_some_and(sync_mirror::SyncPublisherBridge::needs_waker)
        {
            return true;
        }
        if self.is_remote_host() {
            return self.needs_remote_host_waker();
        }
        self.session.as_ref().is_some_and(|session| session.needs_event_waker())
    }

    pub fn set_event_waker(&self, callback: BrowserEventWaker) {
        if self.is_sync_mirror() {
            self.set_sync_mirror_waker(callback);
            return;
        }
        if let Some(bridge) = &self.sync_publisher {
            bridge.set_waker(Arc::clone(&callback));
        }
        if self.is_remote_host() {
            self.set_remote_host_waker(callback);
            return;
        }
        if let Some(session) = &self.session {
            session.set_event_waker(callback);
        }
    }

    /// Live local driver. A handle can outlive its receiver.
    #[must_use]
    pub fn can_accept_commands(&self) -> bool {
        self.session.as_deref().is_some_and(BrowserSession::can_accept_commands)
    }

    /// Chrome record control.
    #[must_use]
    pub fn can_start_recording(&self) -> bool {
        self.can_accept_commands()
    }

    /// Queue a command only when the driver session currently exists.
    #[must_use]
    pub fn try_send(&self, command: BrowserCommand) -> bool {
        if self.is_sync_mirror() {
            return self.try_send_sync_mirror(&command);
        }
        if self.is_remote_host() {
            if self.remote_host_refusal(&command).is_some() {
                return false;
            }
            let may_navigate = page::command_may_navigate(&command);
            let accepted = self.send_remote_host(command);
            if accepted && may_navigate {
                self.user_navigations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            return accepted;
        }
        // Chrome commands, and the input that can navigate from inside the
        // page (a click on a link, Enter in a form), count as user activity
        // that may take a pending startup navigation over, but only once the
        // driver accepted them; pointer moves and wheel events do not
        // navigate on their own.
        let may_navigate = page::command_may_navigate(&command);
        let accepted = self.session.as_ref().is_some_and(|session| session.send(command));
        if accepted && may_navigate {
            self.user_navigations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        accepted
    }

    /// Number of user actions that can navigate (typed URL, back, forward,
    /// reload, click, key press) on this panel so far.
    #[must_use]
    pub fn user_navigation_count(&self) -> u32 {
        self.user_navigations.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Submit a user-typed navigation and retain it as the display/retry
    /// target until a reachable page commits. Returns `true` when the driver
    /// accepted it; a missing driver is surfaced via `navigation_error`.
    pub fn submit_navigation(&mut self, url: &str) -> bool {
        let url = normalize_navigation_target(url);
        self.pending_user_navigation = Some(url.clone());
        self.navigation_error = None;
        if self.try_send(BrowserCommand::Navigate(url)) {
            return true;
        }
        self.navigation_error = Some("Browser is not running; press Retry to open the typed URL".to_string());
        false
    }

    /// Take page text copied by headless Chrome for the UI's host clipboard.
    pub fn take_clipboard_text(&mut self) -> Option<String> {
        self.pending_clipboard_text.take()
    }

    /// Take a Safari request to restore focus to the host viewport.
    pub fn take_host_focus_request(&mut self) -> Option<bool> {
        self.host_focus_request.take()
    }

    /// Stop the driver asynchronously (panel close during a session):
    /// the driver finishes its Chrome teardown on its own thread. The
    /// teardown-completion signal is preserved (as in
    /// [`Self::request_shutdown`]) so a live state keeps process control
    /// over the stopping driver and undrained frame notifications are
    /// released.
    pub fn stop(&mut self) {
        self.request_shutdown();
    }

    /// Ask the driver to stop and remember its teardown-completion signal;
    /// the app-shutdown paths join on it so exit cannot outrun the profile
    /// lock.
    pub fn request_shutdown(&mut self) {
        self.shutdown_remote_host();
        self.clear_remote_identity();
        self.pending_relaunch = None;
        if let Some(session) = self.session.take() {
            self.teardown_signal = Some(Box::new((*session).shutdown_signal()));
        }
        if matches!(self.status, BrowserStatus::Starting | BrowserStatus::Ready) {
            self.status = BrowserStatus::Stopped { code: None };
        }
    }

    /// Take the stored teardown-completion signal, if a shutdown was
    /// requested and not yet joined.
    pub(crate) fn take_shutdown_signal(&mut self) -> Option<BrowserShutdownSignal> {
        self.teardown_signal.take().map(|signal| *signal)
    }

    /// Request driver shutdown and wait up to `timeout` for Chrome teardown.
    #[must_use]
    pub fn shutdown_with_timeout(&mut self, timeout: std::time::Duration) -> bool {
        self.request_shutdown();
        self.wait_all_shutdown_signals(timeout)
    }

    /// Whether a failed/stopped session has fully released its Chrome
    /// process and profile, making Retry safe. Polling is non-blocking so the
    /// recovery placeholder cannot freeze the UI.
    pub fn retry_ready(&mut self) -> bool {
        self.prune_retiring_teardowns();
        if let Some(signal) = &self.teardown_signal {
            if !signal.is_complete() {
                return false;
            }
            self.teardown_signal = None;
            self.retiring_profile_guard = None;
        }
        if self.has_retiring_backend(self.config.backend) {
            return false;
        }
        if !self.is_remote() {
            let home = crate::horizon_home::HorizonHome::resolve();
            let profile_id = self.shared_profile_id().unwrap_or(&self.panel_local_id);
            let profile_dir = profile_dir_for_home(&self.config, &home, profile_id);
            if manifest::profile::is_profile_mutation_pending(&profile_dir)
                || shared_session::is_profile_closing(&self.config, profile_id)
            {
                return false;
            }
        }
        true
    }

    #[doc(hidden)]
    pub fn mark_config_changed_for_tests(&mut self) {
        self.persisted_config_changed = true;
    }

    /// Keeps the next relaunch waiting for this teardown, so a test can switch
    /// the panel without starting a browser.
    #[doc(hidden)]
    pub fn hold_teardown_for_tests(&mut self, signal: BrowserShutdownSignal) {
        self.teardown_signal = Some(Box::new(signal));
    }

    /// Drain driver events into panel state, separating visible activity from
    /// URL changes that must dirty the persisted runtime state.
    pub fn drain_events(&mut self) -> BrowserDrainOutput {
        if self.is_sync_mirror() {
            return self.drain_sync_mirror();
        }
        self.prune_retiring_teardowns();
        let orientation_expired = self.expire_orientation_pending();
        let sync_dispatched = self.drain_sync_publisher_actions();
        if self.is_remote_host() {
            let mut output = self.drain_remote_host();
            output.had_output |= orientation_expired || sync_dispatched;
            return output;
        }
        let relaunched = self.continue_pending_relaunch();
        let config_changed = std::mem::take(&mut self.persisted_config_changed);
        let events = self
            .session
            .as_ref()
            .map(|session| session.event_rx.try_iter().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut output = BrowserDrainOutput {
            had_output: relaunched || config_changed || orientation_expired || sync_dispatched,
            config_changed,
            ..BrowserDrainOutput::default()
        };
        for event in events {
            self.apply_event(event, &mut output);
        }
        self.sync_committed_url(&mut output);
        self.drain_teach_observations(&mut output);
        output.had_output |= self.roll_back_failed_backend_switch();
        output
    }

    fn drain_teach_observations(&mut self, output: &mut BrowserDrainOutput) {
        let Some(teach) = self.teach.as_mut() else {
            return;
        };
        let mut ingested = false;
        while let Some(observation) = self.frame_slot.take_teach_observation() {
            teach.ingest(observation);
            ingested = true;
        }
        if ingested {
            output.had_output = true;
        }
    }

    /// Start Teach recording on this panel.
    ///
    /// # Errors
    /// Private routine storage could not be created.
    pub fn start_teach(&mut self, name: impl Into<String>) -> Result<(), horizon_browser_routines::RoutineError> {
        if self.teach.as_ref().is_some_and(TeachMode::is_stopped) {
            return Ok(());
        }
        if self.teach.is_some() {
            self.resume_teach();
            return Ok(());
        }
        let teach = TeachMode::start(name, self.backend())?;
        self.frame_slot.set_teach_recording(true);
        self.teach = Some(teach);
        Ok(())
    }

    #[must_use]
    pub fn teach(&self) -> Option<&TeachMode> {
        self.teach.as_ref()
    }

    pub fn teach_mut(&mut self) -> Option<&mut TeachMode> {
        self.teach.as_mut()
    }

    pub fn pause_teach(&mut self) {
        if let Some(teach) = self.teach.as_mut() {
            teach.pause();
        }
        self.frame_slot.set_teach_recording(false);
    }

    pub fn resume_teach(&mut self) {
        if self.handoff_reason.is_some() {
            return;
        }
        if let Some(teach) = self.teach.as_mut() {
            teach.resume();
        }
        if self
            .teach
            .as_ref()
            .is_some_and(|teach| !teach.is_stopped() && !teach.is_paused())
        {
            self.frame_slot.set_teach_recording(true);
        }
    }

    pub fn stop_teach(&mut self) {
        if let Some(teach) = self.teach.as_mut() {
            teach.stop();
        }
        self.frame_slot.set_teach_recording(false);
    }

    /// Discard the Teach session and its draft.
    ///
    /// # Errors
    /// Draft unlink failure.
    pub fn discard_teach(&mut self) -> Result<(), horizon_browser_routines::RoutineError> {
        self.frame_slot.set_teach_recording(false);
        if let Some(teach) = self.teach.as_mut() {
            teach.discard()?;
        }
        self.teach = None;
        Ok(())
    }

    fn apply_event(&mut self, event: BrowserEvent, output: &mut BrowserDrainOutput) {
        match event {
            BrowserEvent::BackendReady(_) => output.had_output = true,
            BrowserEvent::Ready => {
                self.status = BrowserStatus::Ready;
                self.commit_backend_switch();
                // A startup without a fresh navigation never receives
                // Loading(false); a real navigation queues Loading(true)
                // immediately after Ready.
                self.loading = false;
                output.had_output = true;
            }
            BrowserEvent::Title(title) => {
                if self.title != title {
                    self.title = title;
                    output.had_output = true;
                }
            }
            BrowserEvent::UrlChanged(url) => self.apply_committed_url(&url, output),
            BrowserEvent::NavigationFailed(message) => {
                self.navigation_error = Some(message);
                output.had_output = true;
            }
            BrowserEvent::Loading(loading) => self.loading = loading,
            BrowserEvent::Frame { .. } => {
                self.frame_slot.release_notification();
                output.had_output = true;
            }
            BrowserEvent::Warning(message) => {
                self.frame_slot.clear();
                self.status = BrowserStatus::Error { message };
                output.had_output = true;
            }
            BrowserEvent::OrientationChanged(view) => {
                self.apply_orientation_view(view);
                output.had_output = true;
            }
            BrowserEvent::VideoFailed(message) => {
                self.video_error = Some(message);
                output.had_output = true;
            }
            BrowserEvent::Stopped { code } => self.apply_stopped(code, output),
            BrowserEvent::RemoteSession(event) => self.apply_remote_session_event(event, output),
            BrowserEvent::HandoffRequested(_) => {
                self.show_driver_handoff();
                if self.teach.is_some() {
                    self.pause_teach();
                }
                output.had_output = true;
            }
            BrowserEvent::HandoffCleared => {
                self.handoff.token = 0;
                self.handoff_error = None;
                self.handoff_resolution_pending = false;
                if self.handoff_reason.is_some() {
                    self.handoff_reason = None;
                    output.had_output = true;
                }
            }
            BrowserEvent::HandoffResolutionFailed(message) => {
                // A replacement request can arrive ahead of the old acknowledgement.
                if self.handoff_resolution_pending {
                    self.handoff_error = Some(message);
                    self.handoff_resolution_pending = false;
                    output.had_output = true;
                }
            }
            BrowserEvent::ClipboardText(text) => {
                self.pending_clipboard_text = Some(text);
                output.had_output = true;
            }
            BrowserEvent::HostFocusRequested { ready } => {
                self.host_focus_request = Some(self.host_focus_request.unwrap_or(false) || ready);
                output.had_output = true;
            }
            BrowserEvent::OwnerChanged(owner) => {
                if self.owner != owner {
                    self.owner = owner;
                    output.had_output = true;
                }
            }
        }
    }

    fn apply_committed_url(&mut self, url: &str, output: &mut BrowserDrainOutput) {
        if self.url.as_deref() != Some(url) {
            self.url = Some(url.to_string());
            output.url_changed = true;
        }
        self.navigation_error = None;
        // The event sender publishes this URL before queuing the event, so
        // sync_committed_url cannot reliably clear a pending submission.
        if !url.is_empty() && url != "about:blank" {
            self.pending_user_navigation = None;
        }
        output.had_output = true;
    }

    fn apply_stopped(&mut self, code: Option<i32>, output: &mut BrowserDrainOutput) {
        self.reset_orientation_view();
        self.clear_remote_identity();
        if let Some(session) = self.session.take() {
            self.teardown_signal = Some(Box::new((*session).completion_signal()));
        }
        self.frame_slot.clear();
        let keep_error = matches!(self.status, BrowserStatus::Error { .. });
        if !keep_error || code.is_some() {
            self.status = BrowserStatus::Stopped { code };
        }
        if self.handoff_resolution_pending {
            self.handoff_resolution_pending = false;
            self.handoff_error = Some("browser stopped before the hand-back acknowledgement was saved".to_string());
        }
        output.had_output = true;
    }

    fn sync_committed_url(&mut self, output: &mut BrowserDrainOutput) {
        let Some(url) = self.committed_url.snapshot() else {
            return;
        };
        if self.url.as_deref() == Some(url.as_str()) {
            return;
        }
        // The driver committed a real navigation: the pending submission it
        // was carrying is done (exact match or the post-redirect
        // destination). about:blank commits are not navigation results.
        if url != "about:blank" {
            self.pending_user_navigation = None;
        }
        self.url = Some(url);
        self.navigation_error = None;
        output.url_changed = true;
        output.had_output = true;
    }
}

impl Drop for BrowserPanelState {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Resolve the private host-coordination directory for browser panels.
#[doc(hidden)]
#[must_use]
pub fn manifest_dir() -> PathBuf {
    manifest::default_manifest_dir()
}

pub(crate) fn profile_dir_for_home(
    config: &BrowserConfig,
    home: &crate::horizon_home::HorizonHome,
    panel_local_id: &str,
) -> PathBuf {
    config.panel_profile_dir_with_default_root(panel_local_id, &home.root().join("browser-profiles"))
}

fn retain_effective_profile_root(config: &mut BrowserConfig, default_root: &Path) -> bool {
    if config.profile_root.is_some() {
        return false;
    }
    config.profile_root = Some(config.effective_profile_root(default_root));
    true
}

pub use browserctl_core::provider_catalog;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults() {
        let config = BrowserConfig::default();
        assert_eq!(config.quality, 60);
        assert_eq!(config.every_nth_frame, 1);
        assert!(config.command.is_none());
    }

    #[test]
    fn resolved_profile_root_is_retained_for_persistence_and_cleanup() {
        let mut config = BrowserConfig::default();

        assert!(retain_effective_profile_root(
            &mut config,
            Path::new("/profiles/first-default")
        ));
        assert_eq!(config.profile_root, Some(PathBuf::from("/profiles/first-default")));
        assert!(!retain_effective_profile_root(
            &mut config,
            Path::new("/profiles/later-default")
        ));
        assert_eq!(config.profile_root, Some(PathBuf::from("/profiles/first-default")));
    }

    #[test]
    fn status_transitions() {
        assert!(BrowserStatus::default().is_alive());
        assert!(BrowserStatus::Ready.is_alive());
        assert!(!BrowserStatus::Stopped { code: None }.is_alive());
        assert!(
            !BrowserStatus::Error {
                message: "x".to_string()
            }
            .is_alive()
        );
    }

    #[test]
    fn warning_during_recovery_is_not_an_ended_session() {
        let root = tempfile::tempdir().expect("profile root");
        let config = BrowserConfig {
            command: Some(root.path().join("missing-browser").to_string_lossy().into_owned()),
            profile_root: Some(root.path().join("profiles")),
            ..BrowserConfig::default()
        };
        let mut state = BrowserPanelState::start("warning-recovery", &config, None).expect("session handle");
        let mut output = BrowserDrainOutput::default();
        state.apply_event(BrowserEvent::Warning("temporary setup failure".into()), &mut output);
        assert!(!state.has_ended(), "a warning cannot retire an attached driver");
        state.apply_event(BrowserEvent::Ready, &mut output);
        assert!(!state.has_ended());
        state.apply_event(BrowserEvent::Warning("terminal failure".into()), &mut output);
        state.apply_event(BrowserEvent::Stopped { code: None }, &mut output);
        assert!(state.has_ended());
        assert!(matches!(state.status, BrowserStatus::Error { .. }));
        assert!(state.shutdown_with_timeout(std::time::Duration::from_secs(5)));
    }

    #[test]
    fn submission_without_a_driver_is_retained_and_surfaced() {
        let mut state = BrowserPanelState {
            status: BrowserStatus::Stopped { code: None },
            url: Some("https://old.example/".to_string()),
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "submit-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        assert!(!state.submit_navigation("typed.example/page"));
        assert!(state.navigation_error.is_some());
        // The typed URL stays visible in the URL bar even though the last
        // committed URL is known, and becomes the relaunch target.
        assert_eq!(state.display_url(), "https://typed.example/page");
        assert_eq!(state.relaunch_target(), Some("https://typed.example/page".to_string()));
        // Persistence semantics are untouched: only committed URLs persist.
        assert_eq!(state.committed_url_for_persistence(), Some("https://old.example/"));
    }

    #[test]
    fn retry_stays_disabled_until_teardown_completes() {
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let mut state = BrowserPanelState {
            status: BrowserStatus::Error {
                message: "stopped".to_string(),
            },
            url: None,
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: Some(Box::new(BrowserShutdownSignal::for_test(completion_rx))),
            pending_relaunch: None,
            panel_local_id: "retry-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        assert!(!state.retry_ready());
        assert_eq!(completion_tx.send(()), Ok(()));
        assert!(state.retry_ready());
        assert!(state.teardown_signal.is_none());
    }

    #[test]
    fn backend_switch_marks_persisted_state_dirty_once() {
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let mut state = BrowserPanelState {
            status: BrowserStatus::Ready,
            url: Some("https://example.com/".to_string()),
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: Some(Box::new(BrowserShutdownSignal::for_test(completion_rx))),
            pending_relaunch: None,
            panel_local_id: "backend-persistence-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        state.switch_backend(BackendKind::FirefoxBidi);
        assert_eq!(state.backend(), BackendKind::FirefoxBidi);

        let first = state.drain_events();
        assert!(first.config_changed);
        assert!(first.had_output);
        assert!(!first.url_changed);

        let second = state.drain_events();
        assert!(!second.config_changed);
        assert_eq!(completion_tx.send(()), Ok(()));
    }

    #[test]
    fn shutdown_with_timeout_waits_for_driver_completion() {
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let (start_tx, start_rx) = std::sync::mpsc::channel();
        let mut state = BrowserPanelState {
            status: BrowserStatus::Ready,
            url: None,
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: Some(Box::new(BrowserShutdownSignal::for_test(completion_rx))),
            pending_relaunch: None,
            panel_local_id: "shutdown-wait-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };
        let completion = std::thread::spawn(move || {
            let _ = start_rx.recv();
            std::thread::sleep(std::time::Duration::from_millis(30));
            completion_tx.send(())
        });
        let started = std::time::Instant::now();
        assert_eq!(start_tx.send(()), Ok(()));

        assert!(state.shutdown_with_timeout(std::time::Duration::from_secs(1)));
        assert!(started.elapsed() >= std::time::Duration::from_millis(20));
        assert!(completion.join().is_ok_and(|result| result.is_ok()));
    }

    #[test]
    fn command_acceptance_follows_the_channel_not_browser_status() {
        let mut state = BrowserPanelState::inert();
        let start = BrowserCommand::Video {
            operation: BrowserVideoOperation::Start,
            options: None,
        };
        assert!(!state.can_accept_commands());
        assert!(!state.try_send(start.clone()));

        state.status = BrowserStatus::Ready;
        assert!(!state.can_accept_commands());

        state.status = BrowserStatus::Starting;
        state.pending_relaunch = Some(PendingRelaunch { initial_url: None });
        assert!(!state.can_accept_commands());
        assert!(!state.try_send(start));
    }

    #[test]
    fn queued_retry_launches_after_teardown_without_another_click() {
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let mut state = BrowserPanelState {
            status: BrowserStatus::Starting,
            url: None,
            title: String::new(),
            loading: true,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: Some(Box::new(BrowserShutdownSignal::for_test(completion_rx))),
            pending_relaunch: Some(PendingRelaunch { initial_url: None }),
            panel_local_id: "queued-retry-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig {
                command: Some("/definitely/missing/chrome".to_string()),
                ..BrowserConfig::default()
            },
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        assert!(!state.continue_pending_relaunch());
        assert_eq!(completion_tx.send(()), Ok(()));
        assert!(state.continue_pending_relaunch());
        assert!(state.pending_relaunch.is_none());
        assert!(state.session.is_some());
        assert!(
            state.handoff.has_driver(),
            "the new session must keep its coordination handle"
        );
        // The deliberately missing executable closes its receiver asynchronously.
        // A retained session handle must not keep accepting commands after that exit.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while state.can_accept_commands() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(!state.can_accept_commands());
        assert!(state.session.is_some());
        assert!(!state.try_send(BrowserCommand::Reload));
        state.request_shutdown();
        if let Some(signal) = state.take_shutdown_signal() {
            assert!(signal.wait(std::time::Duration::from_secs(2)));
        }
    }

    #[test]
    fn profile_cleanup_waits_for_driver_teardown() {
        let root = tempfile::tempdir().expect("temp dir");
        let profile_dir = root.path().join("panel-profile");
        std::fs::create_dir(&profile_dir).expect("profile dir");
        std::fs::write(profile_dir.join("Preferences"), b"state").expect("profile state");
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();

        let signal = BrowserShutdownSignal::for_test(completion_rx).with_profile_cleanup(profile_dir.clone());
        assert!(profile_dir.exists());
        assert_eq!(completion_tx.send(()), Ok(()));
        assert!(signal.wait(std::time::Duration::from_secs(1)));
        assert!(!profile_dir.exists());
    }

    #[test]
    fn failed_profile_cleanup_is_not_acknowledged_as_complete() {
        let root = tempfile::tempdir().expect("temp dir");
        let profile_path = root.path().join("not-a-directory");
        std::fs::write(&profile_path, b"profile placeholder").expect("profile placeholder");
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let signal = BrowserShutdownSignal::for_test(completion_rx).with_profile_cleanup(profile_path.clone());
        assert_eq!(completion_tx.send(()), Ok(()));

        assert!(!signal.wait(std::time::Duration::from_secs(1)));
        assert!(!signal.is_complete());
        assert!(profile_path.exists());

        std::fs::remove_file(&profile_path).expect("remove profile placeholder");
        assert!(signal.force_cleanup(std::time::Duration::from_secs(1)));
        assert!(!profile_path.exists());
    }

    #[test]
    fn failed_hand_back_keeps_the_retry_affordance() {
        let mut state = BrowserPanelState {
            status: BrowserStatus::Stopped { code: None },
            url: None,
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "handoff-test".to_string(),
            requested_url: None,
            owner: Some("agent".to_string()),
            handoff: PanelHandoff::default(),
            handoff_reason: Some("captcha".to_string()),
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        state.hand_back();

        assert_eq!(state.handoff_reason.as_deref(), Some("captcha"));
        assert!(state.handoff_error.is_some());
        assert!(!state.handoff_resolution_pending);
    }

    #[test]
    fn committed_url_is_applied_after_the_session_event_receiver_is_gone() {
        let committed_url = session::CommittedUrl::default();
        committed_url.publish("https://example.com/final");
        let mut state = BrowserPanelState {
            status: BrowserStatus::Stopped { code: None },
            url: Some("https://example.com/old".to_string()),
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url,
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "final-url-test".to_string(),
            requested_url: None,
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: Some("stale error".to_string()),
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        let output = state.drain_events();

        assert_eq!(state.url.as_deref(), Some("https://example.com/final"));
        assert!(state.navigation_error.is_none());
        assert!(output.url_changed);
        assert!(output.had_output);
    }

    #[test]
    fn requested_url_stays_out_of_persistence_until_chrome_commits() {
        let mut state = BrowserPanelState {
            status: BrowserStatus::Starting,
            url: None,
            title: String::new(),
            loading: true,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "requested-url-test".to_string(),
            requested_url: Some("https://example.com/requested".to_string()),
            owner: None,
            handoff: PanelHandoff::default(),
            handoff_reason: None,
            handoff_error: None,
            handoff_resolution_pending: false,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        assert_eq!(state.display_url(), "https://example.com/requested");
        assert_eq!(state.committed_url_for_persistence(), None);

        state.committed_url.publish("");
        let output = state.drain_events();

        assert_eq!(state.display_url(), "");
        assert_eq!(state.committed_url_for_persistence(), Some(""));
        assert!(output.url_changed);
    }

    #[test]
    fn relaunch_clears_agent_state_from_the_stopped_driver() {
        let mut state = BrowserPanelState {
            status: BrowserStatus::Stopped { code: None },
            url: None,
            title: String::new(),
            loading: false,
            frame_slot: Arc::new(FrameSlot::new()),
            session: None,
            committed_url: session::CommittedUrl::default(),
            teardown_signal: None,
            pending_relaunch: None,
            panel_local_id: "relaunch-test".to_string(),
            requested_url: None,
            owner: Some("agent".to_string()),
            handoff: PanelHandoff::default(),
            handoff_reason: Some("captcha".to_string()),
            handoff_error: Some("driver unavailable".to_string()),
            handoff_resolution_pending: true,
            pending_clipboard_text: None,
            host_focus_request: None,
            navigation_error: None,
            video_error: None,
            remote_status: None,
            orientation: RemoteOrientationView::default(),
            orientation_pending_since: None,
            orientation_queue_rejection: None,
            remote: None,
            remote_host: None,
            sync_mirror: None,
            sync_publisher: None,
            backend_rollback: None,
            pending_user_navigation: None,
            user_navigations: std::sync::atomic::AtomicU32::new(0),
            persisted_config_changed: false,
            config: BrowserConfig::default(),
            teach: None,
            shared_session: None,
            retiring_profile_guard: None,
            retiring_teardowns: Vec::new(),
        };

        state.clear_agent_state_for_relaunch();

        assert!(state.owner.is_none());
        assert!(state.handoff_reason.is_none());
        assert!(state.handoff_error.is_none());
        assert!(!state.handoff_resolution_pending);
    }

    #[cfg(unix)]
    #[test]
    fn blocked_browser_startup_never_stalls_the_calling_thread() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::{Duration, Instant};

        let root = tempfile::tempdir().expect("temp dir");
        let gate_fifo = root.path().join("startup-gate.fifo");
        let mkfifo = std::process::Command::new("mkfifo")
            .arg(&gate_fifo)
            .status()
            .expect("run mkfifo");
        assert!(mkfifo.success(), "mkfifo failed");

        let browser_script = root.path().join("blocked-browser.sh");
        std::fs::write(
            &browser_script,
            format!("#!/bin/sh\ncat < '{}' >/dev/null\nexit 1\n", gate_fifo.display()),
        )
        .expect("write blocked browser script");
        std::fs::set_permissions(&browser_script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod blocked browser script");

        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let fifo_for_release = gate_fifo.clone();
        let releaser = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            if let Ok(mut writer) = std::fs::OpenOptions::new().write(true).open(&fifo_for_release) {
                use std::io::Write as _;
                let _ = writer.write_all(b"go\n");
            }
        });

        let config = BrowserConfig {
            command: Some(browser_script.to_string_lossy().into_owned()),
            profile_root: Some(root.path().join("profiles")),
            ..BrowserConfig::default()
        };
        let started = Instant::now();
        let mut state =
            BrowserPanelState::start("ui-nonblocking-start", &config, Some("https://example.com".to_string()))
                .expect("start local browser handle");
        let call_elapsed = started.elapsed();

        let starting_immediately = matches!(state.status, BrowserStatus::Starting) && state.loading;
        let not_ended_yet = !state.has_ended();
        let uncommitted_yet = state.committed_url_for_persistence().is_none();

        let _ = release_tx.send(());
        assert!(
            call_elapsed < Duration::from_secs(2),
            "BrowserPanelState::start blocked for {call_elapsed:?}"
        );
        assert!(starting_immediately);
        assert!(not_ended_yet);
        assert!(uncommitted_yet);

        let _ = releaser.join();
        assert!(state.shutdown_with_timeout(Duration::from_secs(5)));
    }
}
