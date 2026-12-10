use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::test_egui::DiscardTextures;
use egui::{Context, Pos2, RawInput, Rect, ViewportId};
use horizon_core::{
    Config, HorizonHome, PanelId, PanelKind, PanelState, PickupList, RuntimeState, SessionStore, StartupDecision,
    WorkspaceState,
};
use tempfile::TempDir;

use super::HorizonApp;
use super::attention::AttentionState;
use super::frame_stats::FrameStats;
use super::session_pickup::SessionPickup;
use crate::input;

/// The default configuration without the session-load tidy, so a fixture keeps
/// the geometry that it restores. Tests of the tidy opt in.
pub(super) fn fixture_config() -> Config {
    let mut config = Config::default();
    config.features.organize_workspaces_on_session_load = false;
    config
}

pub(super) fn test_app() -> (TempDir, HorizonApp) {
    let (temp, _ctx, app) = test_app_with_config_and_startup(
        &fixture_config(),
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    (temp, app)
}

pub(super) fn test_app_with_startup(startup: StartupDecision) -> (TempDir, Context, HorizonApp) {
    test_app_with_config_and_startup(&fixture_config(), startup)
}

pub(super) fn test_app_with_config_and_startup(
    config: &Config,
    startup: StartupDecision,
) -> (TempDir, Context, HorizonApp) {
    let temp = tempfile::tempdir().expect("temp dir");
    let config_path = temp.path().join("config.yaml");
    let session_store = SessionStore::new(
        HorizonHome::from_root(temp.path().join(".horizon")),
        config_path.clone(),
    );
    let ctx = Context::default();
    let mut app = HorizonApp::new_with_egui_context(
        &ctx,
        config,
        config_path,
        session_store,
        startup,
        input::ObservedKeyboardInputs::default(),
    );
    app.session_pickup = super::session_pickup::SessionPickup::reading(temp.path().join("home"));
    (temp, ctx, app)
}

/// Returns an egui context whose repaint requests increment the returned counter.
pub(in crate::app) fn wake_counter() -> (Context, Arc<AtomicUsize>) {
    let ctx = Context::default();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    ctx.set_request_repaint_callback(move |_| {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    });
    (ctx, wakes)
}

#[cfg(target_os = "linux")]
fn casting_settled(app: &HorizonApp) -> bool {
    !app.casting.pairing_loading() && !app.casting.claims_outstanding()
}

#[cfg(not(target_os = "linux"))]
const fn casting_settled(_app: &HorizonApp) -> bool {
    true
}

/// Suppresses unrelated startup background discovery threads and the wall-clock
/// root-viewport stabilizer so headless idle-repaint tests measure only the
/// steady-state UI under test.
///
/// Add any new startup background worker here and in
/// [`startup_background_work_settled`] so every idle-repaint test stays
/// isolated with one change.
pub(in crate::app) fn isolate_startup_background_workers(app: &mut HorizonApp) {
    isolate_startup_background_workers_keeping_attention(app);
    app.attention = AttentionState::default();
}

/// Suppresses unrelated startup background discovery threads while keeping
/// [`HorizonApp::attention`] active for tests that exercise attention reads.
pub(in crate::app) fn isolate_startup_background_workers_keeping_attention(app: &mut HorizonApp) {
    app.root_viewport_stabilizer = None;
    app.remote_hosts_last_refresh = Some(Instant::now());
    app.session_pickup = SessionPickup::with_list(PickupList::default());
}

fn startup_background_work_settled(app: &HorizonApp) -> bool {
    !app.remote_browser_credentials.is_busy()
        && !app.named_secrets.is_busy()
        && !app.browser_create_host.io.busy()
        && !app.session_pickup.is_pending()
        && !app.remote_hosts_refresh_in_flight
        && !app.attention.reads()
        && !app.settings_io.is_busy()
        && casting_settled(app)
}

fn conversation_panels_settled(app: &HorizonApp, conversation_panels: &[PanelId]) -> bool {
    conversation_panels.iter().all(|&id| {
        app.board
            .panel(id)
            .is_some_and(|panel| panel.conversation().current().is_some() && panel.conversation_is_settled())
    })
}

/// Pumps frames via `step_frame` until every startup background worker on `app`
/// and every conversation panel in `conversation_panels` has settled, including
/// trailing `ConversationWorker` and `AttentionState` repaint hooks and queued
/// coordination I/O, then clears transient frame-stats and output-backoff timers.
pub(in crate::app) fn settle_startup_background_work(
    app: &mut HorizonApp,
    conversation_panels: &[PanelId],
    mut step_frame: impl FnMut(&mut HorizonApp),
) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut gate_checked_at_settings_req: Option<u64> = None;
    loop {
        step_frame(app);
        if conversation_panels_settled(app, conversation_panels) && startup_background_work_settled(app) {
            assert!(
                app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
                "timed out waiting for conversation worker to finish repaint hooks"
            );
            assert!(
                app.attention.wait_until_idle(Duration::from_secs(5)),
                "timed out waiting for attention worker to finish repaint hooks"
            );
            let drained_late_build = conversation_panels.iter().any(|&id| {
                app.board
                    .panel_mut(id)
                    .is_some_and(|panel| panel.conversation_mut().poll())
            });
            if drained_late_build {
                continue;
            }
            app.settle_browser_host_io();
            let settings_req = app.settings_io.submitted_count();
            if gate_checked_at_settings_req != Some(settings_req) {
                // Cross the 2 s settings-reload gate deterministically without
                // sleeping and settle again if crossing the gate starts work.
                gate_checked_at_settings_req = Some(settings_req);
                app.force_config_reload_gate_due();
                continue;
            }
            // Run two trailing settled frames so any completion-frame
            // `request_repaint()` (which arms egui's two-pass `outstanding`
            // counter, e.g. Linux casting pairing load completion or a trailing
            // worker repaint hook) is completely drained before counting begins.
            let mut stayed_settled = true;
            for _ in 0..2 {
                step_frame(app);
                if !conversation_panels_settled(app, conversation_panels)
                    || !startup_background_work_settled(app)
                    || app.settings_io.submitted_count() != settings_req
                {
                    stayed_settled = false;
                    break;
                }
            }
            if !stayed_settled {
                continue;
            }
            assert!(
                app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
                "timed out waiting for conversation worker to finish repaint hooks"
            );
            assert!(
                app.attention.wait_until_idle(Duration::from_secs(5)),
                "timed out waiting for attention worker to finish repaint hooks"
            );
            app.settle_browser_host_io();
            let _ = app.browser_create_host.io.take_applied_news();
            app.last_panel_output_at = None;
            app.frame_stats = FrameStats::default();
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for startup background work to settle"
        );
        std::thread::yield_now();
    }
}

