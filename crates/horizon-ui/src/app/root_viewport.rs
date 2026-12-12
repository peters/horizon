use std::time::{Duration, Instant};

use egui::{Align2, Context, FontId, ViewportId};

use super::HorizonApp;
use super::util::viewport_local_rect;

const VIEWPORT_SIZE_TOLERANCE: f32 = 1.0;
const VIEWPORT_SETTLE_TIME: Duration = Duration::from_millis(48);
const VIEWPORT_STABILIZATION_TIMEOUT: Duration = Duration::from_millis(250);
const MAXIMIZE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
enum ViewportTarget {
    Current,
    Restored { size: [f32; 2], position: Option<[f32; 2]> },
    Maximized,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RootViewport {
    Waiting,
    Ready,
    MaximizedLaunch,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RootViewportStabilizer {
    target: ViewportTarget,
    last_observed_size: Option<[f32; 2]>,
    stable_since: Option<Instant>,
    started_at: Option<Instant>,
    fallback_attempted: bool,
}

impl RootViewportStabilizer {
    fn new(target: ViewportTarget) -> Self {
        Self {
            target,
            last_observed_size: None,
            stable_since: None,
            started_at: None,
            fallback_attempted: false,
        }
    }

    fn poll(
        &mut self,
        observed_size: [f32; 2],
        observed_position: Option<[f32; 2]>,
        maximized: Option<bool>,
        now: Instant,
    ) -> ViewportStability {
        let started_at = *self.started_at.get_or_insert(now);
        let timeout = if matches!(self.target, ViewportTarget::Maximized) && !self.fallback_attempted {
            MAXIMIZE_TIMEOUT
        } else {
            VIEWPORT_STABILIZATION_TIMEOUT
        };
        if now.duration_since(started_at) >= timeout {
            return ViewportStability::TimedOut;
        }

        let matches = match self.target {
            ViewportTarget::Current => true,
            ViewportTarget::Restored { size, position } => {
                vector_near(observed_size, size)
                    && position
                        .zip(observed_position)
                        .is_none_or(|(expected, actual)| vector_near(expected, actual))
            }
            ViewportTarget::Maximized => maximized == Some(true),
        };
        if !matches && !self.fallback_attempted {
            self.last_observed_size = None;
            self.stable_since = None;
            return ViewportStability::Waiting;
        }

        if self
            .last_observed_size
            .is_none_or(|previous_size| !vector_near(previous_size, observed_size))
        {
            self.last_observed_size = Some(observed_size);
            self.stable_since = Some(now);
            return ViewportStability::Waiting;
        }

        if self
            .stable_since
            .is_some_and(|stable_since| now.duration_since(stable_since) >= VIEWPORT_SETTLE_TIME)
        {
            ViewportStability::Stable
        } else {
            ViewportStability::Waiting
        }
    }

    fn begin_observed_geometry_fallback(&mut self) -> bool {
        if self.fallback_attempted {
            return false;
        }

        self.fallback_attempted = true;
        self.last_observed_size = None;
        self.stable_since = None;
        self.started_at = None;
        true
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ViewportStability {
    Waiting,
    Stable,
    TimedOut,
}

fn vector_near(left: [f32; 2], right: [f32; 2]) -> bool {
    (left[0] - right[0]).abs() <= VIEWPORT_SIZE_TOLERANCE && (left[1] - right[1]).abs() <= VIEWPORT_SIZE_TOLERANCE
}

impl HorizonApp {
    pub(super) fn arm_root_viewport_stabilizer(&mut self, require_expected_geometry: bool, expected_size: [f32; 2]) {
        let target = if require_expected_geometry {
            ViewportTarget::Restored {
                size: expected_size,
                position: self.window_config.x.zip(self.window_config.y).map(|(x, y)| [x, y]),
            }
        } else {
            ViewportTarget::Current
        };
        self.root_viewport_stabilizer = Some(RootViewportStabilizer::new(target));
    }

    // egui-winit only reads the macOS zoom state at creation. Recheck it during
    // startup and on geometry changes, outside egui locks. On a borderless or
    // fixed window the native query itself can change the window style.
    pub(super) fn observe_macos_zoom(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let Some(rect) = ctx.input(|input| input.viewport().inner_rect) else {
            return;
        };
        if self.root_viewport_stabilizer.is_none() && self.macos_zoom.is_some_and(|(last, _)| last == rect) {
            return;
        }
        self.macos_zoom = frame
            .winit_window()
            .filter(|window| window.is_decorated() && window.is_resizable())
            .map(|window| (rect, window.is_maximized()));
    }

    pub(super) fn root_is_maximized(&self, viewport: &egui::ViewportInfo) -> Option<bool> {
        self.macos_zoom.map(|(_, zoomed)| zoomed).or(viewport.maximized)
    }

    pub(super) fn wait_for_maximized_viewport(&mut self) {
        self.root_viewport_stabilizer = Some(RootViewportStabilizer::new(ViewportTarget::Maximized));
    }

    pub(super) fn root_viewport_stabilization_blocks_interaction(&self) -> bool {
        self.root_viewport_stabilizer.is_some() && self.startup_workspace_organization_pending
    }

    pub(super) fn suppress_root_viewport_interaction(&mut self, ctx: &Context) {
        self.canvas_gesture.discard();
        self.press_frame = super::press_frame::PressFrame::default();
        ctx.input_mut(|input| {
            input.raw.events.clear();
            input.raw.hovered_files.clear();
            input.raw.dropped_files.clear();
            input.events.clear();
            input.keys_down.clear();
            input.modifiers = egui::Modifiers::NONE;
            input.pointer = egui::PointerState::default();
            input.smooth_scroll_delta = egui::Vec2::ZERO;
        });
        self.frame_keyboard_events.remove(&ViewportId::ROOT);
        self.terminal_keyboard_events.clear();
    }

    #[profiling::function]
    pub(super) fn poll_root_viewport_stabilizer(&mut self, ctx: &Context) -> RootViewport {
        let Some(mut stabilizer) = self.root_viewport_stabilizer.take() else {
            return RootViewport::Ready;
        };
        let viewport = viewport_local_rect(ctx);
        let observed_size = [viewport.width(), viewport.height()];
        let (observed_position, maximized) = ctx.input(|input| {
            let viewport = input.viewport();
            (
                viewport.outer_rect.map(|rect| [rect.min.x, rect.min.y]),
                self.root_is_maximized(viewport),
            )
        });
        let waiting = match stabilizer.poll(observed_size, observed_position, maximized, Instant::now()) {
            ViewportStability::Waiting => true,
            ViewportStability::TimedOut if stabilizer.begin_observed_geometry_fallback() => {
                tracing::warn!(
                    observed_width = observed_size[0],
                    observed_height = observed_size[1],
                    "root viewport missed requested geometry; retrying against observed geometry"
                );
                true
            }
            ViewportStability::TimedOut => {
                tracing::warn!(
                    observed_width = observed_size[0],
                    observed_height = observed_size[1],
                    "continuing after root viewport stabilization timed out"
                );
                false
            }
            ViewportStability::Stable => false,
        };
        if waiting {
            self.root_viewport_stabilizer = Some(stabilizer);
            ctx.request_repaint_after(Duration::from_millis(16));
            return RootViewport::Waiting;
        }

        ctx.request_repaint();
        if matches!(stabilizer.target, ViewportTarget::Maximized) {
            RootViewport::MaximizedLaunch
        } else {
            RootViewport::Ready
        }
    }

    pub(super) fn render_root_viewport_stabilizing_overlay(ctx: &Context) {
        let viewport = viewport_local_rect(ctx);
        egui::Area::new(egui::Id::unique("root-viewport-stabilizing"))
            .order(egui::Order::Debug)
            .default_size(viewport.size())
            .fade_in(false)
            .fixed_pos(viewport.min)
            .show(ctx, |ui| {
                ui.set_min_size(viewport.size());
                let rect = ui.max_rect();
                ui.painter()
                    .rect_filled(rect, 0.0, crate::theme::alpha(crate::theme::BG(), 200));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Preparing session view…",
                    FontId::proportional(15.0),
                    crate::theme::FG(),
                );
                ui.allocate_rect(rect, egui::Sense::click_and_drag());
            });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        RootViewportStabilizer, VIEWPORT_SETTLE_TIME, VIEWPORT_STABILIZATION_TIMEOUT, ViewportStability, ViewportTarget,
    };

    #[test]
    fn maximize_waits_for_confirmation_then_for_the_final_size() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Maximized);
        let normal = [1100.0, 720.0];
        let full = [1800.0, 1100.0];
        let mut sample =
            |size, maximized, step| stabilizer.poll(size, None, maximized, now + VIEWPORT_SETTLE_TIME * step);
        assert_eq!(sample(normal, None, 0), ViewportStability::Waiting);
        assert_eq!(sample(normal, Some(false), 2), ViewportStability::Waiting);
        assert_eq!(sample(normal, Some(true), 3), ViewportStability::Waiting);
        assert_eq!(sample(full, Some(true), 4), ViewportStability::Waiting);
        assert_eq!(sample(full, Some(false), 5), ViewportStability::Waiting);
        assert_eq!(sample(full, Some(true), 6), ViewportStability::Waiting);
        assert_eq!(sample(full, Some(true), 7), ViewportStability::Stable);
    }

    #[test]
    fn unsupported_maximize_falls_back_to_observed_size_once() {
        for reported in [None, Some(false)] {
            let now = Instant::now();
            let timeout = now + super::MAXIMIZE_TIMEOUT;
            let size = [1100.0, 720.0];
            let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Maximized);
            assert_eq!(stabilizer.poll(size, None, reported, now), ViewportStability::Waiting);
            assert_eq!(
                stabilizer.poll(size, None, reported, timeout),
                ViewportStability::TimedOut
            );
            assert!(stabilizer.begin_observed_geometry_fallback());
            assert_eq!(
                stabilizer.poll(size, None, reported, timeout),
                ViewportStability::Waiting
            );
            assert_eq!(
                stabilizer.poll(size, None, reported, timeout + VIEWPORT_SETTLE_TIME),
                ViewportStability::Stable
            );
            assert!(!stabilizer.begin_observed_geometry_fallback());
        }
    }

