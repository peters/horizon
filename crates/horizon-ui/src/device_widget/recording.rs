//! A bounded native source sampler; directory management, encoding and
//! finalization all stay off the UI thread.
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use appctl_vnc::Frame;
use horizon_browser::{
    BrowserVideoCapture, BrowserVideoCaptureOptions, BrowserVideoQuality, BrowserVideoState, FrameSlot,
    PixelVideoRecorder, VideoCaptureHandle,
};
use horizon_core::browser::manifest::device::{Outcome, VideoAction, VideoRecording};

use super::DeviceUiState;

/// A VNC desktop is re-encoded as a whole frame, so the target is the rate a
/// release build sustains at a 1600 × 900 desktop with the default compression
/// (about 6 fps on the reference host). Asking for more only skips samples.
const VNC_FPS: u32 = 5;
const MAX_DURATION: Duration = Duration::from_secs(300);
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 4;

// Horizon's normal exit uses process::exit, which does not run destructors.
static RECORDING_DIRECTORIES: Mutex<Vec<Weak<tempfile::TempDir>>> = Mutex::new(Vec::new());
static CLEANUP_QUEUE: OnceLock<mpsc::Sender<Vec<Arc<tempfile::TempDir>>>> = OnceLock::new();

pub(crate) fn clear_recordings() {
    let directories: Vec<Arc<tempfile::TempDir>> = {
        let mut live = RECORDING_DIRECTORIES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.drain(..).filter_map(|dir| dir.upgrade()).collect()
    };
    for directory in &directories {
        remove_directory(directory);
    }
}

fn register_directory(directory: &Arc<tempfile::TempDir>) {
    let mut live = RECORDING_DIRECTORIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    live.retain(|entry| entry.strong_count() > 0);
    live.push(Arc::downgrade(directory));
}

fn remove_directory(directory: &tempfile::TempDir) {
    if let Err(error) = std::fs::remove_dir_all(directory.path())
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "could not remove private VNC recording directory");
    }
}

fn enqueue_directory_cleanup(directories: Vec<Arc<tempfile::TempDir>>) {
    if directories.is_empty() {
        return;
    }
    let sender = CLEANUP_QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Vec<Arc<tempfile::TempDir>>>();
        if let Err(error) = std::thread::Builder::new()
            .name("vnc-recording-cleanup".into())
            .spawn(move || {
                while let Ok(batch) = rx.recv() {
                    for directory in &batch {
                        remove_directory(directory);
                    }
                }
            })
        {
            tracing::warn!(%error, "could not spawn VNC recording cleanup thread");
        }
        tx
    });
    let _ = sender.send(directories);
}

#[derive(Default)]
pub(super) struct Recording {
    worker: Option<Worker>,
    directories: Arc<Mutex<VecDeque<Arc<tempfile::TempDir>>>>,
    dropped: Arc<AtomicBool>,
    error: Option<String>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
        self.stop();
        // Queue directory unlinking off the UI thread while keeping weak
        // handles registered for synchronous cleanup on normal host exit.
        let retired: Vec<_> = {
            let mut dirs = self
                .directories
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            dirs.drain(..).collect()
        };
        enqueue_directory_cleanup(retired);
    }
}

enum WorkerSlot {
    Starting {
        width: u32,
        height: u32,
        fps: u32,
        started_at_millis: i64,
    },
    Active(Arc<VideoCaptureHandle>),
    Failed(String),
}

struct Worker {
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<WorkerSlot>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The sampler owns the active directory until encoder finalization ends.
        // Dropping a panel must not wait for an AV1 encode on the UI thread.
        self.thread.take();
    }
}

struct WorkerContext {
    frames: Arc<FrameSlot>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
    directories: Arc<Mutex<VecDeque<Arc<tempfile::TempDir>>>>,
    slot: Arc<Mutex<WorkerSlot>>,
}

impl Recording {
    pub(super) fn stop(&self) {
        if let Some(worker) = &self.worker {
            worker.stop.store(true, Ordering::Release);
        }
    }

