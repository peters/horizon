//! Adaptive terminal font boost on a zoomed-out canvas and PTY resize settle delay.
//!
//! When the canvas is zoomed out below 100%, local terminals increase their base
//! font size in layer points so text stays readable on screen. While the canvas
//! zoom is actively changing, PTY resizes are deferred for [`ZOOM_SETTLE_DELAY`]
//! and the existing grid is drawn with `GridFit::FitBoth` against the boosted
//! base.

use std::time::Duration;

use egui::{Context, Id};
use horizon_core::zoom_boost;

use super::FONT_SIZE;
use super::grid_viewport::quantize_font_size;

/// Quiet period after the last zoom-boost change before applying a PTY resize.
pub(super) const ZOOM_SETTLE_DELAY: Duration = Duration::from_millis(200);

/// Returns the quantized base terminal font size in layer points for `zoom`.
#[must_use]
pub(super) fn boosted_font_size(zoom: f32) -> f32 {
    let boost = zoom_boost(zoom);
    if (boost - 1.0).abs() <= f32::EPSILON {
        return FONT_SIZE;
    }
    quantize_font_size(FONT_SIZE * boost)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZoomSettle {
    /// No zoom-boost transition is pending.
    Idle,
    /// Zoom boost changed recently; defer PTY resize until [`ZOOM_SETTLE_DELAY`] elapses.
    Settling,
    /// The settle delay elapsed on this render pass; commit the PTY resize immediately.
    JustSettled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ZoomSettleState {
    last_boost_bits: u32,
    changed_at: Option<f64>,
    settled_pass: Option<u64>,
}

fn settle_state_id(ctx: &Context) -> Id {
    Id::unique(("terminal_zoom_settle", ctx.viewport_id()))
}

/// Tracks changes to the canvas zoom boost for the current viewport.
///
/// Tracking the continuous `zoom_boost(zoom)` factor ensures that both font
/// size changes and boosted title-bar/status-line height changes go through the
/// same [`ZOOM_SETTLE_DELAY`] settle window, producing one PTY resize per zoom
/// gesture.
///
/// Returns [`ZoomSettle::Settling`] while the zoom is still settling and
/// schedules a single repaint for the end of [`ZOOM_SETTLE_DELAY`]. Returns
/// [`ZoomSettle::JustSettled`] on the pass where the delay completes so the
/// PTY resize commits immediately without waiting on an extra debounce flush.
pub(super) fn zoom_resize_settle(ctx: &Context, target_boost: f32) -> ZoomSettle {
    let id = settle_state_id(ctx);
    let now = ctx.input(|input| input.time);
    let pass = ctx.cumulative_pass_nr();
    let target_bits = target_boost.to_bits();
    let delay_secs = ZOOM_SETTLE_DELAY.as_secs_f64();

    let prev = ctx.data(|data| data.get_temp::<ZoomSettleState>(id));
    let (next, outcome, remaining_secs) = match prev {
        None => (
            ZoomSettleState {
                last_boost_bits: target_bits,
                changed_at: None,
                settled_pass: None,
            },
            ZoomSettle::Idle,
            None,
        ),
        Some(state) if state.last_boost_bits != target_bits => (
            ZoomSettleState {
                last_boost_bits: target_bits,
                changed_at: Some(now),
                settled_pass: None,
            },
            ZoomSettle::Settling,
            Some(delay_secs),
        ),
        Some(ZoomSettleState {
            last_boost_bits,
            changed_at: Some(changed_at),
            ..
        }) => {
            let elapsed = if now >= changed_at { now - changed_at } else { 0.0 };
            if elapsed >= delay_secs {
                (
                    ZoomSettleState {
                        last_boost_bits,
                        changed_at: None,
                        settled_pass: Some(pass),
                    },
                    ZoomSettle::JustSettled,
                    None,
                )
            } else {
                let effective_changed_at = if now >= changed_at { changed_at } else { now };
                (
                    ZoomSettleState {
                        last_boost_bits,
                        changed_at: Some(effective_changed_at),
                        settled_pass: None,
                    },
                    ZoomSettle::Settling,
                    Some((delay_secs - elapsed).max(0.0)),
                )
            }
        }
        Some(settled) => {
            let outcome = if settled.settled_pass == Some(pass) {
                ZoomSettle::JustSettled
            } else {
                ZoomSettle::Idle
            };
            (settled, outcome, None)
        }
    };

    if prev != Some(next) {
        ctx.data_mut(|data| data.insert_temp(id, next));
    }

    if let Some(remaining) = remaining_secs {
        ctx.request_repaint_after(Duration::from_secs_f64(remaining));
    }
    outcome
}

/// Returns `true` while a canvas zoom-boost transition is still inside the
/// [`ZOOM_SETTLE_DELAY`] settle window.
pub(crate) fn zoom_chrome_resize_settling(ctx: &Context, target_boost: f32) -> bool {
    zoom_resize_settle(ctx, target_boost) == ZoomSettle::Settling
}

#[cfg(test)]
mod tests {
    use egui::{Context, RawInput};

    use super::*;
    use crate::test_egui::DiscardTextures as _;

    #[test]
    fn settle_tracker_defers_while_changing_and_settles_after_delay() {
        let ctx = Context::default();
        let run = |time: f64, font_size: f32| -> (ZoomSettle, Duration) {
            let mut state = ZoomSettle::Idle;
            let output = ctx
                .run_ui(
                    RawInput {
                        time: Some(time),
                        ..RawInput::default()
                    },
                    |ui| {
                        state = zoom_resize_settle(ui.ctx(), font_size);
                    },
                )
                .discard_textures();
            let repaint_after = output
                .viewport_output
                .get(&ctx.viewport_id())
                .map_or(Duration::MAX, |vp| vp.repaint_delay);
            (state, repaint_after)
        };

        // Initial frame starts settled.
        let (state, _) = run(1.00, zoom_boost(1.0));
        assert_eq!(state, ZoomSettle::Idle);

        // Zoom changes -> defers and schedules repaint for 200ms.
        let (state, delay) = run(1.02, zoom_boost(0.75));
        assert_eq!(state, ZoomSettle::Settling);
        assert!(delay <= ZOOM_SETTLE_DELAY + Duration::from_millis(5));

        // Consecutive change resets the 200ms window.
        let (state, delay) = run(1.10, zoom_boost(0.57));
        assert_eq!(state, ZoomSettle::Settling);
        assert!(delay <= ZOOM_SETTLE_DELAY + Duration::from_millis(5));

        // Still inside the 200ms window at t=1.25 (150ms elapsed).
        let (state, delay) = run(1.25, zoom_boost(0.57));
        assert_eq!(state, ZoomSettle::Settling);
        assert!(delay <= Duration::from_millis(55));

        // Past 200ms at t=1.31 (210ms elapsed) -> just settled with no forced repaint.
        let (state, delay) = run(1.31, zoom_boost(0.57));
        assert_eq!(state, ZoomSettle::JustSettled);
        assert!(delay > Duration::from_secs(1), "settled frame must not loop repaints");

        // Subsequent frame is Idle.
        let (state, delay) = run(1.35, zoom_boost(0.57));
        assert_eq!(state, ZoomSettle::Idle);
        assert!(delay > Duration::from_secs(1));
    }
}

#[cfg(all(test, unix))]
mod widget_tests {
    use std::time::Duration;

    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    use horizon_core::{
        CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, ConversationPtyWidthMode, Panel, PanelContent, PanelId,
        PanelKind, PanelView, Terminal, WorkspaceId,
    };

    use super::super::grid_viewport::GridViewport;
    use super::super::layout::{terminal_layout_with_horizontal_bar, terminal_viewport_size};
    use super::super::{
        ConversationPtyPolicy, ConversationTerminalSync, FONT_SIZE, TerminalGridCache, TerminalKeyboardContext,
        TerminalScrollState, TerminalSelectionDragState, TerminalView,
    };
    use crate::clipboard_image::ClipboardImages;
    use crate::primary_selection::PrimarySelection;
    use crate::test_egui::DiscardTextures as _;

    const FOLLOW_POLICY: ConversationPtyPolicy = ConversationPtyPolicy {
        conversation_view_enabled: true,
        pty_width_mode: ConversationPtyWidthMode::FollowPanel,
    };

    const FIXED_POLICY: ConversationPtyPolicy = ConversationPtyPolicy {
        conversation_view_enabled: true,
        pty_width_mode: ConversationPtyWidthMode::Fixed,
    };

    struct ZoomHarness {
        ctx: Context,
        panel: Panel,
        cache: TerminalGridCache,
        scroll: TerminalScrollState,
        selection_drag: TerminalSelectionDragState,
        primary_selection: PrimarySelection,
        clipboard_images: ClipboardImages,
        time: f64,
    }

    fn new_test_context() -> Context {
        let ctx = Context::default();
        ctx.set_fonts(crate::app::bootstrap::configure_fonts());
        let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
        ctx
    }

    fn root_repaint_delay(output: &egui::FullOutput) -> Duration {
        output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay)
    }

    impl ZoomHarness {
        fn new_snapshot(kind: PanelKind) -> Self {
            let term = Terminal::new_static(
                CONVERSATION_MIN_PTY_ROWS,
                CONVERSATION_MIN_PTY_COLS,
                2_000,
                false,
                &[],
                false,
            );
            let mut panel = Panel::from_content(PanelId(610), WorkspaceId(1), kind, PanelContent::Terminal(term));
            panel.set_view(PanelView::Terminal);
            Self::from_panel(panel)
        }

        fn from_panel(panel: Panel) -> Self {
            Self {
                ctx: new_test_context(),
                panel,
                cache: TerminalGridCache::default(),
                scroll: TerminalScrollState::default(),
                selection_drag: TerminalSelectionDragState::default(),
                primary_selection: PrimarySelection::new(),
                clipboard_images: ClipboardImages::new(),
                time: 0.0,
            }
        }

        fn advance_time(&mut self, seconds: f64) {
            self.time += seconds;
        }

        fn frame_with_zoom_and_lock(
            &mut self,
            size: Vec2,
            canvas_zoom: Option<f32>,
            resize_locked: bool,
            policy: ConversationPtyPolicy,
        ) -> (Rect, GridViewport, egui::FullOutput) {
            let time = self.time;
            self.time += 0.020;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(time),
                ..RawInput::default()
            };
            let output = self
                .ctx
                .run_ui(input, |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        TerminalView::new(&mut self.panel, Some(&mut self.cache), 0.0)
                            .with_scroll_state(Some(&mut self.scroll))
                            .with_conversation_pty_policy(policy)
                            .with_resize_locked(resize_locked)
                            .with_canvas_zoom(canvas_zoom)
                            .show(
                                ui,
                                true,
                                true,
                                &mut self.selection_drag,
                                TerminalKeyboardContext {
                                    keyboard_events: &[],
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    local_ssh_reconnect_enabled: false,
                                    reconnect_requested: &mut false,
                                    input_blocked: false,
                                    input_blocked_triggered: &mut false,
                                    predictive_echo_now: None,
                                    pasted_path_out: None,
                                },
                            );
                    });
                })
                .discard_textures();
            let viewport = self.scroll.last_viewport().expect("stored viewport");
            let layout = terminal_layout_with_horizontal_bar(size, viewport.cell, 0.0, viewport.max_col0 > 0);
            (layout.body, viewport, output)
        }

        fn sync_conversation_hidden_frame(
            &mut self,
            size: Vec2,
            canvas_zoom: Option<f32>,
            policy: ConversationPtyPolicy,
        ) {
            let time = self.time;
            self.time += 0.020;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(time),
                ..RawInput::default()
            };
            let _ = self
                .ctx
                .run_ui(input, |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        TerminalView::new(&mut self.panel, None, 0.0)
                            .with_conversation_pty_policy(policy)
                            .with_canvas_zoom(canvas_zoom)
                            .sync_for_conversation_view(
                                ui,
                                size,
                                ConversationTerminalSync {
                                    is_active_panel: true,
                                    panel_input_has_focus: false,
                                    interactive: true,
                                    preserve_copy_for_selection: false,
                                },
                                TerminalKeyboardContext {
                                    keyboard_events: &[],
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    local_ssh_reconnect_enabled: false,
                                    reconnect_requested: &mut false,
                                    input_blocked: false,
                                    input_blocked_triggered: &mut false,
                                    predictive_echo_now: None,
                                    pasted_path_out: None,
                                },
                            );
                    });
                })
                .discard_textures();
        }
    }

    #[test]
    fn zoom_boost_at_one_and_above_matches_unboosted_grid_and_metrics() {
        let size = Vec2::new(800.0, 480.0);
        let mut off = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (_, vp_off, _) = off.frame_with_zoom_and_lock(size, None, false, FOLLOW_POLICY);
        let grid_off = off.panel.terminal().map(|t| (t.rows(), t.cols())).expect("term");

        for zoom in [1.0_f32, 1.5] {
            let mut boosted = ZoomHarness::new_snapshot(PanelKind::Shell);
            let (_, vp_on, _) = boosted.frame_with_zoom_and_lock(size, Some(zoom), false, FOLLOW_POLICY);
            let grid_on = boosted.panel.terminal().map(|t| (t.rows(), t.cols())).expect("term");
            assert_eq!(grid_on, grid_off, "zoom={zoom} grid must equal unboosted");
            assert_eq!(
                vp_on.font_size.to_bits(),
                vp_off.font_size.to_bits(),
                "zoom={zoom} font"
            );
            assert_eq!(vp_on.cell, vp_off.cell, "zoom={zoom} cell");
            assert_eq!(vp_on.scale.to_bits(), vp_off.scale.to_bits(), "zoom={zoom} scale");
        }
    }

    #[test]
    fn local_grid_at_zoom_057_gets_fewer_columns_matching_boosted_char_width() {
        let size = Vec2::new(800.0, 480.0);
        let mut unboosted = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (_, vp_unboosted, _) = unboosted.frame_with_zoom_and_lock(size, None, false, FOLLOW_POLICY);
        let cols_unboosted = unboosted.panel.terminal().expect("term").cols();

        let mut boosted = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (body_boosted, vp_boosted, _) = boosted.frame_with_zoom_and_lock(size, Some(0.57), false, FOLLOW_POLICY);
        let cols_boosted = boosted.panel.terminal().expect("term").cols();

        assert!(
            vp_boosted.font_size > vp_unboosted.font_size,
            "boosted font size must exceed 13 pt"
        );
        assert!(
            cols_boosted < cols_unboosted,
            "boosted local grid must have fewer columns ({cols_boosted} vs {cols_unboosted})"
        );
        let expected_cols = terminal_viewport_size(size, vp_boosted.cell.x, vp_boosted.cell.y).cols;
        assert_eq!(cols_boosted, expected_cols);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let body_cols = (body_boosted.width() / vp_boosted.cell.x).floor() as u16;
        assert!((i32::from(cols_boosted) - i32::from(body_cols)).abs() <= 1);
    }

    #[test]
    fn mirrored_and_remote_fit_lease_grids_unchanged_at_zoom_057() {
        let size = Vec2::new(800.0, 480.0);

        let (mirror_a, _handle_a) = Terminal::spawn_synced_mirror(30, 120, 2_000);
        let (mirror_b, _handle_b) = Terminal::spawn_synced_mirror(30, 120, 2_000);
        let mut mirror_off = ZoomHarness::from_panel(Panel::from_content(
            PanelId(601),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(mirror_a),
        ));
        let mut mirror_on = ZoomHarness::from_panel(Panel::from_content(
            PanelId(602),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(mirror_b),
        ));
        let (_, vp_mirror_off, _) = mirror_off.frame_with_zoom_and_lock(size, None, false, FOLLOW_POLICY);
        let (_, vp_mirror_on, _) = mirror_on.frame_with_zoom_and_lock(size, Some(0.57), false, FOLLOW_POLICY);
        assert_eq!(vp_mirror_on, vp_mirror_off, "mirrored viewport must not boost");
        assert_eq!(
            mirror_on.panel.terminal().map(|t| (t.rows(), t.cols())),
            Some((30, 120))
        );

        let mut lease_off = ZoomHarness::new_snapshot(PanelKind::Shell);
        let mut lease_on = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (_, vp_lease_off, _) = lease_off.frame_with_zoom_and_lock(size, None, true, FOLLOW_POLICY);
        let (_, vp_lease_on, _) = lease_on.frame_with_zoom_and_lock(size, Some(0.57), true, FOLLOW_POLICY);
        assert_eq!(vp_lease_on, vp_lease_off, "RemoteFitLease viewport must not boost");
        assert_eq!(
            lease_on.panel.terminal().map(|t| (t.rows(), t.cols())),
            lease_off.panel.terminal().map(|t| (t.rows(), t.cols()))
        );
    }

    #[test]
    fn conversation_hidden_terminal_grid_unchanged_at_zoom_057() {
        let size = Vec2::new(800.0, 480.0);
        for policy in [FOLLOW_POLICY, FIXED_POLICY] {
            let mut h_unboosted = ZoomHarness::new_snapshot(PanelKind::Claude);
            h_unboosted.panel.set_view(PanelView::Conversation);
            h_unboosted.sync_conversation_hidden_frame(size, None, policy);
            let grid_unboosted = h_unboosted.panel.terminal().map(|t| (t.rows(), t.cols()));

            let mut h_zoomed = ZoomHarness::new_snapshot(PanelKind::Claude);
            h_zoomed.panel.set_view(PanelView::Conversation);
            h_zoomed.sync_conversation_hidden_frame(size, Some(0.57), policy);
            let grid_zoomed = h_zoomed.panel.terminal().map(|t| (t.rows(), t.cols()));

            assert_eq!(
                grid_zoomed, grid_unboosted,
                "hidden conversation terminal must stay unboosted for {policy:?}"
            );
        }
    }

    #[test]
    fn zoom_settle_defers_pty_resize_until_delay_and_applies_once() {
        let size = Vec2::new(800.0, 480.0);
        let mut harness = ZoomHarness::new_snapshot(PanelKind::Shell);

        let (_, _, _) = harness.frame_with_zoom_and_lock(size, Some(1.0), false, FOLLOW_POLICY);
        let initial_grid = harness.panel.terminal().map(|t| (t.rows(), t.cols())).expect("term");
        let resizes_after_init = harness.panel.terminal().expect("term").pty_resize_count();

        for zoom in [0.85_f32, 0.70, 0.57] {
            let (_, vp, out) = harness.frame_with_zoom_and_lock(size, Some(zoom), false, FOLLOW_POLICY);
            assert_eq!(
                harness.panel.terminal().map(|t| (t.rows(), t.cols())),
                Some(initial_grid),
                "grid must not resize while zooming through {zoom}"
            );
            assert_eq!(
                harness.panel.terminal().expect("term").pty_resize_count(),
                resizes_after_init,
                "no PTY resize during zoom step {zoom}"
            );
            assert!(vp.scale > 0.0 && vp.scale <= 1.0, "scale must stay in (0, 1]");
            assert!(
                root_repaint_delay(&out) <= Duration::from_millis(210),
                "must schedule repaint for end of settle delay"
            );
        }

        harness.advance_time(0.25);
        let (_, vp_settled, out_settled) = harness.frame_with_zoom_and_lock(size, Some(0.57), false, FOLLOW_POLICY);
        let boosted_grid = harness.panel.terminal().map(|t| (t.rows(), t.cols())).expect("term");
        assert!(
            boosted_grid.1 < initial_grid.1,
            "settled 0.57 grid must have fewer columns"
        );
        assert_eq!(
            harness.panel.terminal().expect("term").pty_resize_count(),
            resizes_after_init + 1,
            "exactly one PTY resize after settle delay"
        );
        assert_eq!(vp_settled.scale.to_bits(), 1.0_f32.to_bits());
        assert_eq!(
            root_repaint_delay(&out_settled),
            Duration::MAX,
            "no repaint loop after settle"
        );

        let (_, vp_zoom_in, _) = harness.frame_with_zoom_and_lock(size, Some(1.0), false, FOLLOW_POLICY);
        assert_eq!(
            harness.panel.terminal().map(|t| (t.rows(), t.cols())),
            Some(boosted_grid),
            "zoom IN must also defer PTY resize during settle window"
        );
        assert!(vp_zoom_in.scale > 0.0 && vp_zoom_in.scale <= 1.0);
        assert_eq!(vp_zoom_in.font_size.to_bits(), FONT_SIZE.to_bits());
    }

    #[test]
    fn setting_off_gives_unboosted_grid_at_zoom_057() {
        let size = Vec2::new(800.0, 480.0);
        let mut at_one = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (_, vp_one, _) = at_one.frame_with_zoom_and_lock(size, Some(1.0), false, FOLLOW_POLICY);
        let grid_one = at_one.panel.terminal().map(|t| (t.rows(), t.cols())).expect("term");

        let mut setting_off = ZoomHarness::new_snapshot(PanelKind::Shell);
        let (_, vp_off, _) = setting_off.frame_with_zoom_and_lock(size, None, false, FOLLOW_POLICY);
        let grid_off = setting_off
            .panel
            .terminal()
            .map(|t| (t.rows(), t.cols()))
            .expect("term");

        assert_eq!(grid_off, grid_one);
        assert_eq!(vp_off, vp_one);
    }
}
