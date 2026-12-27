//! Spreads terminal grid resizes over frames.
//!
//! A grid resize that changes the column count reflows the whole scrollback,
//! which takes tens of milliseconds for a terminal with a full history. A
//! layout change resizes every terminal of a workspace at once, so one frame
//! paid for all of them. Each frame now resizes terminals until the budget is
//! spent; the rest keep their grid, drawn scaled into the new body, and resize
//! in a later frame.

use std::time::{Duration, Instant};

use egui::{Context, Id};

/// Resize work that one frame may do before it leaves the rest to the next.
const FRAME_RESIZE_BUDGET: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FrameResizeBudget {
    pass: u64,
    spent: Duration,
}

impl FrameResizeBudget {
    /// The first resize of a pass always runs, so each frame makes progress.
    fn allows(self, pass: u64) -> bool {
        self.pass != pass || self.spent < FRAME_RESIZE_BUDGET
    }

    fn record(self, pass: u64, spent: Duration) -> Self {
        let before = if self.pass == pass { self.spent } else { Duration::ZERO };
        Self {
            pass,
            spent: before.saturating_add(spent),
        }
    }
}

fn budget_id(ctx: &Context) -> Id {
    Id::unique(("terminal_resize_budget", ctx.viewport_id()))
}

/// Runs `resize` when this frame still has resize budget, and returns whether
/// the grid has its new size. If not, it asks for another frame.
pub(super) fn resize_within_frame_budget(ctx: &Context, resize: impl FnOnce() -> bool) -> bool {
    let id = budget_id(ctx);
    let pass = ctx.cumulative_pass_nr();
    let budget = ctx.data(|data| data.get_temp::<FrameResizeBudget>(id).unwrap_or_default());
    if !budget.allows(pass) {
        ctx.request_repaint();
        return false;
    }
    let started = Instant::now();
    let resized = resize();
    let budget = budget.record(pass, started.elapsed());
    ctx.data_mut(|data| data.insert_temp(id, budget));
    if !resized {
        ctx.request_repaint();
    }
    resized
}

/// Leaves no budget for another resize in this pass.
#[cfg(test)]
pub(crate) fn spend_frame_resize_budget(ctx: &Context) {
    let spent = FrameResizeBudget::default().record(ctx.cumulative_pass_nr(), FRAME_RESIZE_BUDGET);
    let id = budget_id(ctx);
    ctx.data_mut(|data| data.insert_temp(id, spent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_resize_of_a_pass_runs_even_after_a_slow_pass() {
        let slow = FrameResizeBudget::default().record(4, Duration::from_millis(40));
        assert!(!slow.allows(4));
        assert!(slow.allows(5));
    }

    #[test]
    fn a_pass_resizes_until_its_budget_is_spent() {
        let budget = FrameResizeBudget::default().record(7, Duration::from_millis(3));
        assert!(budget.allows(7));
        let budget = budget.record(7, Duration::from_millis(5));
        assert!(!budget.allows(7), "8 ms spent leaves the rest to the next frame");
    }

    #[test]
    fn a_new_pass_starts_with_an_empty_budget() {
        let budget = FrameResizeBudget::default()
            .record(2, Duration::from_millis(30))
            .record(3, Duration::from_millis(1));
        assert_eq!(budget.spent, Duration::from_millis(1));
        assert!(budget.allows(3));
    }

    #[test]
    fn a_frame_defers_resizes_after_a_slow_one_and_runs_them_in_the_next() {
        use crate::test_egui::DiscardTextures;

        let ctx = Context::default();
        let mut ran = Vec::new();
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                for panel in 0..3 {
                    let ctx = ui.ctx();
                    let _ = resize_within_frame_budget(ctx, || {
                        ran.push(panel);
                        std::thread::sleep(Duration::from_millis(10));
                        true
                    });
                }
            })
            .discard_textures();
        assert_eq!(ran, vec![0], "one slow resize spends the frame");
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                assert!(resize_within_frame_budget(ui.ctx(), || {
                    ran.push(1);
                    true
                }));
            })
            .discard_textures();
        assert_eq!(ran, vec![0, 1]);
    }

    #[test]
    fn a_grid_that_must_wait_asks_for_another_frame() {
        use crate::test_egui::DiscardTextures;

        for waits in [false, true] {
            let ctx = Context::default();
            for _ in 0..3 {
                let _ = ctx.run_ui(egui::RawInput::default(), |_| {}).discard_textures();
            }
            assert!(!ctx.has_requested_repaint());
            let _ = ctx
                .run_ui(egui::RawInput::default(), |ui| {
                    assert_eq!(resize_within_frame_budget(ui.ctx(), || !waits), !waits);
                })
                .discard_textures();
            assert_eq!(ctx.has_requested_repaint(), waits);
        }
    }
}