    fn input(size: [f32; 2], maximized: bool) -> egui::RawInput {
        let mut input = crate::app::test_support::raw_input(size, Some([25.0, 40.0]));
        input.viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
        input
    }

    #[test]
    fn maximized_launch_tidies_once_and_matches_the_shortcut_on_the_active_workspace() {
        use crate::app::test_support::{
            editor_workspace_state, run_app_frame_with_input, test_app_with_config_and_startup,
        };
        use crate::command_registry::CommandId;
        use horizon_core::{
            CanvasViewState, Config, RuntimeState, SavedBoardView, StartupDecision, WindowConfig, WorkspaceFrame,
        };

        let window = WindowConfig {
            width: 1100.0,
            height: 720.0,
            x: Some(50.0),
            y: Some(70.0),
        };
        let saved = CanvasViewState::new([-3000.0, -250.0], 1.25);
        let mut runtime = RuntimeState {
            window: Some(window.clone()),
            active_workspace_local_id: Some("right".into()),
            focused_panel_local_id: Some("right-panel".into()),
            canvas_view: Some(saved),
            workspaces: vec![
                editor_workspace_state("left", [0.0, 50.0]),
                editor_workspace_state("right", [3000.0, 600.0]),
            ],
            ..RuntimeState::default()
        };
        runtime.board_views.record_local(SavedBoardView::capture(
            saved,
            [800.0, 600.0],
            vec![WorkspaceFrame {
                id: "right".into(),
                min: [3000.0, 600.0],
                max: [3400.0, 900.0],
                ..WorkspaceFrame::default()
            }],
            Some("right-panel".into()),
        ));
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &Config::default(),
            StartupDecision::Ephemeral {
                runtime_state: Box::new(runtime),
            },
        );
        let left = app.board.workspace_id_by_local_id("left").expect("left");
        let right = app.board.workspace_id_by_local_id("right").expect("right");
        let before = app.board.workspace(right).expect("workspace").position;
        let size = [1800.0, 1100.0];
        let _ = run_app_frame_with_input(&ctx, &mut app, input([1100.0, 720.0], false));
        assert!(app.startup_workspace_organization_pending);
        assert_eq!(app.board.workspace(right).expect("workspace").position, before);

