//! The egui side of a `appctl_vnc` session: its wakes repaint the viewport
//! that shows the viewer, its frames become texture images, and its untrusted
//! server texts become Horizon's bounded labels and native session metadata.
use std::sync::{Arc, Mutex, PoisonError, Weak};

use appctl_vnc::{Config, Frame, InputEvent, Route, ViewOptions, Wake};
use egui::{ColorImage, Context, ViewportId};
use horizon_core::{
    DeviceFrame, DeviceInputCommand, DeviceInputDispatcher, DeviceLiveFn, DevicePanelState,
    browser::manifest::device::{DeviceServerDetails, NativeSessionMetadata},
};

pub(super) use appctl_vnc::{Error as ViewError, Observation, Status, StreamEvidence};

use super::picture::color_image;

/// Maximum frame rate accepted by `appctl_vnc::ViewOptions.max_fps`.
pub(super) const MAX_VNC_SOURCE_FPS: u8 = 30;

/// Compute the effective VNC source frame rate for a local device panel.
///
/// While one or more away devices watch the panel (`demanded_fps > 0`), the
/// session reads at `max(own_fps, demanded_fps)`, capped at [`MAX_VNC_SOURCE_FPS`].
/// When no away device watches (`demanded_fps == 0`), the panel's own rate applies.
pub(super) fn effective_source_fps(own_fps: u8, demanded_fps: u32) -> u8 {
    let own = own_fps.min(MAX_VNC_SOURCE_FPS);
    if demanded_fps == 0 {
        return own;
    }
    let demanded = u8::try_from(demanded_fps.min(u32::from(MAX_VNC_SOURCE_FPS))).unwrap_or(MAX_VNC_SOURCE_FPS);
    own.max(demanded)
}

pub(super) struct Updates {
    pub image: Option<ColorImage>,
    pub produced_with: Option<ViewOptions>,
    pub status: Option<Status>,
    pub received_frame_sequence: u64,
    pub desktop: Option<[usize; 2]>,
    pub server_name: Option<String>,
    pub native_session: Option<NativeSessionMetadata>,
}

pub(super) struct Session {
    inner: Arc<appctl_vnc::Session>,
    /// The viewport whose pass uploads for this viewer, so a closed detached
    /// window cannot keep its wakes.
    viewport: Arc<Mutex<ViewportId>>,
    /// The panel's own view options (without sync watcher rate override).
    own_options: Arc<Mutex<ViewOptions>>,
    #[cfg(test)]
    applied_options: Arc<Mutex<ViewOptions>>,
    #[cfg(test)]
    test_status_override: Mutex<Option<Status>>,
}

/// How the worker reaches the VNC server: directly, or through `ssh -W` on
/// the tunnel host, where the target is the endpoint as that host sees it.
fn route(device: &DevicePanelState) -> Route {
    match &device.ssh_tunnel {
        Some(connection) => Route::Tunnel {
            program: "ssh".into(),
            args: connection.stdio_forward_args(&device.target.address().to_string()),
            host: connection.host.clone(),
            port: connection.port,
        },
        None => Route::Direct(device.target.address()),
    }
}

/// Only native session metadata is kept from the server clipboard; ordinary
/// clipboard text never replaces it.
fn is_native_metadata(text: &str) -> bool {
    NativeSessionMetadata::from_wire_text(text).is_some()
}

/// A drawn viewer repaints for every frame; an undrawn one only asks for the
/// bounded background upload, so a hidden or off-canvas stream never drives
/// the host at its own rate.
fn wake_ui(ctx: &Context, wake: Wake, viewport: ViewportId) {
    match wake {
        Wake::Visible => ctx.request_repaint_of(viewport),
        Wake::Hidden => ctx.request_repaint_after_for(super::BACKGROUND_UPLOAD_INTERVAL, viewport),
    }
}

