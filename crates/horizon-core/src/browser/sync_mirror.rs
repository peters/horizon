//! Sync v2 mirrored browser panel integration and local browser publisher hooks.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use browserctl_core::{BackendAvailability, BackendCapabilities, BackendKind, BrowserCommand, BrowserEventWaker};
use horizon_sync_protocol::{
    BrowserActionKind, BrowserEngine, BrowserHandoff, BrowserHostRef, BrowserPanelMeta, BrowserViewportControl,
    DeviceRole,
};

use super::{BrowserDrainOutput, BrowserPanelState, BrowserStatus, DEFAULT_VIEWPORT};
use crate::sync::{
    AwayBrowserPicture, HomePageSize, SyncBrowserHandle, SyncBrowserMirrorHandle, browser_action_to_commands,
};

/// Map a local [`BackendKind`] to the Sync v2 [`BrowserEngine`] wire enum.
#[must_use]
pub const fn sync_browser_engine_from_backend(backend: BackendKind) -> BrowserEngine {
    match backend {
        BackendKind::ChromiumCdp => BrowserEngine::Chromium,
        BackendKind::FirefoxBidi => BrowserEngine::Firefox,
        BackendKind::SafariWebDriver => BrowserEngine::Unspecified,
    }
}

/// Map a Sync v2 [`BrowserEngine`] wire value to a local [`BackendKind`].
#[must_use]
pub fn backend_from_sync_browser_engine(raw: i32) -> Option<BackendKind> {
    match BrowserEngine::try_from(raw) {
        Ok(BrowserEngine::Chromium) => Some(BackendKind::ChromiumCdp),
        Ok(BrowserEngine::Firefox) => Some(BackendKind::FirefoxBidi),
        Ok(BrowserEngine::Unspecified) | Err(_) => None,
    }
}

/// Return the Sync v2 [`BrowserEngine`] wire values whose backend availability check
/// passes on this home, reusing [`BackendKind::availability`].
#[must_use]
pub fn available_sync_browser_engines() -> Vec<i32> {
    [BackendKind::ChromiumCdp, BackendKind::FirefoxBidi]
        .into_iter()
        .filter(|backend| matches!(backend.availability(), BackendAvailability::Available))
        .map(|backend| sync_browser_engine_from_backend(backend) as i32)
        .collect()
}

/// What the home of a mirrored browser panel lets an away device do with the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorEngineOffer {
    /// The home published no engine for this panel, so it has no engine choice.
    NotPublished,
    /// The page belongs to a browser host. The profile of that host fixes its engine.
    FixedByBrowserHost,
    /// The home published the engine in use and the engines that it can start.
    Engines {
        current: BackendKind,
        chromium: bool,
        firefox: bool,
    },
}

impl MirrorEngineOffer {
    /// The engines that an away device can name in a `SetBrowserEngineAction`.
    pub const SWITCHABLE: [BackendKind; 2] = [BackendKind::ChromiumCdp, BackendKind::FirefoxBidi];

    #[must_use]
    pub fn from_meta(meta: Option<&BrowserPanelMeta>) -> Self {
        let Some(meta) = meta else {
            return Self::NotPublished;
        };
        let Some(current) = backend_from_sync_browser_engine(meta.engine) else {
            return Self::NotPublished;
        };
        if meta.browser_host_ref.is_some() {
            return Self::FixedByBrowserHost;
        }
        let lists = |backend| {
            meta.available_engines
                .iter()
                .any(|&raw| backend_from_sync_browser_engine(raw) == Some(backend))
        };
        let (chromium, firefox) = (lists(BackendKind::ChromiumCdp), lists(BackendKind::FirefoxBidi));
        if !chromium && !firefox {
            return Self::NotPublished;
        }
        Self::Engines {
            current,
            chromium,
            firefox,
        }
    }

    /// The engine in use on the home, when the home published it.
    #[must_use]
    pub const fn current(self) -> Option<BackendKind> {
        match self {
            Self::Engines { current, .. } => Some(current),
            Self::NotPublished | Self::FixedByBrowserHost => None,
        }
    }