        let _ = run_app_frame_with_input(&ctx, &mut app, input(size, true));
        let waiting = app
            .root_viewport_stabilizer
            .as_mut()
            .expect("wait for the maximized size to settle");
        assert!(matches!(waiting.target, ViewportTarget::Maximized));
        waiting.stable_since = Instant::now().checked_sub(VIEWPORT_SETTLE_TIME);
        waiting.started_at = None;
        let _ = run_app_frame_with_input(&ctx, &mut app, input(size, true));

        assert!(!app.startup_workspace_organization_pending);
        assert_eq!(app.window_config, window);
        assert_eq!(app.board.active_workspace, Some(right));
        let right_position = app.board.workspace(right).expect("workspace").position;
        assert!((right_position[1] - app.board.workspace(left).expect("workspace").position[1]).abs() < 0.01);
        assert!(app.pan_target.is_none());
        assert_eq!(app.canvas_view.zoom.to_bits(), saved.zoom.to_bits());
        app.execute_command(&ctx, &CommandId::AlignWorkspacesHorizontally);
        assert!(app.pan_target.is_none(), "the shortcut must already be at its target");
        assert_eq!(app.board.workspace(right).expect("workspace").position, right_position);

        assert!(app.board.translate_workspace(right, [0.0, 150.0]));
        let moved = app.board.workspace(right).expect("workspace").position;
        let _ = run_app_frame_with_input(&ctx, &mut app, input([1000.0, 680.0], false));
        assert_eq!(app.board.workspace(right).expect("workspace").position, moved);
        assert_eq!(
            app.window_config,
            WindowConfig {
                width: 1000.0,
                height: 680.0,
                x: Some(25.0),
                y: Some(40.0)
            }
        );
        app.activate_ephemeral_session(&RuntimeState::default());
        assert!(matches!(
            app.root_viewport_stabilizer.expect("switch").target,
            ViewportTarget::Current
        ));
    }

    #[test]
    fn first_observation_waits_for_stability() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Current);

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Stable
        );
    }

    #[test]
    fn stabilization_budget_starts_at_first_poll() {
        let armed_at = Instant::now();
        let first_poll = armed_at + VIEWPORT_STABILIZATION_TIMEOUT * 2;
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Current);

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, first_poll),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, first_poll + VIEWPORT_SETTLE_TIME),
            ViewportStability::Stable
        );
    }

    #[test]
    fn window_manager_size_must_settle_in_wall_clock_time() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Current);

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now + VIEWPORT_SETTLE_TIME / 2),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Stable
        );
    }

    #[test]
    fn intermediate_size_restarts_the_settle_window() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Current);

        assert_eq!(
            stabilizer.poll([1100.0, 720.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1800.0, 1000.0], None, None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1800.0, 1000.0],
                None,
                None,
                now + VIEWPORT_SETTLE_TIME + Duration::from_millis(1)
            ),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([2560.0, 1440.0], None, None, now + VIEWPORT_SETTLE_TIME * 2),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([2560.0, 1440.0], None, None, now + VIEWPORT_SETTLE_TIME * 3),
            ViewportStability::Stable
        );
    }

    #[test]
    fn timeout_is_independent_of_update_count() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Current);
        for _ in 0..100 {
            assert_eq!(
                stabilizer.poll([900.0, 700.0], None, None, now),
                ViewportStability::Waiting
            );
        }

        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now + VIEWPORT_STABILIZATION_TIMEOUT),
            ViewportStability::TimedOut
        );
    }

    #[test]
    fn requested_restore_does_not_accept_the_old_stable_size() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Restored {
            size: [1400.0, 900.0],
            position: None,
        });

        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                None,
                None,
                now + VIEWPORT_SETTLE_TIME + Duration::from_millis(1),
            ),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                None,
                None,
                now + VIEWPORT_SETTLE_TIME * 2 + Duration::from_millis(1)
            ),
            ViewportStability::Stable
        );
    }

    #[test]
    fn requested_restore_waits_for_the_target_position_too() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Restored {
            size: [1400.0, 900.0],
            position: Some([120.0, 80.0]),
        });

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], Some([10.0, 20.0]), None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], Some([10.0, 20.0]), None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                Some([120.0, 80.0]),
                None,
                now + VIEWPORT_SETTLE_TIME * 2
            ),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                Some([120.0, 80.0]),
                None,
                now + VIEWPORT_SETTLE_TIME * 3
            ),
            ViewportStability::Stable
        );
    }

    #[test]
    fn requested_restore_accepts_an_unobservable_window_position() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Restored {
            size: [1400.0, 900.0],
            position: Some([120.0, 80.0]),
        });

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([1400.0, 900.0], None, None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Stable
        );
    }

    #[test]
    fn timeout_retries_once_against_observed_geometry() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Restored {
            size: [1400.0, 900.0],
            position: None,
        });

        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now + VIEWPORT_STABILIZATION_TIMEOUT),
            ViewportStability::TimedOut
        );
        assert!(stabilizer.begin_observed_geometry_fallback());
        assert_eq!(
            stabilizer.poll([900.0, 700.0], None, None, now + VIEWPORT_STABILIZATION_TIMEOUT),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [900.0, 700.0],
                None,
                None,
                now + VIEWPORT_STABILIZATION_TIMEOUT + VIEWPORT_SETTLE_TIME
            ),
            ViewportStability::Stable
        );
        assert!(!stabilizer.begin_observed_geometry_fallback());
    }

    #[test]
    fn requested_geometry_regression_restarts_the_settle_window() {
        let now = Instant::now();
        let mut stabilizer = RootViewportStabilizer::new(ViewportTarget::Restored {
            size: [1400.0, 900.0],
            position: Some([120.0, 80.0]),
        });

        assert_eq!(
            stabilizer.poll([1400.0, 900.0], Some([120.0, 80.0]), None, now),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll([900.0, 700.0], Some([10.0, 20.0]), None, now + VIEWPORT_SETTLE_TIME),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                Some([120.0, 80.0]),
                None,
                now + VIEWPORT_SETTLE_TIME * 2
            ),
            ViewportStability::Waiting
        );
        assert_eq!(
            stabilizer.poll(
                [1400.0, 900.0],
                Some([120.0, 80.0]),
                None,
                now + VIEWPORT_SETTLE_TIME * 3
            ),
            ViewportStability::Stable
        );
    }
}