impl Session {
    pub(super) fn start(
        device: &DevicePanelState,
        ctx: Context,
        viewport: ViewportId,
        options: ViewOptions,
    ) -> Result<Self, ViewError> {
        let viewport = Arc::new(Mutex::new(viewport));
        let target = Arc::clone(&viewport);
        let sync_bridge = Arc::downgrade(device.bridge());
        let config = Config {
            route: route(device),
            options,
            keep_server_text: is_native_metadata,
        };
        let inner = appctl_vnc::Session::start(config, move |wake| {
            let viewport = *target.lock().unwrap_or_else(PoisonError::into_inner);
            wake_ui(&ctx, wake, viewport);
            if let Some(bridge) = sync_bridge.upgrade() {
                bridge.notify_live_frame();
            }
        })?;
        Ok(Self {
            inner: Arc::new(inner),
            viewport,
            own_options: Arc::new(Mutex::new(options)),
            #[cfg(test)]
            applied_options: Arc::new(Mutex::new(options)),
            #[cfg(test)]
            test_status_override: Mutex::new(None),
        })
    }

    fn route_wakes_to(&self, viewport: ViewportId) {
        *self.viewport.lock().unwrap_or_else(PoisonError::into_inner) = viewport;
    }

    /// Queue input for the server. A worker that has already stopped drops it.
    pub(super) fn send_input(&self, events: impl IntoIterator<Item = InputEvent>) {
        self.inner.send_input(events);
    }

    fn apply_options_locked(&self, options: ViewOptions) {
        self.inner.set_options(options);
        #[cfg(test)]
        {
            *self.applied_options.lock().unwrap_or_else(PoisonError::into_inner) = options;
        }
    }

    pub(super) fn set_own_options(&self, own: ViewOptions, demanded_fps: u32) {
        let mut guard = self.own_options.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = own;
        self.apply_options_locked(ViewOptions {
            max_fps: effective_source_fps(guard.max_fps, demanded_fps),
            ..*guard
        });
    }

    pub(super) fn rate_listener(&self) -> Arc<dyn Fn(u32) + Send + Sync> {
        let weak = Arc::downgrade(&self.inner);
        let own_options = Arc::clone(&self.own_options);
        #[cfg(test)]
        let applied = Arc::clone(&self.applied_options);
        Arc::new(move |demanded_fps| {
            let Some(session) = weak.upgrade() else {
                return;
            };
            let guard = own_options.lock().unwrap_or_else(PoisonError::into_inner);
            let next = ViewOptions {
                max_fps: effective_source_fps(guard.max_fps, demanded_fps),
                ..*guard
            };
            session.set_options(next);
            #[cfg(test)]
            {
                *applied.lock().unwrap_or_else(PoisonError::into_inner) = next;
            }
            drop(guard);
        })
    }

    #[cfg(test)]
    pub(super) fn applied_options(&self) -> ViewOptions {
        *self.applied_options.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn latest_full(&self) -> Option<ColorImage> {
        self.inner
            .latest_full()
            .map(|frame| color_image(Arc::unwrap_or_clone(frame)))
    }

    pub(super) fn latest_frame(&self) -> Option<Arc<Frame>> {
        self.inner.latest_full()
    }

    /// True when this session has a full desktop. Does not copy the pixels.
    pub(super) fn has_latest_full(&self) -> bool {
        self.inner.has_latest_full()
    }

    pub(super) fn recording_source(&self) -> impl Fn() -> Option<Arc<Frame>> + Send + 'static {
        self.inner.frame_source()
    }

