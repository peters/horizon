//! A local, demand-driven desktop source for the existing Sync device publisher.

use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use horizon_desktop::{Frame, Stream};

use super::DeviceSessionBridge;
use crate::sync::{SyncDeviceHandle, SyncDevicePanelMeta, SyncPanelRegistration};

/// Owns one read-only capture. A retained panel handle cannot keep capture running.
pub struct DesktopSource {
    publisher: Arc<Publisher>,
}

#[derive(Default)]
struct Publisher {
    bridge: Arc<DeviceSessionBridge>,
    state: Mutex<State>,
}

#[derive(Default)]
enum State {
    #[default]
    Starting,
    Ready(Box<dyn Fn(u32) + Send>),
    Stopped(Option<String>),
}

impl DesktopSource {
    /// Prepare one explicitly selected Wayland output. Only watcher demand starts capture.
    ///
    /// # Errors
    /// Returns an error if the capture worker cannot start. See [`Self::error`] for later failures.
    pub fn wayland(output_name: String) -> io::Result<Self> {
        let publisher = Arc::<Publisher>::default();
        let frames = Arc::downgrade(&publisher);
        let failures = frames.clone();
        let stream = Stream::wayland(
            output_name,
            move |frame, lease| {
                if let Some(publisher) = frames.upgrade() {
                    publisher.publish_if(frame, || lease.is_current());
                }
            },
            move |error| {
                if let Some(publisher) = failures.upgrade() {
                    publisher.stop(Some(error));
                }
            },
        )?;
        Ok(Self::attach(publisher, move |fps| stream.set_rate(fps)))
    }

    fn attach(publisher: Arc<Publisher>, set_rate: impl Fn(u32) + Send + 'static) -> Self {
        let mut state = publisher.state.lock().unwrap_or_else(PoisonError::into_inner);
        // The worker can report a startup failure before its constructor returns.
        if matches!(*state, State::Starting) {
            *state = State::Ready(Box::new(set_rate));
            let weak = Arc::downgrade(&publisher);
            publisher.bridge.set_sync_rate_listener(Some(Arc::new(move |fps| {
                if let Some(publisher) = weak.upgrade() {
                    publisher.update_rate(fps);
                }
            })));
        }
        drop(state);
        Self { publisher }
    }

    /// The bridge has no input dispatcher, even for a viewer with full access.
    #[must_use]
    pub fn handle(&self) -> SyncDeviceHandle {
        SyncDeviceHandle::new(Arc::clone(&self.publisher.bridge), true)
    }

    /// Build a catalog snapshot with a public panel title. Republish on failure and remove on drop.
    #[must_use]
    pub fn registration(&self, id: &str, workspace: &str, title: &str) -> SyncPanelRegistration {
        let state = self.publisher.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (width, height) = self.publisher.bridge.frame_slot().latest_dims().unwrap_or_default();
        let meta = SyncDevicePanelMeta {
            framebuffer_width: width,
            framebuffer_height: height,
            // A watcher can request the first frame while the worker is idle.
            connected: matches!(*state, State::Ready(_)),
            desktop_name: String::new(),
            desktop_control: false,
            view_only: true,
        };
        SyncPanelRegistration::new_device(id, workspace, title, meta, self.handle())
    }

    /// The first terminal worker failure, for local diagnostics only.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        match &*self.publisher.state.lock().unwrap_or_else(PoisonError::into_inner) {
            State::Stopped(error) => error.clone(),
            State::Starting | State::Ready(_) => None,
        }
    }
}

impl Drop for DesktopSource {
    fn drop(&mut self) {
        self.publisher.stop(None);
    }
}

impl Publisher {
    fn update_rate(&self, announced: u32) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State::Ready(set_rate) = &*state else {
            return;
        };
        // Rate callbacks can overlap. Honor every pause, then reconcile with current demand.
        let current = self.bridge.sync_demanded_fps();
        if announced == 0 || current == 0 {
            set_rate(0);
            self.bridge.frame_slot().clear();
            self.bridge.cached_dims_slot().store(0, Ordering::Release);
        }
        if current > 0 {
            set_rate(current);
        }
    }

    #[cfg(test)]
    fn publish(&self, frame: Frame) {
        self.publish_if(frame, || true);
    }

    fn publish_if(&self, frame: Frame, current: impl FnOnce() -> bool) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, State::Ready(_))
            || self.bridge.sync_demanded_fps() == 0
            || !current()
            || !self
                .bridge
                .frame_slot()
                .store_rgba(frame.width, frame.height, frame.rgba)
        {
            return;
        }
        self.bridge.set_cached_dims(frame.width, frame.height);
        drop(state);
        self.bridge.notify_live_frame();
    }

    fn stop(&self, error: Option<String>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, State::Stopped(_)) {
            return;
        }
        if let State::Ready(set_rate) = &*state {
            set_rate(0);
        }
        *state = State::Stopped(error);
        self.bridge.frame_slot().clear();
        self.bridge.detach_live_source();
        self.bridge.set_sync_wake(None);
    }
}

#[cfg(test)]
mod tests {
    mod relay;

    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use horizon_desktop::Frame;
    use horizon_sync_protocol::{DeviceAction, InputOutcome};

    use super::{DesktopSource, Publisher};
    use crate::DeviceInputCommand;
    use crate::sync::{SyncDeviceHandle, SyncDevicePanelMeta, dispatch_device_action};