pub(super) fn run_app_frame(ctx: &Context, app: &mut HorizonApp) {
    run_app_frame_with_input(ctx, app, RawInput::default());
}

pub(super) fn run_app_frame_with_input(ctx: &Context, app: &mut HorizonApp, input: RawInput) -> egui::FullOutput {
    let mut frame = eframe::Frame::_new_kittest();
    ctx.run_ui(input, |ui| {
        eframe::App::ui(app, ui, &mut frame);
    })
    .discard_textures()
}

/// Runs one frame and returns the root UI visuals active when `HorizonApp::ui` finishes.
pub(super) fn run_app_frame_visuals(ctx: &Context, app: &mut HorizonApp) -> egui::Visuals {
    let mut frame = eframe::Frame::_new_kittest();
    let mut visuals = egui::Visuals::dark();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame);
            visuals = ui.visuals().clone();
        })
        .discard_textures();
    visuals
}

#[derive(Debug)]
struct TestDroppedFile(std::path::PathBuf);

impl egui::DroppedFile for TestDroppedFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

pub(super) fn dropped_file(path: impl Into<std::path::PathBuf>) -> egui::DroppedFileHandle {
    std::sync::Arc::new(TestDroppedFile(path.into()))
}

pub(super) fn raw_input(size: [f32; 2], position: Option<[f32; 2]>) -> RawInput {
    let inner_rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0], size[1]));
    let mut input = RawInput {
        screen_rect: Some(inner_rect),
        ..RawInput::default()
    };
    let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
    viewport.inner_rect = Some(inner_rect);
    viewport.outer_rect =
        position.map(|position| Rect::from_min_size(Pos2::new(position[0], position[1]), egui::vec2(size[0], size[1])));
    input
}

