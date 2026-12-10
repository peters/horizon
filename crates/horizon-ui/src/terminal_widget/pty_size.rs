//! Single PTY grid-sizing helper for all UI and headless panel lifecycle paths.
//!
//! Every caller that converts panel cells into PTY rows and columns routes
//! through [`resolve_panel_pty_grid`], [`apply_panel_pty_resize`], or
//! [`apply_start_request_pty_size`]. Precedence (mirrored away panel, then
//! remote Fit-to-This-Device lease, then local `features.conversation_pty_width`
//! policy) and the monotonic conversation-entry latch stay in `horizon-core`'s
//! [`Panel::pty_size_policy`] and [`horizon_core::resolve_pty_grid_size`].

use alacritty_terminal::event::WindowSize;
use horizon_core::{ConversationPtyWidthMode, Panel, StartRequest, TerminalGridSize, resolve_pty_grid_size};

/// Configuration inputs for conversation PTY sizing, threaded from
/// `FeaturesConfig` into [`resolve_panel_pty_grid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConversationPtyPolicy {
    pub(crate) conversation_view_enabled: bool,
    pub(crate) pty_width_mode: ConversationPtyWidthMode,
}

impl Default for ConversationPtyPolicy {
    fn default() -> Self {
        Self {
            conversation_view_enabled: false,
            pty_width_mode: ConversationPtyWidthMode::FollowPanel,
        }
    }
}

/// Which lifecycle surface requested a policy-resolved PTY resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelPtyResizeOrigin {
    /// Per-frame widget viewport sync (canvas, detached window, or fullscreen).
    Viewport,
    /// Drag-release immediate resize commit.
    DragCommit,
    /// Initial sizing for a new or restored panel before PTY spawn.
    PanelStart,
    /// Headless home periodic grid fit.
    HeadlessFit,
}

/// Target PTY grid size and the precedence tier that decided it.
///
/// Precedence order (owned by [`Panel::pty_size_policy`] and
/// [`horizon_core::resolve_pty_grid_size`]):
/// 1. [`Self::Mirrored`]: away device mirror panel (never resizes locally).
/// 2. [`Self::RemoteFitLease`]: active remote Fit-to-This-Device lease
///    (`resize_locked`; never resizes locally).
/// 3. [`Self::Local`]: local panel policy (`follow_panel` or `fixed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelPtyGridAction {
    Mirrored(TerminalGridSize),
    RemoteFitLease(TerminalGridSize),
    Local(TerminalGridSize),
}

/// Single entry point that resolves a panel's target PTY grid size from its
/// layout size in cells through [`Panel::pty_size_policy`] and
/// [`horizon_core::resolve_pty_grid_size`].
#[must_use]
pub(crate) fn resolve_panel_pty_grid(
    panel: &mut Panel,
    panel_cells: TerminalGridSize,
    pty_policy: ConversationPtyPolicy,
    resize_locked: bool,
) -> PanelPtyGridAction {
    let policy = panel.pty_size_policy(
        pty_policy.conversation_view_enabled,
        pty_policy.pty_width_mode,
        resize_locked,
    );
    let target = resolve_pty_grid_size(panel_cells, policy);
    if policy.mirror_dimensions.is_some() {
        PanelPtyGridAction::Mirrored(target)
    } else if policy.locked_dimensions.is_some() {
        PanelPtyGridAction::RemoteFitLease(target)
    } else {
        PanelPtyGridAction::Local(target)
    }
}

/// Apply a policy-resolved PTY resize to `panel`.
///
/// Returns `true` when the local policy owns the resize (neither mirrored nor
/// locked by a remote fit lease), and `false` otherwise.
pub(crate) fn apply_panel_pty_resize(
    panel: &mut Panel,
    action: PanelPtyGridAction,
    cell_width: u16,
    cell_height: u16,
    immediate: bool,
    origin: PanelPtyResizeOrigin,
) -> bool {
    let PanelPtyGridAction::Local(target) = action else {
        return false;
    };
    #[cfg(test)]
    let before = panel.terminal().map(|t| (t.rows(), t.cols(), t.pty_resize_count()));
    if immediate {
        panel.resize_immediately(target.rows, target.cols, cell_width, cell_height);
    } else {
        panel.resize(target.rows, target.cols, cell_width, cell_height);
    }
    #[cfg(test)]
    pty_resize_audit::record(panel, cell_width, cell_height, immediate, origin, before);
    #[cfg(not(test))]
    let _ = origin;
    true
}

/// Apply a policy-resolved PTY size to a waiting panel and its [`StartRequest`]
/// before the coordination worker spawns the PTY.
pub(crate) fn apply_start_request_pty_size(
    request: &mut StartRequest,
    panel: &mut Panel,
    action: PanelPtyGridAction,
    cell_width: u16,
    cell_height: u16,
    origin: PanelPtyResizeOrigin,
) {
    let PanelPtyGridAction::Local(target) = action else {
        return;
    };
    #[cfg(test)]
    let before = panel.terminal().map(|t| (t.rows(), t.cols(), t.pty_resize_count()));
    request.size_to_panel(
        panel,
        WindowSize {
            num_lines: target.rows,
            num_cols: target.cols,
            cell_width,
            cell_height,
        },
    );
    #[cfg(test)]
    pty_resize_audit::record(panel, cell_width, cell_height, true, origin, before);
    #[cfg(not(test))]
    let _ = origin;
}

#[cfg(test)]
pub(crate) mod pty_resize_audit {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use horizon_core::{Panel, PanelId};

    use super::PanelPtyResizeOrigin;