    fn status(&self) -> Result<VideoRecording, String> {
        let worker = self.worker.as_ref().ok_or("No VNC recording has been started")?;
        let running = worker.thread.as_ref().is_some_and(|thread| !thread.is_finished());
        let stop_requested = worker.stop.load(Ordering::Acquire);
        let slot = worker.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*slot {
            WorkerSlot::Starting {
                width,
                height,
                fps,
                started_at_millis,
            } => {
                let active = running && !stop_requested;
                Ok(VideoRecording {
                    finalizing: running && stop_requested,
                    capture: BrowserVideoCapture {
                        capture_id: "vnc".to_string(),
                        path: String::new(),
                        state: if active {
                            BrowserVideoState::Recording
                        } else {
                            BrowserVideoState::Stopped
                        },
                        active,
                        width: *width,
                        height: *height,
                        fps: *fps,
                        effective_fps: 0.0,
                        quality: BrowserVideoQuality::Unknown,
                        frames_encoded: 0,
                        frames_dropped: 0,
                        frames_repeated: 0,
                        frames_offered: 0,
                        bytes_written: 0,
                        file_limit_reached: false,
                        encoder_failed: false,
                        started_at_millis: *started_at_millis,
                        elapsed_millis: 0,
                    },
                })
            }
            WorkerSlot::Active(handle) => {
                let capture = handle.snapshot().ok_or("No recording progress is available")?;
                Ok(VideoRecording {
                    finalizing: running && (stop_requested || !capture.active),
                    capture,
                })
            }
            WorkerSlot::Failed(message) => Err(message.clone()),
        }
    }

    fn start(&mut self, first: &Frame, source: impl Fn() -> Option<Arc<Frame>> + Send + 'static) -> Result<(), String> {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.as_ref().is_some_and(|thread| !thread.is_finished()))
        {
            return Err("A VNC recording is already active or finalizing".into());
        }
        let frames = Arc::new(FrameSlot::new());
        let Some((width, height)) = publish(&frames, first) else {
            return Err("The desktop dimensions exceed the recording limit".into());
        };
        let started_at_millis = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        )
        .unwrap_or(i64::MAX);
        let stop = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(WorkerSlot::Starting {
            width,
            height,
            fps: VNC_FPS,
            started_at_millis,
        }));
        let context = WorkerContext {
            frames,
            stop: Arc::clone(&stop),
            dropped: Arc::clone(&self.dropped),
            directories: Arc::clone(&self.directories),
            slot: Arc::clone(&slot),
        };
        let thread = std::thread::Builder::new()
            .name("vnc-recording".into())
            .spawn(move || run_worker(&context, source))
            .map_err(|error| error.to_string())?;
        self.worker = Some(Worker {
            stop,
            slot,
            thread: Some(thread),
        });
        self.error = None;
        Ok(())
    }
}

fn retain_recording_directory(
    directory: &Arc<tempfile::TempDir>,
    dropped: &AtomicBool,
    directories: &Mutex<VecDeque<Arc<tempfile::TempDir>>>,
) -> bool {
    register_directory(directory);
    let mut evicted = Vec::new();
    let keep = {
        let mut stored = directories.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if dropped.load(Ordering::Acquire) {
            false
        } else {
            stored.push_back(Arc::clone(directory));
            while stored.len() > MAX_FILES {
                if let Some(oldest) = stored.pop_front() {
                    evicted.push(oldest);
                }
            }
            true
        }
    };
    for oldest in &evicted {
        remove_directory(oldest);
    }
    if !keep {
        remove_directory(directory);
    }
    keep
}

fn run_worker(context: &WorkerContext, source: impl Fn() -> Option<Arc<Frame>>) {
    if context.dropped.load(Ordering::Acquire) {
        return;
    }
    let directory = match tempfile::Builder::new().prefix("appctl-vnc-video-").tempdir() {
        Ok(directory) => Arc::new(directory),
        Err(error) => {
            *context.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                WorkerSlot::Failed(error.to_string());
            return;
        }
    };
    if !retain_recording_directory(&directory, &context.dropped, &context.directories) {
        return;
    }
    let options = BrowserVideoCaptureOptions {
        fps: VNC_FPS,
        max_file_bytes: MAX_BYTES,
        ..Default::default()
    };
    let mut recorder = match PixelVideoRecorder::start(directory.path(), "vnc", Arc::clone(&context.frames), &options) {
        Ok(recorder) => recorder,
        Err(error) => {
            *context.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = WorkerSlot::Failed(error.message);
            return;
        }
    };
    let handle = recorder.handle();
    *context.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = WorkerSlot::Active(Arc::clone(&handle));
    let interval = Duration::from_secs_f64(1.0 / f64::from(options.fps));
    let started = Instant::now();
    let mut previous = None;
    while !context.stop.load(Ordering::Acquire) && started.elapsed() < MAX_DURATION {
        if handle.snapshot().is_none_or(|capture| !capture.active) {
            break;
        }
        let Some(image) = source() else {
            break;
        };
        if !publish_changed(&context.frames, &mut previous, image) {
            break;
        }
        std::thread::sleep(interval);
    }
    if let Err(error) = recorder.stop() {
        tracing::warn!(code = %error.code, "VNC recording finalization failed");
    }
}