    /// Build off-UI-thread shared frame-reader and liveness callbacks for [`horizon_core::DeviceSessionBridge`].
    ///
    /// Pixel conversion runs only once per new VNC frame; unchanged polls reuse the cached `Arc`
    /// with zero allocations and zero copies, and normal local viewing pays zero copy overhead.
    pub(super) fn bridge_hooks(
        &self,
    ) -> (
        impl Fn() -> Option<Arc<DeviceFrame>> + Send + Sync + 'static,
        DeviceLiveFn,
    ) {
        let tracker = Mutex::new(LiveFrameTracker {
            source: self.inner.frame_source(),
            last_frame: Weak::new(),
            last_device_frame: None,
            seq: 0,
        });
        let reader = move || {
            let mut state = tracker.lock().unwrap_or_else(PoisonError::into_inner);
            let frame = (state.source)()?;
            let unchanged = state
                .last_frame
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, &frame));
            if unchanged && let Some(cached) = &state.last_device_frame {
                return Some(Arc::clone(cached));
            }
            if !unchanged {
                state.seq = state.seq.saturating_add(1);
                state.last_frame = Arc::downgrade(&frame);
            }
            let converted = frame_to_device_frame(&frame, state.seq).map(Arc::new);
            state.last_device_frame.clone_from(&converted);
            converted
        };
        let live_source = Mutex::new(self.inner.frame_source());
        let live_check: DeviceLiveFn = Arc::new(move || {
            let source = live_source.lock().unwrap_or_else(PoisonError::into_inner);
            source().is_some()
        });
        (reader, live_check)
    }

    /// Build an off-UI-thread input dispatcher for [`horizon_core::DeviceSessionBridge`].
    ///
    /// Holds only a [`Weak`] handle to the worker session so dropping or disconnecting
    /// the viewer immediately stops remote input without extending session lifetime.
    pub(super) fn input_dispatcher(&self) -> DeviceInputDispatcher {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |command| {
            let Some(session) = weak.upgrade() else {
                return false;
            };
            let events = translate_device_input_command(&command);
            session.send_input(events);
            true
        })
    }

    /// Marks the viewer undrawn and routes its wakes to `viewport`, the pass
    /// that uploads for it. Returns whether an image or status change is waiting.
    pub(super) fn pending_in_background(&self, viewport: ViewportId) -> bool {
        self.route_wakes_to(viewport);
        self.inner.pending_while_hidden()
    }

    pub(super) fn set_visible(&self, visible: bool) {
        self.inner.set_visible(visible);
    }

    pub(super) fn take_updates(&self, viewport: ViewportId) -> Updates {
        self.route_wakes_to(viewport);
        let updates = self.inner.take_updates();
        let (image, produced_with) = updates
            .image
            .map(|image| (color_image(image.frame), image.produced_with))
            .unzip();
        Updates {
            image,
            produced_with,
            status: updates.status,
            received_frame_sequence: updates.received_frame_sequence,
            desktop: updates.desktop,
            server_name: server_label(updates.server_name.as_deref()),
            native_session: native_metadata(updates.server_text.as_deref()),
        }
    }

    pub(super) fn take_server_details(&self) -> DeviceServerDetails {
        server_details(&self.inner.take_server_details())
    }

    pub(super) fn observation(&self) -> Observation {
        #[cfg(not(test))]
        {
            self.inner.observation()
        }
        #[cfg(test)]
        {
            let mut observation = self.inner.observation();
            if let Some(status) = self
                .test_status_override
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                observation.status = Some(status);
            }
            observation
        }
    }

    pub(super) fn stream_evidence(&self) -> (StreamEvidence, bool) {
        (self.inner.stream_evidence(), false)
    }

    #[cfg(test)]
    pub(super) fn pending_frame(latest_full: ColorImage, image: ColorImage, produced_with: ViewOptions) -> Self {
        Self::pending_frame_with_input(latest_full, image, produced_with).0
    }

    /// A connected-looking session whose queued input the test can read back.
    #[cfg(test)]
    pub(super) fn pending_frame_with_input(
        latest_full: ColorImage,
        image: ColorImage,
        produced_with: ViewOptions,
    ) -> (Self, appctl_vnc::SentInput) {
        let (inner, input) = appctl_vnc::Session::fixture(
            super::picture::frame(latest_full),
            super::picture::frame(image),
            produced_with,
            is_native_metadata,
        );
        let session = Self {
            inner: Arc::new(inner),
            viewport: Arc::new(Mutex::new(ViewportId::ROOT)),
            own_options: Arc::new(Mutex::new(produced_with)),
            applied_options: Arc::new(Mutex::new(produced_with)),
            test_status_override: Mutex::new(None),
        };
        (session, input)
    }

    #[cfg(test)]
    pub(super) fn push_status_for_test(&self, status: Status) {
        *self.test_status_override.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
    }

    #[cfg(test)]
    pub(super) fn native_text_for_test(&self, text: &str) -> bool {
        self.inner.push_server_text(text)
    }
}

struct LiveFrameTracker<F> {
    source: F,
    last_frame: Weak<Frame>,
    last_device_frame: Option<Arc<DeviceFrame>>,
    seq: u64,
}