    /// Whether the home can start `backend` for this panel.
    #[must_use]
    pub const fn lists(self, backend: BackendKind) -> bool {
        match (self, backend) {
            (Self::Engines { chromium, .. }, BackendKind::ChromiumCdp) => chromium,
            (Self::Engines { firefox, .. }, BackendKind::FirefoxBidi) => firefox,
            _ => false,
        }
    }

    /// Whether the home lists an engine other than the engine in use.
    #[must_use]
    pub fn has_alternative(self) -> bool {
        self.current().is_some_and(|current| {
            Self::SWITCHABLE
                .into_iter()
                .any(|backend| backend != current && self.lists(backend))
        })
    }
}

pub(super) struct SyncPublisherBridge {
    frame_slot: Arc<Mutex<Arc<browserctl_core::FrameSlot>>>,
    live: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<BrowserEventWaker>>>,
    action_tx: Sender<horizon_sync_protocol::BrowserAction>,
    action_rx: Receiver<horizon_sync_protocol::BrowserAction>,
    /// The viewport that an away device asked for last. The home has no window
    /// that sends it again, so a replacement session must start with it.
    away_viewport: Cell<Option<(u32, u32)>>,
}

impl SyncPublisherBridge {
    pub(super) fn new(frame_slot: Arc<browserctl_core::FrameSlot>, live: bool) -> Self {
        let (action_tx, action_rx) = channel();
        Self {
            frame_slot: Arc::new(Mutex::new(frame_slot)),
            live: Arc::new(AtomicBool::new(live)),
            waker: Arc::new(Mutex::new(None)),
            action_tx,
            action_rx,
            away_viewport: Cell::new(None),
        }
    }

    pub(super) fn replace_frame_slot(&self, frame_slot: Arc<browserctl_core::FrameSlot>) {
        *self.frame_slot.lock().unwrap_or_else(PoisonError::into_inner) = frame_slot;
    }

    pub(super) fn set_waker(&self, waker: BrowserEventWaker) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    pub(super) fn needs_waker(&self) -> bool {
        self.waker.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }
}

impl Drop for SyncPublisherBridge {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}

const READ_ONLY_MIRROR_STATUS: &str = "Read-only synced browser mirror (view & approve role)";

impl BrowserPanelState {
    /// Create a local-browser-less mirrored browser panel backed by Sync v2 `BrowserFrame`s.
    #[must_use]
    pub fn synced_mirror(
        panel_local_id: impl Into<String>,
        meta: Option<&BrowserPanelMeta>,
        role: DeviceRole,
    ) -> (Self, SyncBrowserMirrorHandle) {
        let mut state = Self::inert();
        state.panel_local_id = panel_local_id.into();
        state.status = BrowserStatus::Ready;
        if let Some(m) = meta {
            state.apply_sync_browser_meta(m);
        }
        if role == DeviceRole::ViewAndApprove {
            state.remote_status = Some(READ_ONLY_MIRROR_STATUS.into());
        }
        let handle = SyncBrowserMirrorHandle::new(Arc::clone(&state.frame_slot), role, meta.cloned());
        state.sync_mirror = Some(handle.clone());
        (state, handle)
    }

    #[must_use]
    pub fn is_sync_mirror(&self) -> bool {
        self.sync_mirror.is_some()
    }

    #[must_use]
    pub fn sync_mirror(&self) -> Option<&SyncBrowserMirrorHandle> {
        self.sync_mirror.as_ref()
    }

    /// Whether this panel's sync home is reachable (always `true` for non-mirror panels).
    #[must_use]
    pub fn is_sync_mirror_online(&self) -> bool {
        self.sync_mirror
            .as_ref()
            .is_none_or(SyncBrowserMirrorHandle::is_home_online)
    }

    /// Whether this published browser panel needs a waker for inbound remote `BrowserAction`s.
    #[must_use]
    pub fn needs_sync_publisher_waker(&self) -> bool {
        self.sync_publisher
            .as_ref()
            .is_some_and(SyncPublisherBridge::needs_waker)
    }

    /// Install a waker invoked when an away device enqueues a `BrowserAction` for this panel.
    pub fn set_sync_publisher_waker(&self, waker: BrowserEventWaker) {
        if let Some(bridge) = &self.sync_publisher {
            bridge.set_waker(waker);
        }
    }