fn publish_changed(frames: &FrameSlot, previous: &mut Option<Arc<Frame>>, image: Arc<Frame>) -> bool {
    if previous.as_ref().is_some_and(|last| Arc::ptr_eq(last, &image)) {
        return true;
    }
    if publish(frames, &image).is_none() {
        return false;
    }
    *previous = Some(image);
    true
}

fn publish(frames: &FrameSlot, image: &Frame) -> Option<(u32, u32)> {
    let [width, height] = image.size();
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return None;
    };
    if u64::from(width) * u64::from(height) > 33_554_432 {
        return None;
    }
    let rgb = image
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, _]| [r, g, b])
        .collect();
    frames.store_rgb(width, height, rgb).map(|_| (width, height))
}

/// A short warning when the encoder could not write most of what the desktop
/// offered. `None` means the counters do not show a gap worth a line.
fn capture_quality_label(status: &VideoRecording) -> Option<(&'static str, egui::Color32)> {
    match status.capture.quality {
        BrowserVideoQuality::Poor => Some(("Recording fell far behind", crate::theme::PALETTE_RED())),
        BrowserVideoQuality::Degraded => Some(("Recording fell behind", crate::theme::PALETTE_YELLOW())),
        BrowserVideoQuality::Unknown | BrowserVideoQuality::Good => None,
    }
}

fn recording_detail(status: &VideoRecording) -> String {
    format!(
        "{:.1} of {} fps written, {} frames held, {} samples missed. A short state can be missing. Save a copy before closing this panel.",
        status.capture.effective_fps, status.capture.fps, status.capture.frames_repeated, status.capture.frames_dropped
    )
}

impl DeviceUiState {
    pub(crate) fn video(&mut self, action: VideoAction) -> Outcome {
        let result = match action {
            VideoAction::Start => self.start_recording(),
            VideoAction::Stop => {
                self.recording.stop();
                Ok(())
            }
            VideoAction::Status => Ok(()),
        }
        .and_then(|()| self.recording.status());
        match result {
            Ok(recording) => Outcome::Video { recording },
            Err(message) => Outcome::failed("video_unavailable", &message),
        }
    }

    fn start_recording(&mut self) -> Result<(), String> {
        let first = self.current_desktop()?;
        let session = self.session.as_ref().ok_or("Device viewer is not connected")?;
        self.recording.start(&first, session.recording_source())
    }

