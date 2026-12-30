//! Sync v2 mirrored device panel integration and home publisher helpers.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use horizon_sync_protocol::{
    DeviceAction, DeviceActionKind, DeviceKeyAction, DevicePanelMeta, DevicePointerAction, DeviceRole,
    DeviceScrollAction, DeviceTextAction, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH,
    MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES, sanitize_device_desktop_name,
};

use super::{DeviceEventWaker, DeviceFrameSlot, DeviceInput, DevicePanelState, DeviceSessionBridge, DeviceViewTarget};
use crate::sync::SyncDeviceHandle;

/// Callback forwarding validated [`DeviceAction`] commands into `SyncSubscriber`'s bounded outbox.
pub type SyncDeviceActionSink = Arc<dyn Fn(DeviceAction) -> bool + Send + Sync>;

/// What the person asked for on this device. A direct desktop has one viewer at a time,
/// so a mirror that is only visible must not take the place of another device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DirectView {
    /// The panel has no direct connection of its own.
    #[default]
    Relayed,
    Closed,
    Open,
    /// Open once in place of the device that has the desktop. A later attempt is an ordinary one.
    TakeOver,
    /// The connection was refused or ended. Only a new request opens it again.
    /// The name is that of the device that has the desktop open, if the home gave one.
    Ended(Option<String>),
}

struct SyncDeviceMirrorInner {
    frame_slot: Arc<DeviceFrameSlot>,
    role: DeviceRole,
    meta: Mutex<Option<DevicePanelMeta>>,
    desktop_stream: AtomicBool,
    interactive_enabled: AtomicBool,
    direct_view: Mutex<DirectView>,
    action_sink: Mutex<Option<SyncDeviceActionSink>>,
    dirty: AtomicBool,
}

/// Subscriber-side handle linking a mirrored [`DevicePanelState`] to `SyncSubscriber`
/// for off-UI-thread `DeviceFrame` decoding into [`DeviceFrameSlot`] and gated `DeviceAction` routing.
///
/// Interactive input is disabled by default (`interactive_enabled() == false`) until explicitly
/// enabled by a `Full`-role viewer on a non-`view_only` panel.
#[derive(Clone)]
pub struct SyncDeviceMirrorHandle(Arc<SyncDeviceMirrorInner>);

#[derive(Clone)]
pub(crate) struct WeakDeviceMirrorHandle(Weak<SyncDeviceMirrorInner>);

impl WeakDeviceMirrorHandle {
    pub(crate) fn strong_count(&self) -> usize {
        self.0.strong_count()
    }

    pub(crate) fn matches(&self, handle: &SyncDeviceMirrorHandle) -> bool {
        Weak::ptr_eq(&self.0, &Arc::downgrade(&handle.0))
    }
}

impl fmt::Debug for SyncDeviceMirrorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncDeviceMirrorHandle")
            .field("role", &self.0.role)
            .field("interactive_enabled", &self.interactive_enabled())
            .field("meta", &self.meta())
            .finish()
    }
}

impl SyncDeviceMirrorHandle {
    #[must_use]
    pub fn new(frame_slot: Arc<DeviceFrameSlot>, role: DeviceRole, initial_meta: Option<DevicePanelMeta>) -> Self {
        Self(Arc::new(SyncDeviceMirrorInner {
            frame_slot,
            role,
            meta: Mutex::new(initial_meta),
            desktop_stream: AtomicBool::new(false),
            interactive_enabled: AtomicBool::new(false),
            direct_view: Mutex::default(),
            action_sink: Mutex::new(None),
            dirty: AtomicBool::new(true),
        }))
    }
    pub(crate) fn downgrade(&self) -> WeakDeviceMirrorHandle {
        WeakDeviceMirrorHandle(Arc::downgrade(&self.0))
    }
    pub(crate) fn from_weak(weak: &WeakDeviceMirrorHandle) -> Option<Self> {
        weak.0.upgrade().map(Self)
    }
    #[must_use]
    pub fn role(&self) -> DeviceRole {
        self.0.role
    }
    #[must_use]
    pub fn frame_slot(&self) -> &Arc<DeviceFrameSlot> {
        &self.0.frame_slot
    }
    pub fn set_action_sink(&self, sink: Option<SyncDeviceActionSink>) {
        *self.0.action_sink.lock().unwrap_or_else(PoisonError::into_inner) = sink;
    }
    pub fn set_waker(&self, waker: DeviceEventWaker) {
        self.0.frame_slot.set_waker(waker);
    }
    #[must_use]
    pub fn needs_waker(&self) -> bool {
        self.0.frame_slot.needs_waker()
    }

    /// Bind before publishing the handle to the subscriber worker. Do not wake under its lock.
    pub(crate) fn bind_desktop_stream(&self, meta: DevicePanelMeta) {
        self.0.desktop_stream.store(true, Ordering::Release);
        self.replace_meta(meta, true);
    }