    #[must_use]
    pub fn sync_mirror_role(&self) -> Option<DeviceRole> {
        self.sync_mirror.as_ref().map(SyncBrowserMirrorHandle::role)
    }

    /// The engine choice that the home offers for this mirrored panel. `None` on a
    /// panel that is not a mirror.
    #[must_use]
    pub fn sync_mirror_engine_offer(&self) -> Option<MirrorEngineOffer> {
        self.sync_mirror
            .as_ref()
            .map(|handle| handle.with_meta(MirrorEngineOffer::from_meta))
    }

    /// The page size that the home published for this mirrored panel. `None` on
    /// a panel that is not a mirror.
    #[must_use]
    pub fn sync_mirror_home_page_size(&self) -> Option<HomePageSize> {
        self.sync_mirror.as_ref().map(|handle| {
            let mut home = handle.with_meta(HomePageSize::from_meta);
            home.run_id = handle.home_run_id();
            home
        })
    }

    /// The picture format that this mirrored panel receives now. `None` on a
    /// panel that is not a mirror, not watched yet, or not connected.
    #[must_use]
    pub fn sync_mirror_picture(&self) -> Option<AwayBrowserPicture> {
        self.sync_mirror.as_ref().and_then(SyncBrowserMirrorHandle::picture)
    }

    /// Build a compact [`BrowserPanelMeta`] snapshot for `NodePublish`.
    #[must_use]
    pub fn sync_browser_meta(&self) -> BrowserPanelMeta {
        self.sync_browser_meta_with_available(&available_sync_browser_engines())
    }

    /// Build a compact [`BrowserPanelMeta`] snapshot for `NodePublish` using a
    /// precomputed list of available engines to avoid repeated availability checks.
    #[must_use]
    pub fn sync_browser_meta_with_available(&self, available_engines: &[i32]) -> BrowserPanelMeta {
        let (viewport_width, viewport_height) = self.sync_viewport_size();
        BrowserPanelMeta {
            url: self.display_url().to_string(),
            page_title: self.title.clone(),
            loading: self.loading,
            viewport_width,
            viewport_height,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: self.remote_host_ref(),
            engine: sync_browser_engine_from_backend(self.backend()) as i32,
            available_engines: available_engines.to_vec(),
            viewport_control: self.sync_viewport_control() as i32,
            handoff: self.sync_handoff(),
        }
    }

    /// Only the home driver can originate a request. A mirror never republishes one.
    #[must_use]
    pub fn sync_handoff(&self) -> Option<BrowserHandoff> {
        (self.handoff.token != 0
            && self.status.is_alive()
            && !self.is_sync_mirror()
            && !self.is_remote()
            && !self.is_remote_host())
        .then_some(BrowserHandoff {
            token: self.handoff.token,
            failed: self.handoff_error.is_some(),
        })
    }

    /// What a resize from an away device does on this home. It changes nothing
    /// when the session has a fixed viewport or `browser_resize` holds a size here.
    #[must_use]
    pub fn sync_viewport_control(&self) -> BrowserViewportControl {
        let fixed = !self.backend_capabilities().viewport
            || (!self.is_remote_host() && self.frame_slot.has_explicit_viewport());
        if fixed {
            BrowserViewportControl::Fixed
        } else {
            BrowserViewportControl::Resizable
        }
    }

    /// The published viewport: the size of the newest frame of the page. A
    /// session that has no frame yet, for example during an engine switch,
    /// publishes the size that an away device set, because it starts with it.
    #[must_use]
    pub fn sync_viewport_size(&self) -> (u32, u32) {
        self.frame_slot
            .latest()
            .map(|frame| (frame.width, frame.height))
            .or_else(|| self.away_viewport())
            .unwrap_or((0, 0))
    }

    fn away_viewport(&self) -> Option<(u32, u32)> {
        self.sync_publisher
            .as_ref()
            .and_then(|bridge| bridge.away_viewport.get())
    }