    pub(super) fn recording_controls(&mut self, ui: &mut egui::Ui, interactive: bool) {
        let status = self.recording.status().ok();
        if let Some(status) = &status
            && (status.capture.active || status.finalizing)
        {
            if crate::icon_button::icon_button(
                ui,
                interactive && !status.finalizing,
                "Stop recording",
                crate::icon_button::paint_stop,
            )
            .on_hover_text("Stop recording")
            .clicked()
            {
                self.recording.stop();
            }
            ui.label(if status.finalizing {
                "Finishing recording…"
            } else {
                "Recording VNC desktop"
            });
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else {
            let can_record = interactive && self.has_current_desktop_frame();
            if crate::icon_button::icon_button(ui, can_record, "Record video", |painter, rect, _color| {
                crate::icon_button::paint_record(painter, rect, can_record);
            })
            .on_hover_text("Record the full desktop, including when hidden. Maximum five minutes or 256 MiB. No audio.")
            .clicked()
            {
                self.recording.error = self.start_recording().err();
            }
            if let Some(status) = &status {
                if status.capture.encoder_failed {
                    ui.colored_label(egui::Color32::RED, "Recording failed");
                } else if let Some((text, color)) = capture_quality_label(status) {
                    ui.colored_label(color, text).on_hover_text(recording_detail(status));
                } else {
                    ui.label(format!("{} frames recorded", status.capture.frames_encoded));
                }
                if crate::icon_button::icon_button(ui, true, "Copy video path", crate::icon_button::paint_clipboard)
                    .on_hover_text(
                        "Copy video path. Private temporary WebM. Save a copy before closing this panel or making four more recordings.",
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(status.capture.path.clone());
                }
            }
        }
        if let Some(error) = &self.recording.error {
            ui.colored_label(egui::Color32::RED, error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame::from_rgba([64, 64], &[255, 0, 0, 255].repeat(64 * 64)).expect("64 × 64 pixels")
    }

    fn recording(quality: BrowserVideoQuality) -> VideoRecording {
        VideoRecording {
            finalizing: false,
            capture: BrowserVideoCapture {
                capture_id: "vnc".to_string(),
                path: "/tmp/appctl-vnc-video-1/vnc.webm".to_string(),
                state: BrowserVideoState::Stopped,
                active: false,
                width: 1600,
                height: 900,
                fps: VNC_FPS,
                effective_fps: 2.0,
                quality,
                frames_encoded: 10,
                frames_dropped: 40,
                frames_repeated: 0,
                frames_offered: 50,
                bytes_written: 1024,
                file_limit_reached: false,
                encoder_failed: false,
                started_at_millis: 0,
                elapsed_millis: 10_000,
            },
        }
    }

    fn wait_until_removed(path: &std::path::Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        !path.exists()
    }

    #[test]
    fn a_capture_that_kept_under_two_of_five_states_is_a_red_warning() {
        let warning = capture_quality_label(&recording(BrowserVideoQuality::Poor)).expect("warning");
        assert_eq!(warning.0, "Recording fell far behind");
        assert_eq!(warning.1, crate::theme::PALETTE_RED());
        assert!(recording_detail(&recording(BrowserVideoQuality::Poor)).contains("2.0 of 5 fps written"));
    }

    #[test]
    fn a_degraded_capture_is_a_yellow_warning_and_a_good_one_has_none() {
        let warning = capture_quality_label(&recording(BrowserVideoQuality::Degraded)).expect("warning");
        assert_eq!(warning.1, crate::theme::PALETTE_YELLOW());
        assert!(capture_quality_label(&recording(BrowserVideoQuality::Good)).is_none());
        assert!(capture_quality_label(&recording(BrowserVideoQuality::Unknown)).is_none());
    }

    #[test]
    fn unchanged_source_reuses_published_pixels() {
        let frames = FrameSlot::new();
        let image = Arc::new(frame());
        let mut previous = None;
        assert!(publish_changed(&frames, &mut previous, Arc::clone(&image)));
        let first = frames.latest().expect("published");
        for _ in 0..100 {
            assert!(publish_changed(&frames, &mut previous, Arc::clone(&image)));
        }
        assert_eq!(frames.latest().expect("unchanged").seq, first.seq);
        assert!(publish_changed(&frames, &mut previous, Arc::new(frame())));
        assert!(frames.latest().expect("new source").seq > first.seq);
    }

    #[test]
    fn records_and_finalizes_without_ui_frames() {
        let mut recording = Recording::default();
        assert!(recording.status().is_err());
        recording.start(&frame(), || Some(Arc::new(frame()))).expect("start");
        assert!(recording.start(&frame(), || Some(Arc::new(frame()))).is_err());
        let start_deadline = Instant::now() + Duration::from_secs(10);
        while recording.status().expect("status").capture.path.is_empty() {
            assert!(Instant::now() < start_deadline, "encoder did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(350));
        recording.stop();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = recording.status().expect("status");
            if !state.capture.active && !state.finalizing {
                assert!(!state.capture.encoder_failed);
                assert_eq!(
                    state.capture.fps, VNC_FPS,
                    "the desktop recorder targets the documented rate"
                );
                assert!(state.capture.frames_encoded > 0);
                let path = state.capture.path;
                let bytes = std::fs::read(&path).expect("webm");
                assert_eq!(&bytes[..4], &[0x1a, 0x45, 0xdf, 0xa3]);
                drop(recording);
                assert!(wait_until_removed(std::path::Path::new(&path)));
                break;
            }
            assert!(Instant::now() < deadline, "encoder did not stop");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn dropping_an_active_recording_unlinks_output_without_waiting_for_the_source() {
        let mut recording = Recording::default();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        recording
            .start(&frame(), move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(10));
                None
            })
            .expect("start");
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("source entered");
        let directory = recording
            .directories
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[0]
            .path()
            .to_path_buf();
        assert!(directory.exists());
        drop(recording);
        let removed = wait_until_removed(&directory);
        let _ = release_tx.send(());
        assert!(
            removed,
            "background cleanup must unlink private output without waiting for the source"
        );
    }

    #[test]
    fn source_loss_stops_recording() {
        let mut recording = Recording::default();
        recording.start(&frame(), || None).expect("start");
        let deadline = Instant::now() + Duration::from_secs(20);
        while recording
            .worker
            .as_ref()
            .unwrap()
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!recording.status().unwrap().capture.active);
    }
}