    #[must_use]
    pub fn direct_view(&self) -> DirectView {
        self.0
            .direct_view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn change_direct_view(&self, change: impl FnOnce(DirectView) -> DirectView) {
        let mut view = self.0.direct_view.lock().unwrap_or_else(PoisonError::into_inner);
        *view = change(std::mem::take(&mut *view));
    }

    /// A second registration keeps the choice of the person.
    pub(crate) fn mark_direct(&self) {
        self.change_direct_view(|view| match view {
            DirectView::Relayed => DirectView::Closed,
            other => other,
        });
    }

    /// Ask for the picture of a direct desktop on this device. Has no effect on another panel.
    pub fn open_direct_view(&self) {
        self.change_direct_view(|view| match view {
            DirectView::Relayed => DirectView::Relayed,
            _ => DirectView::Open,
        });
    }

    /// Open the direct desktop here and end the picture on the device that has it.
    pub fn take_over_direct_view(&self) {
        self.change_direct_view(|view| match view {
            DirectView::Relayed => DirectView::Relayed,
            _ => DirectView::TakeOver,
        });
    }

    /// True one time after [`Self::take_over_direct_view`], so a reconnect cannot take the desktop again.
    pub(crate) fn use_take_over(&self) -> bool {
        let mut used = false;
        self.change_direct_view(|view| {
            used = view == DirectView::TakeOver;
            if used { DirectView::Open } else { view }
        });
        used
    }

    /// Give the direct desktop back, so that another device can open it.
    pub fn close_direct_view(&self) {
        self.change_direct_view(|view| match view {
            DirectView::Open | DirectView::TakeOver => DirectView::Closed,
            other => other,
        });
    }

    pub(crate) fn end_direct_view(&self, viewer: Option<&str>) {
        self.change_direct_view(|view| match view {
            DirectView::Open | DirectView::TakeOver => DirectView::Ended(viewer.map(str::to_owned)),
            other => other,
        });
    }

    #[must_use]
    pub fn is_desktop_stream(&self) -> bool {
        self.0.desktop_stream.load(Ordering::Acquire)
    }

    fn replace_meta(&self, mut meta: DevicePanelMeta, reset_interaction: bool) -> bool {
        if self.is_desktop_stream() {
            meta.desktop_control &= meta.connected && !meta.view_only;
            meta.view_only = !meta.desktop_control;
        }
        let mut guard = self.0.meta.lock().unwrap_or_else(PoisonError::into_inner);
        if reset_interaction || meta.view_only {
            self.0.interactive_enabled.store(false, Ordering::Release);
        }
        if guard.as_ref() == Some(&meta) {
            return false;
        }
        *guard = Some(meta);
        self.0.dirty.store(true, Ordering::Release);
        true
    }

    /// The subscriber worker applies board changes and decoded frames in wire order.
    pub fn apply_synced_meta(&self, meta: DevicePanelMeta) {
        let offline = self.is_desktop_stream() && !meta.connected;
        let changed = self.replace_meta(meta, false);
        if offline {
            self.0.frame_slot.clear();
        }
        if changed {
            self.0.frame_slot.notify_waker();
        }
    }

    #[must_use]
    pub fn meta(&self) -> Option<DevicePanelMeta> {
        self.0.meta.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    #[must_use]
    pub fn remote_view_only(&self) -> bool {
        self.meta().is_some_and(|meta| meta.view_only)
    }

    #[must_use]
    pub fn interactive_enabled(&self) -> bool {
        self.0.interactive_enabled.load(Ordering::Acquire)
    }

    /// Toggle interactive input; succeeds only for [`DeviceRole::Full`] when `!remote_view_only()`.
    #[must_use]
    pub fn set_interactive(&self, enabled: bool) -> bool {
        // Serialize an opt-in with a disconnect so a stale click cannot restore the flag.
        let meta = self.0.meta.lock().unwrap_or_else(PoisonError::into_inner);
        let allowed = enabled && self.0.role == DeviceRole::Full && meta.as_ref().is_none_or(|m| !m.view_only);
        self.0.interactive_enabled.store(allowed, Ordering::Release);
        drop(meta);
        allowed
    }

    #[must_use]
    pub fn can_interact(&self) -> bool {
        self.0.role == DeviceRole::Full && !self.remote_view_only() && self.interactive_enabled()
    }

    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.0.dirty.swap(false, Ordering::AcqRel)
    }

    #[must_use]
    pub fn apply_decoded_rgb(&self, width: u32, height: u32, rgb: &[u8]) -> bool {
        if self.is_desktop_stream() {
            let meta = self.0.meta.lock().unwrap_or_else(PoisonError::into_inner);
            if meta.as_ref().is_none_or(|meta| !meta.connected) {
                return false;
            }
        }
        if !self.0.frame_slot.store_rgb(width, height, rgb) {
            return false;
        }
        self.0.dirty.store(true, Ordering::Release);
        true
    }

    #[must_use]
    pub fn send_action(&self, action: DeviceAction) -> bool {
        if !self.can_interact() {
            return false;
        }
        let sink = self
            .0
            .action_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        sink.is_some_and(|send| send(action))
    }

    #[must_use]
    pub fn send_pointer(&self, x: f32, y: f32, button_mask: u8) -> bool {
        let (Some(x), Some(y)) = (clamp_norm(x), clamp_norm(y)) else {
            return false;
        };
        let pointer = DevicePointerAction {
            x,
            y,
            button_mask: u32::from(button_mask),
        };
        self.send_action(DeviceAction {
            action: Some(DeviceActionKind::Pointer(pointer)),
        })
    }

    #[must_use]
    pub fn send_scroll(&self, x: f32, y: f32, delta_x: i32, delta_y: i32) -> bool {
        let (Some(x), Some(y)) = (clamp_norm(x), clamp_norm(y)) else {
            return false;
        };
        let (dx, dy) = (
            delta_x.clamp(-MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_SCROLL_DELTA),
            delta_y.clamp(-MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_SCROLL_DELTA),
        );
        let scroll = DeviceScrollAction {
            x,
            y,
            delta_x: dx,
            delta_y: dy,
        };
        (dx != 0 || dy != 0)
            && self.send_action(DeviceAction {
                action: Some(DeviceActionKind::Scroll(scroll)),
            })
    }

    #[must_use]
    pub fn send_key(&self, keysym: u32, down: bool) -> bool {
        let key = DeviceKeyAction { keysym, down };
        keysym > 0
            && self.send_action(DeviceAction {
                action: Some(DeviceActionKind::Key(key)),
            })
    }

    #[must_use]
    pub fn send_text(&self, text: impl Into<String>) -> bool {
        let text = text.into();
        let valid = !text.is_empty() && text.len() <= MAX_DEVICE_TEXT_BYTES && !text.as_bytes().contains(&0);
        valid
            && self.send_action(DeviceAction {
                action: Some(DeviceActionKind::Text(DeviceTextAction { text })),
            })
    }
}

fn clamp_norm(value: f32) -> Option<f32> {
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

impl DevicePanelState {
    /// Create a local-VNC-less mirrored device panel backed by Sync v2 `DeviceFrame`s.
    #[must_use]
    pub fn synced_mirror(meta: Option<&DevicePanelMeta>, role: DeviceRole) -> (Self, SyncDeviceMirrorHandle) {
        let bridge = Arc::new(DeviceSessionBridge::new());
        let handle = SyncDeviceMirrorHandle::new(Arc::clone(bridge.frame_slot()), role, meta.cloned());
        let input = if role != DeviceRole::Full || meta.is_some_and(|m| m.view_only) {
            DeviceInput::ViewOnly
        } else {
            DeviceInput::Accepted
        };
        let state = Self {
            target: DeviceViewTarget::mirror_placeholder(),
            input,
            identity: None,
            connect_on_start: false,
            ssh_tunnel: None,
            desktop_target: None,
            bridge,
            sync_mirror: Some(handle.clone()),
        };
        (state, handle)
    }

    #[must_use]
    pub fn is_sync_mirror(&self) -> bool {
        self.sync_mirror.is_some()
    }

    #[must_use]
    pub fn sync_mirror(&self) -> Option<&SyncDeviceMirrorHandle> {
        self.sync_mirror.as_ref()
    }

    #[must_use]
    pub fn sync_mirror_role(&self) -> Option<DeviceRole> {
        self.sync_mirror.as_ref().map(SyncDeviceMirrorHandle::role)
    }

    /// Build a compact [`DevicePanelMeta`] snapshot for `NodePublish` without invoking lazy capture.
    #[must_use]
    pub fn sync_device_meta(
        &self,
        framebuffer_size: Option<(u32, u32)>,
        connected: bool,
        desktop_name: Option<&str>,
    ) -> DevicePanelMeta {
        let (fb_w, fb_h) = framebuffer_size
            .filter(|&(w, h)| w > 0 && h > 0)
            .or_else(|| self.bridge.cached_dims())
            .or_else(|| self.bridge.frame_slot().latest_dims())
            .unwrap_or((0, 0));
        self.bridge.set_cached_dims(fb_w, fb_h);
        let clean_name = self
            .display_name(desktop_name)
            .map(sanitize_device_desktop_name)
            .unwrap_or_default();
        DevicePanelMeta {
            framebuffer_width: fb_w.min(MAX_DEVICE_FRAMEBUFFER_WIDTH),
            framebuffer_height: fb_h.min(MAX_DEVICE_FRAMEBUFFER_HEIGHT),
            connected,
            desktop_name: clean_name,
            desktop_control: self.is_shared_desktop() && connected && self.input == DeviceInput::Accepted,
            view_only: self.input == DeviceInput::ViewOnly || (self.is_shared_desktop() && !connected),
        }
    }

    /// Build an off-UI-thread [`SyncDeviceHandle`] for `SyncPublisher`.
    #[must_use]
    pub fn sync_handle(&self) -> SyncDeviceHandle {
        SyncDeviceHandle::new(Arc::clone(&self.bridge), self.input == DeviceInput::ViewOnly)
    }
}