    /// One `Msg::Resize` dispatched to a panel's PTY through the single policy helper.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct RecordedPtyResize {
        pub(crate) panel_id: PanelId,
        pub(crate) rows: u16,
        pub(crate) cols: u16,
        pub(crate) cell_width: u16,
        pub(crate) cell_height: u16,
        pub(crate) immediate: bool,
        pub(crate) origin: PanelPtyResizeOrigin,
    }

    #[derive(Default)]
    struct State {
        next_token: u64,
        active_token: Option<u64>,
        messages: Vec<RecordedPtyResize>,
        armed_pending: HashMap<PanelId, RecordedPtyResize>,
        accounted_total: HashMap<PanelId, u64>,
        last_cell_size: HashMap<PanelId, (u16, u16)>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
    }

    /// Scoped per-thread recorder of helper-originated PTY resizes.
    pub(crate) struct PtyResizeAuditGuard {
        token: u64,
    }

    impl PtyResizeAuditGuard {
        pub(crate) fn start() -> Self {
            let token = STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                state.next_token = state.next_token.wrapping_add(1);
                let token = state.next_token;
                state.active_token = Some(token);
                state.messages.clear();
                state.armed_pending.clear();
                state.accounted_total.clear();
                state.last_cell_size.clear();
                token
            });
            Self { token }
        }

        pub(crate) fn track_panel(&self, panel: &Panel) {
            let count = panel.terminal().map_or(0, horizon_core::Terminal::pty_resize_count);
            STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                assert_eq!(state.active_token, Some(self.token), "stale PtyResizeAuditGuard");
                state.messages.retain(|msg| msg.panel_id != panel.id);
                state.accounted_total.insert(panel.id, count);
                state.armed_pending.remove(&panel.id);
                state.last_cell_size.remove(&panel.id);
            });
        }

        pub(crate) fn sync_panel(&self, panel: &Panel) -> Result<u64, String> {
            let Some(terminal) = panel.terminal() else {
                return Ok(0);
            };
            let (rows, cols, current_count) = (terminal.rows(), terminal.cols(), terminal.pty_resize_count());
            STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                assert_eq!(state.active_token, Some(self.token), "stale PtyResizeAuditGuard");
                let mut accounted = *state.accounted_total.entry(panel.id).or_insert(0);
                if current_count == accounted + 1
                    && let Some(pending) = state.armed_pending.get(&panel.id).copied()
                    && (pending.rows, pending.cols) == (rows, cols)
                {
                    state.armed_pending.remove(&panel.id);
                    state.messages.push(pending);
                    accounted = current_count;
                    state.accounted_total.insert(panel.id, accounted);
                }
                if current_count != accounted {
                    return Err(format!(
                        "panel {} had {} PTY resize(s), but only {} went through the single helper (unaccounted={})",
                        panel.id.0,
                        current_count,
                        accounted,
                        current_count.saturating_sub(accounted),
                    ));
                }
                Ok(current_count)
            })
        }

        pub(crate) fn take_messages_for(&self, panel: &Panel) -> Vec<RecordedPtyResize> {
            self.sync_panel(panel)
                .expect("all PTY resizes must route through the single helper");
            STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                let mut taken = Vec::new();
                state.messages.retain(|msg| {
                    if msg.panel_id == panel.id {
                        taken.push(*msg);
                        false
                    } else {
                        true
                    }
                });
                taken
            })
        }
    }

    impl Drop for PtyResizeAuditGuard {
        fn drop(&mut self) {
            STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                if state.active_token == Some(self.token) {
                    state.active_token = None;
                    state.messages.clear();
                    state.armed_pending.clear();
                    state.accounted_total.clear();
                    state.last_cell_size.clear();
                }
            });
        }
    }

    pub(super) fn record(
        panel: &Panel,
        cell_width: u16,
        cell_height: u16,
        immediate: bool,
        origin: PanelPtyResizeOrigin,
        before: Option<(u16, u16, u64)>,
    ) {
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            if state.active_token.is_none() {
                return;
            }
            let Some((prev_rows, prev_cols, prev_count)) = before else {
                return;
            };
            let Some(terminal) = panel.terminal() else {
                return;
            };
            let (new_rows, new_cols, new_count) = (terminal.rows(), terminal.cols(), terminal.pty_resize_count());
            let accounted = *state.accounted_total.entry(panel.id).or_insert(prev_count);
            if prev_count == accounted + 1
                && let Some(pending) = state.armed_pending.get(&panel.id).copied()
                && (pending.rows, pending.cols) == (prev_rows, prev_cols)
            {
                state.armed_pending.remove(&panel.id);
                state.messages.push(pending);
                state.accounted_total.insert(panel.id, prev_count);
            }
            let prev_cell_size = state.last_cell_size.insert(panel.id, (cell_width, cell_height));
            let cell_changed = prev_cell_size.is_some_and(|prev| prev != (cell_width, cell_height));
            let delta = new_count.saturating_sub(prev_count);
            if delta > 0 {
                state.armed_pending.remove(&panel.id);
                for _ in 0..delta {
                    state.messages.push(RecordedPtyResize {
                        panel_id: panel.id,
                        rows: new_rows,
                        cols: new_cols,
                        cell_width,
                        cell_height,
                        immediate,
                        origin,
                    });
                }
                if let Some(total) = state.accounted_total.get_mut(&panel.id) {
                    *total = total.saturating_add(delta);
                }
            } else if !immediate && ((new_rows, new_cols) != (prev_rows, prev_cols) || cell_changed) {
                state.armed_pending.insert(
                    panel.id,
                    RecordedPtyResize {
                        panel_id: panel.id,
                        rows: new_rows,
                        cols: new_cols,
                        cell_width,
                        cell_height,
                        immediate: false,
                        origin,
                    },
                );
            }
        });
    }
}