    /// Non-secret remote `browser-host` hint when this panel is backed by a `remote_host` channel.
    #[must_use]
    pub fn remote_host_ref(&self) -> Option<BrowserHostRef> {
        let ssh_target = self.remote_host_target()?.to_string();
        let profile = self.remote_host_profile().unwrap_or_default().to_string();
        Some(BrowserHostRef {
            ssh_target,
            profile,
            page_id: self.panel_local_id.clone(),
        })
    }

    /// Build an off-UI-thread [`SyncBrowserHandle`] for `SyncPublisher`.
    pub fn sync_handle(&mut self) -> SyncBrowserHandle {
        let alive = self.status.is_alive();
        let initial_slot = Arc::clone(&self.frame_slot);
        let bridge = self
            .sync_publisher
            .get_or_insert_with(|| SyncPublisherBridge::new(initial_slot, alive));
        bridge.live.store(alive, Ordering::Release);
        let live_flag = Arc::clone(&bridge.live);
        let waker_slot = Arc::clone(&bridge.waker);
        let tx = bridge.action_tx.clone();
        let slot = Arc::clone(&bridge.frame_slot);
        let is_live = Arc::new(move || live_flag.load(Ordering::Acquire));
        let action_sink = Arc::new(move |action| {
            let sent = tx.send(action).is_ok();
            if sent && let Some(cb) = waker_slot.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                cb();
            }
            sent
        });
        SyncBrowserHandle::new_shared(slot, is_live, action_sink)
    }

    pub(super) fn sync_mirror_capabilities() -> BackendCapabilities {
        BackendCapabilities::remote_session()
    }

    pub(super) fn try_send_sync_mirror(&self, command: &BrowserCommand) -> bool {
        self.sync_mirror.as_ref().is_some_and(|h| h.dispatch_command(command))
    }

    pub(super) fn needs_sync_mirror_waker(&self) -> bool {
        self.sync_mirror
            .as_ref()
            .is_some_and(SyncBrowserMirrorHandle::needs_waker)
    }

    pub(super) fn set_sync_mirror_waker(&self, waker: BrowserEventWaker) {
        if let Some(h) = &self.sync_mirror {
            h.set_waker(waker);
        }
    }

    pub(super) fn drain_sync_mirror(&mut self) -> BrowserDrainOutput {
        let Some(handle) = self.sync_mirror.clone() else {
            return BrowserDrainOutput::default();
        };
        let dirty = handle.take_dirty();
        if handle.role() == DeviceRole::ViewAndApprove {
            if self.remote_status.is_none() {
                self.remote_status = Some(READ_ONLY_MIRROR_STATUS.into());
            }
        } else if self.remote_status.as_deref() == Some(READ_ONLY_MIRROR_STATUS) {
            self.remote_status = None;
        }
        let mut url_changed = false;
        if let Some(meta) = handle.meta() {
            let prev_url = self.url.clone();
            self.apply_sync_browser_meta(&meta);
            url_changed = prev_url != self.url;
        }
        BrowserDrainOutput {
            had_output: dirty || url_changed,
            url_changed,
            config_changed: false,
        }
    }

    pub(super) fn drain_sync_publisher_actions(&mut self) -> bool {
        let Some(bridge) = &self.sync_publisher else {
            return false;
        };
        bridge.live.store(self.status.is_alive(), Ordering::Release);
        let viewport = self.sync_input_viewport();
        let mut dispatched = false;
        while let Some(action) = self.sync_publisher.as_ref().and_then(|b| b.action_rx.try_recv().ok()) {
            if let Some(BrowserActionKind::HandBack(token)) = action.action {
                if self.sync_handoff().is_some_and(|request| request.token == token) {
                    self.hand_back();
                    dispatched = true;
                }
                continue;
            }
            for cmd in browser_action_to_commands(&action, viewport) {
                // Keep the size also when no session accepts it now: an engine
                // switch can be in progress, and its session reads the size.
                if let BrowserCommand::SetViewport { width, height } = &cmd
                    && let Some(bridge) = &self.sync_publisher
                {
                    bridge.away_viewport.set(Some((*width, *height)));
                }
                let _ = self.try_send(cmd);
                dispatched = true;
            }
        }
        dispatched
    }

    /// The viewport that a session of this panel starts with. A session that
    /// replaces another one, for example after an engine switch, keeps the size
    /// that an away device set. A panel with no such size uses the default.
    pub(super) fn launch_viewport(&self) -> (u32, u32) {
        self.away_viewport().unwrap_or(DEFAULT_VIEWPORT)
    }

    /// Root-page scroll geometry for the host scrollbar overlay, preferring the
    /// synced overlay on mirrored panels and the local browser slot otherwise.
    #[must_use]
    pub fn page_scroll_state(&self) -> Option<browserctl_core::PageScrollState> {
        self.sync_mirror
            .as_ref()
            .and_then(SyncBrowserMirrorHandle::page_scroll_state)
            .or_else(|| self.frame_slot.page_scroll_state())
    }

    /// CSS viewport dimensions used to translate normalized remote pointer and
    /// wheel coordinates into browser coordinates. Prefers the browser's
    /// sampled CSS viewport so HiDPI/zoomed screenshots never push `WebDriver`
    /// wheel or pointer actions out of viewport bounds.
    fn sync_input_viewport(&self) -> (u32, u32) {
        resolve_sync_input_viewport(
            self.page_scroll_state(),
            self.frame_slot.viewport_override(),
            self.frame_slot.latest().map(|f| (f.width, f.height)),
            self.launch_viewport(),
        )
    }

    fn apply_sync_browser_meta(&mut self, meta: &BrowserPanelMeta) {
        if !meta.url.is_empty() {
            self.url = Some(meta.url.clone());
            self.pending_user_navigation = None;
        }
        self.title.clone_from(&meta.page_title);
        self.loading = meta.loading;
        let token = meta.handoff.as_ref().map_or(0, |request| request.token);
        let failed = token != 0 && meta.handoff.as_ref().is_some_and(|request| request.failed);
        if self.handoff.token != token || self.handoff.home_failed != failed {
            self.handoff.token = token;
            self.handoff.home_failed = failed;
            self.handoff_reason = (token != 0).then(String::new);
            self.handoff_error = failed.then(|| "The home could not save the hand-back. Try again.".into());
        }
        if let Some(backend) = backend_from_sync_browser_engine(meta.engine) {
            self.config.backend = backend;
        }
    }
}

