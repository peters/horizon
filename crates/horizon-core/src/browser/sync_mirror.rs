//! Sync v2 mirrored browser panel integration and local browser publisher hooks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use browserctl_core::{BackendAvailability, BackendCapabilities, BackendKind, BrowserCommand, BrowserEventWaker};
use horizon_sync_protocol::{BrowserEngine, BrowserHostRef, BrowserPanelMeta, DeviceRole};

use super::{BrowserDrainOutput, BrowserPanelState, BrowserStatus};
use crate::sync::{SyncBrowserHandle, SyncBrowserMirrorHandle, browser_action_to_commands};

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

pub(super) struct SyncPublisherBridge {
    live: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<BrowserEventWaker>>>,
    action_tx: Sender<horizon_sync_protocol::BrowserAction>,
    action_rx: Receiver<horizon_sync_protocol::BrowserAction>,
}

impl SyncPublisherBridge {
    pub(super) fn new(live: bool) -> Self {
        let (action_tx, action_rx) = channel();
        Self {
            live: Arc::new(AtomicBool::new(live)),
            waker: Arc::new(Mutex::new(None)),
            action_tx,
            action_rx,
        }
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
            state.remote_status = Some("Read-only synced browser mirror (view & approve role)".into());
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
    pub fn sync_mirror_role(&self) -> Option<DeviceRole> {
        self.sync_mirror.as_ref().map(SyncBrowserMirrorHandle::role)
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
        let (viewport_width, viewport_height) = self.frame_slot.latest().map_or((0, 0), |f| (f.width, f.height));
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
        }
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
        let bridge = self
            .sync_publisher
            .get_or_insert_with(|| SyncPublisherBridge::new(alive));
        bridge.live.store(alive, Ordering::Release);
        let live_flag = Arc::clone(&bridge.live);
        let waker_slot = Arc::clone(&bridge.waker);
        let tx = bridge.action_tx.clone();
        let slot = Arc::clone(&self.frame_slot);
        let is_live = Arc::new(move || live_flag.load(Ordering::Acquire));
        let action_sink = Arc::new(move |action| {
            let sent = tx.send(action).is_ok();
            if sent && let Some(cb) = waker_slot.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                cb();
            }
            sent
        });
        SyncBrowserHandle::new(slot, is_live, action_sink)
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

    pub(super) fn drain_sync_publisher_actions(&self) -> bool {
        let Some(bridge) = &self.sync_publisher else {
            return false;
        };
        bridge.live.store(self.status.is_alive(), Ordering::Release);
        let viewport = self
            .frame_slot
            .latest()
            .filter(|f| f.width > 0 && f.height > 0)
            .map_or((1_280, 720), |f| (f.width, f.height));
        let mut dispatched = false;
        while let Ok(action) = bridge.action_rx.try_recv() {
            for cmd in browser_action_to_commands(&action, viewport) {
                let _ = self.try_send(cmd);
                dispatched = true;
            }
        }
        dispatched
    }

    fn apply_sync_browser_meta(&mut self, meta: &BrowserPanelMeta) {
        if !meta.url.is_empty() {
            self.url = Some(meta.url.clone());
            self.pending_user_navigation = None;
        }
        self.title.clone_from(&meta.page_title);
        self.loading = meta.loading;
        if let Some(backend) = backend_from_sync_browser_engine(meta.engine) {
            self.config.backend = backend;
        }
    }
}