    fn source_with_rate() -> (DesktopSource, Arc<AtomicU32>) {
        let rate = Arc::new(AtomicU32::new(0));
        let capture_rate = Arc::clone(&rate);
        let source = DesktopSource::attach(Arc::default(), move |fps| capture_rate.store(fps, Ordering::Release));
        (source, rate)
    }

    fn image() -> Frame {
        Frame {
            width: 2,
            height: 1,
            rgba: vec![42; 8],
        }
    }

    fn metadata(source: &DesktopSource) -> SyncDevicePanelMeta {
        source
            .registration("panel", "workspace", "Shared desktop")
            .summary
            .device_meta
            .expect("device metadata")
    }

    fn assert_empty(handle: &SyncDeviceHandle) {
        assert!(!handle.is_live());
        assert!(handle.latest_frame_arc().is_none());
        assert_eq!(handle.cached_dims(), None);
    }

    #[test]
    fn registration_accepts_first_watch_but_never_input() {
        let (source, rate) = source_with_rate();
        let panel = source.registration("panel", "workspace", "Shared desktop");
        let meta = panel.summary.device_meta.expect("metadata");
        assert!(meta.view_only && meta.connected);
        assert!(meta.desktop_name.is_empty());
        assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (0, 0));
        assert!(panel.terminal.is_none() && panel.browser.is_none() && panel.file_working_dir.is_none());
        let handle = panel.device.expect("publisher handle");
        assert!(handle.is_view_only());
        assert_empty(&handle);
        handle.bridge().set_sync_demanded_fps(30);
        assert_eq!(rate.load(Ordering::Acquire), 30);
        source.publisher.publish(image());
        assert!(handle.is_live());
        assert_eq!(
            dispatch_device_action(&handle, &DeviceAction::default()),
            InputOutcome::RoleDenied
        );
        assert!(!handle.dispatch_input(DeviceInputCommand::Text("ignored".into())));
        let meta = metadata(&source);
        assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (2, 1));
        assert!(meta.view_only && meta.connected);
    }

    #[test]
    fn only_demanded_valid_frames_wake_sync_and_pause_forgets_pixels() {
        let (source, rate) = source_with_rate();
        let handle = source.handle();
        let wakes = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&wakes);
        handle.bridge().set_sync_wake(Some(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        })));
        source.publisher.publish(image());
        assert_empty(&handle);
        handle.bridge().set_sync_demanded_fps(24);
        source.publisher.publish(Frame {
            rgba: vec![],
            ..image()
        });
        assert_empty(&handle);
        let frame = image();
        let pixels = frame.rgba.as_ptr();
        source.publisher.publish(frame);
        let shared = handle.latest_frame_arc().expect("frame");
        assert_eq!(shared.rgba.as_ptr(), pixels);
        assert_eq!(handle.cached_dims(), Some((2, 1)));
        handle.bridge().set_sync_demanded_fps(0);
        assert_eq!(rate.load(Ordering::Acquire), 0);
        source.publisher.publish(image());
        assert_empty(&handle);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(metadata(&source).connected);
        handle.bridge().set_sync_demanded_fps(15);
        assert_empty(&handle);
        source.publisher.publish(image());
        assert!(handle.latest_frame_arc().is_some_and(|next| next.seq > shared.seq));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn terminal_error_disables_capture_and_does_not_expose_diagnostics() {
        let (source, rate) = source_with_rate();
        let handle = source.handle();
        handle.bridge().set_sync_demanded_fps(15);
        source.publisher.publish(image());
        source.publisher.stop(Some("private failure".into()));
        source.publisher.stop(Some("later failure".into()));
        assert_eq!(source.error().as_deref(), Some("private failure"));
        let meta = metadata(&source);
        assert!(meta.view_only && !meta.connected && meta.desktop_name.is_empty());
        assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (0, 0));
        handle.bridge().set_sync_demanded_fps(30);
        source.publisher.publish(image());
        assert_eq!(rate.load(Ordering::Acquire), 0);
        assert_empty(&handle);
    }

    #[test]
    fn a_frame_from_a_previous_watch_cannot_fill_the_new_slot() {
        let (source, _) = source_with_rate();
        let handle = source.handle();
        handle.bridge().set_sync_demanded_fps(10);
        source.publisher.publish(image());
        handle.bridge().set_sync_demanded_fps(0);
        handle.bridge().set_sync_demanded_fps(10);
        source.publisher.publish_if(image(), || false);
        assert_empty(&handle);
        source.publisher.publish_if(image(), || true);
        assert!(handle.is_live());
    }

    #[test]
    fn drop_rejects_already_upgraded_callbacks_and_retained_handles() {
        let (source, rate) = source_with_rate();
        let handle = source.handle();
        let pending = Arc::clone(&source.publisher);
        handle.bridge().set_sync_demanded_fps(30);
        pending.publish(image());
        assert!(handle.is_live());
        drop(source);
        handle.bridge().set_sync_demanded_fps(15);
        pending.update_rate(15);
        pending.publish(image());
        assert_eq!(rate.load(Ordering::Acquire), 0);
        assert_empty(&handle);
        let weak = Arc::downgrade(&pending);
        drop(pending);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn early_worker_failure_is_preserved_when_the_stream_is_attached() {
        let publisher = Arc::<Publisher>::default();
        publisher.stop(Some("failed to start".into()));
        let source = DesktopSource::attach(publisher, |_| panic!("failed worker cannot resume"));
        source.handle().bridge().set_sync_demanded_fps(30);
        assert!(!metadata(&source).connected);
        assert_eq!(source.error().as_deref(), Some("failed to start"));
    }
}