pub(super) fn editor_panel_state(local_id: &str, position: [f32; 2]) -> PanelState {
    PanelState {
        local_id: local_id.to_string(),
        name: format!("{local_id} notes"),
        kind: PanelKind::Device,
        command: Some("127.0.0.1:5900".to_string()),
        position: Some(position),
        size: Some([320.0, 220.0]),
        ..PanelState::default()
    }
}

pub(super) fn editor_workspace_state(local_id: &str, position: [f32; 2]) -> WorkspaceState {
    WorkspaceState {
        local_id: local_id.to_string(),
        name: local_id.to_string(),
        position: Some(position),
        panels: vec![editor_panel_state(
            &format!("{local_id}-panel"),
            [position[0] + 20.0, position[1] + 60.0],
        )],
        ..WorkspaceState::default()
    }
}

/// Waits until the session writer saved every queued board, so a test can read the session
/// files on disk.
pub(super) fn wait_for_session_saves(app: &HorizonApp) {
    assert!(
        app.session_store
            .flush_runtime_states(std::time::Duration::from_secs(30)),
        "the session writer did not save the board"
    );
}

/// Waits until the session writer finished every queued lease write or release
/// and applies the answers to `app.active_session`.
pub(super) fn wait_for_lease_writes(app: &mut HorizonApp) {
    wait_for_session_saves(app);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        app.poll_lease_answers();
        if app
            .active_session
            .as_ref()
            .is_none_or(|session| session.lease_answers.is_empty())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the session writer did not answer a lease write"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Waits until a stand-in process has written its PID as one complete line.
#[cfg(unix)]
pub(super) fn wait_for_pid_file(pid_file: &std::path::Path) -> u32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let last = std::fs::read_to_string(pid_file).ok();
        if let Some(content) = &last
            && content.ends_with('\n')
            && let Ok(pid) = content.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for a PID in {}: last content {last:?}",
            pid_file.display(),
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Ends the program of every panel on `app`'s board so dropped whole-app test
/// fixtures do not leave `script` recorders or stand-in programs running.
pub(super) fn end_board_programs(app: &mut HorizonApp) {
    for panel in &mut app.board.panels {
        panel.end_program();
    }
}

/// One text painted in a frame, with its bounding box and elision state.
#[derive(Clone, Debug)]
pub(super) struct DrawnText {
    pub(super) text: String,
    pub(super) rect: Rect,
    pub(super) cut: bool,
}

/// Every text painted in `output`.
pub(super) fn drawn_texts(output: &egui::FullOutput) -> Vec<DrawnText> {
    fn walk(shape: &egui::Shape, out: &mut Vec<DrawnText>) {
        match shape {
            egui::Shape::Text(text) => out.push(DrawnText {
                text: text.galley.text().to_owned(),
                rect: Rect::from_min_size(text.pos, text.galley.size()),
                cut: text.galley.elided,
            }),
            egui::Shape::Vec(inner) => inner.iter().for_each(|shape| walk(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

/// Whole-app test window of one viewport size, with automatic panel teardown on drop.
pub(super) struct TestWindow {
    pub(super) ctx: Context,
    pub(super) app: HorizonApp,
    pub(super) size: [f32; 2],
    pub(super) time: f64,
    pub(super) _temp: TempDir,
}

impl TestWindow {
    pub(super) fn new(size: [f32; 2], workspaces: Vec<WorkspaceState>) -> Self {
        let (temp, ctx, app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState {
                workspaces,
                ..RuntimeState::default()
            }),
        });
        let mut window = Self {
            ctx,
            app,
            size,
            time: 1.0,
            _temp: temp,
        };
        window.app.theme_applied = true;
        window.app.initial_pan_done = true;
        window.app.startup_workspace_organization_pending = false;
        window.app.root_viewport_stabilizer = None;
        window.ctx.enable_accesskit();
        for _ in 0..3 {
            let _ = window.frame(Vec::new());
        }
        window
    }

    pub(super) fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.016;
        let mut input = raw_input(self.size, None);
        input.time = Some(self.time);
        input.events = events;
        run_app_frame_with_input(&self.ctx, &mut self.app, input)
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        end_board_programs(&mut self.app);
    }
}