fn resolve_sync_input_viewport(
    page_scroll: Option<browserctl_core::PageScrollState>,
    viewport_override: Option<[u32; 2]>,
    latest_frame: Option<(u32, u32)>,
    launch_viewport: (u32, u32),
) -> (u32, u32) {
    if let Some(scroll) = page_scroll.filter(|s| s.is_valid()) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = (scroll.viewport_width.round() as u32).max(1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let h = (scroll.viewport_height.round() as u32).max(1);
        return (w, h);
    }
    if let Some([w, h]) = viewport_override.filter(|[w, h]| *w > 0 && *h > 0) {
        return (w, h);
    }
    latest_frame
        .filter(|(w, h)| *w > 0 && *h > 0)
        .unwrap_or(launch_viewport)
}

#[cfg(test)]
mod tests {
    use browserctl_core::{BackendKind, DEFAULT_VIEWPORT};
    use horizon_sync_protocol::{
        BrowserAction, BrowserActionKind, BrowserEngine, BrowserHostRef, BrowserPanelMeta, BrowserViewportControl,
        BrowserViewportResize, DeviceRole, MIN_BROWSER_VIEWPORT_WIDTH,
    };

    use super::MirrorEngineOffer;
    use crate::browser::BrowserPanelState;
    use crate::sync::HomePageControl;

    fn meta(engine: BrowserEngine, available: &[BrowserEngine]) -> BrowserPanelMeta {
        BrowserPanelMeta {
            engine: engine as i32,
            available_engines: available.iter().map(|&engine| engine as i32).collect(),
            ..BrowserPanelMeta::default()
        }
    }

    #[test]
    fn a_home_that_publishes_no_engine_offers_no_engine_choice() {
        assert_eq!(MirrorEngineOffer::from_meta(None), MirrorEngineOffer::NotPublished);
        let old_home = meta(BrowserEngine::Unspecified, &[]);
        assert_eq!(
            MirrorEngineOffer::from_meta(Some(&old_home)),
            MirrorEngineOffer::NotPublished
        );
        let no_list = meta(BrowserEngine::Chromium, &[]);
        let offer = MirrorEngineOffer::from_meta(Some(&no_list));
        assert_eq!(offer, MirrorEngineOffer::NotPublished);
        assert_eq!(offer.current(), None);
        assert!(!offer.has_alternative());
    }