fn frame_to_device_frame(frame: &Frame, seq: u64) -> Option<DeviceFrame> {
    let [width, height] = frame.size();
    let width = u32::try_from(width).ok()?;
    let height = u32::try_from(height).ok()?;
    DeviceFrame::new(width, height, frame.rgba().to_vec(), seq)
}

fn translate_device_input_command(command: &DeviceInputCommand) -> Vec<InputEvent> {
    const BUTTON_SCROLL_UP: u8 = 8;
    const BUTTON_SCROLL_DOWN: u8 = 16;
    const BUTTON_SCROLL_LEFT: u8 = 32;
    const BUTTON_SCROLL_RIGHT: u8 = 64;
    const MAX_SCROLL_NOTCHES: u32 = 32;

    match command {
        DeviceInputCommand::Pointer { x, y, button_mask } => vec![InputEvent::Pointer {
            x: *x,
            y: *y,
            buttons: *button_mask,
        }],
        DeviceInputCommand::Scroll { x, y, delta_x, delta_y } => {
            let mut events = Vec::new();
            for (delta, positive_button, negative_button) in [
                (*delta_y, BUTTON_SCROLL_UP, BUTTON_SCROLL_DOWN),
                (*delta_x, BUTTON_SCROLL_LEFT, BUTTON_SCROLL_RIGHT),
            ] {
                if delta == 0 {
                    continue;
                }
                let button = if delta > 0 { positive_button } else { negative_button };
                let notches = delta.unsigned_abs().min(MAX_SCROLL_NOTCHES);
                for _ in 0..notches {
                    events.push(InputEvent::Pointer {
                        x: *x,
                        y: *y,
                        buttons: button,
                    });
                    events.push(InputEvent::Pointer {
                        x: *x,
                        y: *y,
                        buttons: 0,
                    });
                }
            }
            events
        }
        DeviceInputCommand::Key { keysym, down } => vec![InputEvent::Key {
            keysym: *keysym,
            down: *down,
        }],
        DeviceInputCommand::Text(text) => appctl_vnc::InputState::text(text),
    }
}

/// Bound the untrusted handshake name and flatten its controls for display.
fn server_label(raw: Option<&str>) -> Option<String> {
    raw.and_then(DevicePanelState::server_label)
}

fn native_metadata(text: Option<&str>) -> Option<NativeSessionMetadata> {
    text.and_then(NativeSessionMetadata::from_wire_text)
}