    #[test]
    fn the_offer_lists_only_the_engines_that_the_home_published() {
        let both = meta(
            BrowserEngine::Firefox,
            &[BrowserEngine::Chromium, BrowserEngine::Firefox],
        );
        let offer = MirrorEngineOffer::from_meta(Some(&both));
        assert_eq!(offer.current(), Some(BackendKind::FirefoxBidi));
        assert!(offer.lists(BackendKind::ChromiumCdp) && offer.lists(BackendKind::FirefoxBidi));
        assert!(!offer.lists(BackendKind::SafariWebDriver));
        assert!(offer.has_alternative());

        let one = meta(BrowserEngine::Chromium, &[BrowserEngine::Chromium]);
        let offer = MirrorEngineOffer::from_meta(Some(&one));
        assert_eq!(offer.current(), Some(BackendKind::ChromiumCdp));
        assert!(!offer.lists(BackendKind::FirefoxBidi));
        assert!(!offer.has_alternative());

        let mut unknown = meta(BrowserEngine::Chromium, &[BrowserEngine::Chromium]);
        unknown.available_engines.push(99);
        assert_eq!(
            MirrorEngineOffer::from_meta(Some(&unknown)),
            MirrorEngineOffer::from_meta(Some(&one)),
            "an engine value that this build does not know is not offered"
        );
    }

    #[test]
    fn a_page_of_a_browser_host_keeps_its_engine() {
        let mut hosted = meta(
            BrowserEngine::Chromium,
            &[BrowserEngine::Chromium, BrowserEngine::Firefox],
        );
        hosted.browser_host_ref = Some(BrowserHostRef {
            ssh_target: "browser-vm".into(),
            profile: String::new(),
            page_id: "page-1".into(),
        });
        let offer = MirrorEngineOffer::from_meta(Some(&hosted));
        assert_eq!(offer, MirrorEngineOffer::FixedByBrowserHost);
        assert!(!offer.has_alternative());
    }

    #[test]
    fn a_home_publishes_whether_a_resize_changes_the_page() {
        let local = BrowserPanelState::inert();
        assert_eq!(
            local.sync_browser_meta_with_available(&[]).viewport_control,
            BrowserViewportControl::Resizable as i32,
            "a local page follows a resize"
        );
        let (mirror, _handle) = BrowserPanelState::synced_mirror("mirror-1", None, DeviceRole::Full);
        assert_eq!(
            mirror.sync_browser_meta_with_available(&[]).viewport_control,
            BrowserViewportControl::Fixed as i32,
            "a session without a viewport of its own keeps its size"
        );
    }

    #[test]
    fn a_mirrored_panel_reads_the_home_page_size_from_the_latest_meta() {
        assert_eq!(BrowserPanelState::inert().sync_mirror_home_page_size(), None);
        let (panel, handle) = BrowserPanelState::synced_mirror("mirror-1", None, DeviceRole::Full);
        assert_eq!(panel.sync_mirror_home_page_size().and_then(|home| home.size), None);
        handle.apply_meta(BrowserPanelMeta {
            viewport_width: 390,
            viewport_height: 844,
            viewport_control: BrowserViewportControl::Resizable as i32,
            ..BrowserPanelMeta::default()
        });
        let home = panel.sync_mirror_home_page_size().expect("a mirrored panel has a home");
        assert_eq!(
            (home.size, home.control),
            (Some((390, 844)), HomePageControl::Resizable)
        );
    }