fn server_details(details: &appctl_vnc::ServerDetails) -> DeviceServerDetails {
    DeviceServerDetails {
        name: server_label(details.name.as_deref()),
        native_session: native_metadata(details.text.as_deref()),
        desktop_size: details.desktop_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_names_are_bounded_plain_labels_before_anything_shows_them() {
        for (raw, expected) in [
            ("Lab desktop ÆØÅ", Some("Lab desktop ÆØÅ")),
            ("", None),
            ("\nLab\0desktop", Some("Lab desktop")),
        ] {
            let details = server_details(&appctl_vnc::ServerDetails {
                name: Some(raw.into()),
                desktop_size: Some([2, 2]),
                text: None,
            });
            assert_eq!(details.name.as_deref(), expected);
            assert_eq!(details.desktop_size, Some([2, 2]));
        }
    }

    #[test]
    fn hidden_wakes_schedule_the_background_upload_and_visible_ones_repaint_now() {
        use crate::test_egui::DiscardTextures;
        let ctx = Context::default();
        // Drain the first passes so coalescing cannot hide a background request.
        for _ in 0..3 {
            let _ = ctx.run_ui(egui::RawInput::default(), |_| {}).discard_textures();
        }
        let delays = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&delays);
        ctx.set_request_repaint_callback(move |info| recorded.lock().unwrap().push(info.delay));
        wake_ui(&ctx, Wake::Hidden, ViewportId::ROOT);
        let hidden = std::mem::take(&mut *delays.lock().unwrap());
        assert!(!hidden.is_empty(), "a hidden frame still schedules its upload");
        assert!(
            hidden
                .iter()
                .all(|delay| !delay.is_zero() && *delay <= super::super::BACKGROUND_UPLOAD_INTERVAL),
            "nothing repaints the host at the stream rate: {hidden:?}"
        );
        wake_ui(&ctx, Wake::Visible, ViewportId::ROOT);
        assert!(delays.lock().unwrap().iter().any(std::time::Duration::is_zero));
    }

    #[test]
    fn a_tunnelled_viewer_reaches_its_target_through_ssh() {
        let mut device = DevicePanelState::new(horizon_core::DeviceViewTarget::parse("127.0.0.1:5901").unwrap());
        assert!(matches!(route(&device), Route::Direct(address) if address.port() == 5901));
        let connection = horizon_core::SshConnection {
            host: "lab.example".into(),
            ..Default::default()
        };
        device.ssh_tunnel = Some(connection.clone());
        let Route::Tunnel {
            program,
            args,
            host,
            port,
        } = route(&device)
        else {
            panic!("expected a tunnel");
        };
        assert_eq!(program, "ssh");
        assert_eq!(args, connection.stdio_forward_args("127.0.0.1:5901"));
        assert_eq!(host, "lab.example", "the refusal names the host ssh was given");
        assert_eq!(port, None, "an unset port stays with the SSH configuration");
    }

    #[test]
    fn input_dispatcher_translates_commands_and_stops_after_session_drop() {
        let img = ColorImage::filled([4, 4], egui::Color32::BLUE);
        let (session, mut sent) = Session::pending_frame_with_input(img.clone(), img, ViewOptions::default());
        let dispatcher = session.input_dispatcher();

        assert!(dispatcher(DeviceInputCommand::Pointer {
            x: 120,
            y: 80,
            button_mask: appctl_vnc::BUTTON_LEFT,
        }));
        assert!(dispatcher(DeviceInputCommand::Scroll {
            x: 120,
            y: 80,
            delta_x: -1,
            delta_y: 2,
        }));
        assert!(dispatcher(DeviceInputCommand::Key {
            keysym: appctl_vnc::input::XK_RETURN,
            down: true,
        }));
        assert!(dispatcher(DeviceInputCommand::Text("a".into())));

        let events = sent.drain();
        let ptr = |buttons| InputEvent::Pointer { x: 120, y: 80, buttons };
        let key = |keysym, down| InputEvent::Key { keysym, down };
        assert_eq!(
            events,
            vec![
                ptr(appctl_vnc::BUTTON_LEFT),
                // 2 scroll-up notches + 1 scroll-right notch
                ptr(8),
                ptr(0),
                ptr(8),
                ptr(0),
                ptr(64),
                ptr(0),
                key(appctl_vnc::input::XK_RETURN, true),
                key(u32::from('a'), true),
                key(u32::from('a'), false),
            ]
        );

        drop(session);
        assert!(!dispatcher(DeviceInputCommand::Key {
            keysym: appctl_vnc::input::XK_RETURN,
            down: false,
        }));
    }

    #[test]
    fn effective_source_fps_combines_own_rate_and_demand_within_vnc_cap() {
        assert_eq!(effective_source_fps(20, 0), 20);
        assert_eq!(effective_source_fps(20, 10), 20);
        assert_eq!(effective_source_fps(5, 10), 10);
        assert_eq!(effective_source_fps(20, 30), 30);
        assert_eq!(effective_source_fps(20, 60), 30);
        assert_eq!(effective_source_fps(35, 0), 30);
        assert_eq!(effective_source_fps(1, 0), 1);
    }

    #[test]
    fn rate_listener_and_set_own_options_keep_latest_view_options_under_concurrency() {
        let img = ColorImage::filled([4, 4], egui::Color32::BLUE);
        let session = Arc::new(Session::pending_frame(img.clone(), img, ViewOptions::default()));
        let listener = session.rate_listener();

        let worker = std::thread::spawn(move || {
            for _ in 0..2_000 {
                listener(30);
            }
        });

        for step in 1..=2_000usize {
            session.set_own_options(
                ViewOptions {
                    max_width: 640 + step,
                    max_height: 480 + step,
                    max_fps: 15,
                    ..ViewOptions::default()
                },
                30,
            );
        }

        worker.join().expect("listener thread");

        let final_applied = session.applied_options();
        assert_eq!(final_applied.max_width, 2_640);
        assert_eq!(final_applied.max_height, 2_480);
        assert_eq!(final_applied.max_fps, 30);
    }
}