    #[test]
    fn a_mirrored_panel_reads_the_offer_from_the_latest_meta_and_a_local_panel_has_none() {
        assert_eq!(BrowserPanelState::inert().sync_mirror_engine_offer(), None);

        let first = meta(BrowserEngine::Chromium, &[BrowserEngine::Chromium]);
        let (panel, handle) = BrowserPanelState::synced_mirror("mirror-1", Some(&first), DeviceRole::Full);
        assert_eq!(
            panel.sync_mirror_engine_offer().and_then(MirrorEngineOffer::current),
            Some(BackendKind::ChromiumCdp)
        );
        handle.apply_meta(meta(
            BrowserEngine::Firefox,
            &[BrowserEngine::Chromium, BrowserEngine::Firefox],
        ));
        let offer = panel.sync_mirror_engine_offer().expect("a mirrored panel has an offer");
        assert_eq!(offer.current(), Some(BackendKind::FirefoxBidi));
        assert!(offer.has_alternative());
    }

    fn resize(width: u32, height: u32) -> BrowserAction {
        BrowserAction {
            action: Some(BrowserActionKind::Resize(BrowserViewportResize { width, height })),
        }
    }

    #[test]
    fn a_replacement_session_starts_with_the_viewport_that_an_away_device_set() {
        let mut panel = BrowserPanelState::inert();
        assert_eq!(panel.launch_viewport(), DEFAULT_VIEWPORT);

        // The panel has no session here, as during an engine switch: the
        // command has no receiver, and the size must stay for the next session.
        let handle = panel.sync_handle();
        assert_eq!(panel.launch_viewport(), DEFAULT_VIEWPORT);
        assert_eq!(
            panel.sync_viewport_size(),
            (0, 0),
            "no frame and no size from an away device"
        );
        assert!(handle.dispatch_action(&resize(440, 754)));
        assert!(panel.drain_sync_publisher_actions());
        assert_eq!(panel.launch_viewport(), (440, 754));
        assert_eq!(
            panel.sync_viewport_size(),
            (440, 754),
            "with no frame, the published size is the size that the next session starts with"
        );
        let _ = panel.frame_slot.store_rgb(64, 48, vec![0; 64 * 48 * 3]);
        assert_eq!(panel.sync_viewport_size(), (64, 48), "a frame gives the published size");
        panel.frame_slot.clear();

        assert!(handle.dispatch_action(&BrowserAction {
            action: Some(BrowserActionKind::Reload(true)),
        }));
        assert!(panel.drain_sync_publisher_actions());
        assert_eq!(panel.launch_viewport(), (440, 754), "other actions keep the size");

        assert!(handle.dispatch_action(&resize(1, 800)));
        assert!(panel.drain_sync_publisher_actions());
        assert_eq!(
            panel.launch_viewport(),
            (MIN_BROWSER_VIEWPORT_WIDTH, 800),
            "the stored size has the limits of the protocol"
        );
    }

    #[test]
    fn sync_input_viewport_prefers_css_scroll_viewport_over_raw_frame_pixels() {
        let valid_scroll = browserctl_core::PageScrollState {
            scroll_x: 0.0,
            scroll_y: 0.0,
            viewport_width: 640.0,
            viewport_height: 360.0,
            client_width: 628.0,
            client_height: 360.0,
            content_width: 628.0,
            content_height: 2_000.0,
        };
        assert_eq!(
            super::resolve_sync_input_viewport(None, None, Some((1_280, 720)), (1_024, 768)),
            (1_280, 720)
        );
        assert_eq!(
            super::resolve_sync_input_viewport(None, Some([800, 600]), Some((1_280, 720)), (1_024, 768)),
            (800, 600)
        );
        assert_eq!(
            super::resolve_sync_input_viewport(Some(valid_scroll), Some([800, 600]), Some((1_280, 720)), (1_024, 768)),
            (640, 360)
        );

        // Mirrored panels expose synced scroll overlays through BrowserPanelState::page_scroll_state().
        let (panel, handle) = BrowserPanelState::synced_mirror("mirror-scroll", None, DeviceRole::Full);
        assert!(panel.page_scroll_state().is_none());
        handle.apply_scroll_overlay(Some(&horizon_sync_protocol::BrowserScrollOverlay {
            scroll_x: 0.0,
            scroll_y: 120.0,
            viewport_width: 640.0,
            viewport_height: 360.0,
            client_width: 628.0,
            client_height: 360.0,
            content_width: 628.0,
            content_height: 2_000.0,
        }));
        assert_eq!(panel.sync_input_viewport(), (640, 360));
    }
}
