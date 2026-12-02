//! Main-window close behavior, keep-running hide/show lifecycle, and
//! background window-wake coordination.
//!
//! When the main window is hidden (`ViewportCommand::Visible(false)`), Horizon
//! keeps every terminal, agent, and session running, saves the current runtime
//! state, and refreshes its active session lease so a second `horizon` launch
//! on the same `HorizonHome` can wake and raise the window.
//!
//! Platform note: `ViewportCommand::Visible` maps to `winit::Window::set_visible`:
//! X11 unmaps/remaps the window (`XMapRaised`) and macOS orders it out/in,
//! whereas Wayland has no window-hide primitive (`set_visible` is a no-op). On
//! Wayland, closing the main window exits Horizon immediately. A window without
//! a held session lease (for example `--ephemeral`) never hides either because
//! a second launch cannot discover and wake it.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use egui::{Context, ViewportCommand};
use horizon_core::notify::Notice;
use horizon_core::window_wake::{self, Answer, KEEP_RUNNING_OFF, WINDOW_BUSY, WakeRequest};
use horizon_core::{RunningPrograms, WindowCloseSetting, WorkspaceId};

use super::HorizonApp;

/// Repaint/heartbeat cadence while the main window is hidden so the active
/// session lease stays fresh (leases expire after 15 s without refresh).
const LEASE_KEEPALIVE: Duration = Duration::from_secs(2);

/// One-time desktop notification sent on the first hide of a run.
const NOTICE: &str = "Horizon keeps running. Start Horizon again to show its window, and choose Quit Horizon in its \
                      menu to end it.";

/// Outcome chosen by the user in the close/quit confirmation modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum CloseAnswer {
    /// Hide the main window and keep all running programs alive.
    KeepRunning,
    /// End all running programs and exit Horizon.
    Quit,
    /// Keep the window open and change nothing.
    Cancel,
}

/// Active close or quit confirmation dialog waiting for user input.
pub(in crate::app) struct CloseAsk {
    /// Snapshot of running local programs captured when the request arrived.
    pub(in crate::app) running: RunningPrograms,
    /// `true` when triggered by `Menu > Quit Horizon`, `false` on window close.
    pub(in crate::app) from_menu: bool,
    /// Whether "Remember this choice" is checked.
    pub(in crate::app) remember: bool,
}

impl CloseAsk {
    fn new(running: RunningPrograms, from_menu: bool) -> Self {
        Self {
            running,
            from_menu,
            remember: false,
        }
    }
}

/// Per-run state for main-window close confirmation and hidden keep-running mode.
#[derive(Default)]
pub(in crate::app) struct KeepRunning {
    /// Whether the main window is currently hidden via `Visible(false)`.
    pub(in crate::app) hidden: bool,
    /// Active close or quit confirmation dialog, if any.
    pub(in crate::app) ask: Option<CloseAsk>,
    /// Whether the first-hide desktop notification has already been sent in this run.
    told: bool,
}

enum WakeJob {
    Claim {
        home_root: PathBuf,
        ctx: Context,
    },
    Answer {
        home_root: PathBuf,
        request: WakeRequest,
        answer: Answer,
    },
}

/// Off-UI-thread worker for reading, claiming, and answering window-wake files.
#[derive(Default)]
pub(in crate::app) struct WindowWakeWorker {
    tx: Option<Sender<WakeJob>>,
    rx: Option<Receiver<Vec<WakeRequest>>>,
    handle: Option<JoinHandle<()>>,
    claim_in_flight: bool,
}

impl WindowWakeWorker {
    fn ensure_started(&mut self) {
        if self.tx.is_some() {
            return;
        }
        let (job_tx, job_rx) = mpsc::channel::<WakeJob>();
        let (result_tx, result_rx) = mpsc::channel::<Vec<WakeRequest>>();
        match thread::Builder::new()
            .name("horizon-window-wake".to_owned())
            .spawn(move || run_wake_worker(&job_rx, &result_tx))
        {
            Ok(handle) => {
                self.tx = Some(job_tx);
                self.rx = Some(result_rx);
                self.handle = Some(handle);
            }
            Err(error) => tracing::warn!(%error, "could not start window-wake worker"),
        }
    }

    pub(in crate::app) fn is_claim_in_flight(&self) -> bool {
        self.claim_in_flight
    }

    fn request_claim(&mut self, home_root: PathBuf, ctx: Context) {
        if self.claim_in_flight {
            return;
        }
        self.ensure_started();
        if let Some(tx) = &self.tx
            && tx.send(WakeJob::Claim { home_root, ctx }).is_ok()
        {
            self.claim_in_flight = true;
        }
    }

    fn send_answer(&mut self, home_root: PathBuf, request: WakeRequest, answer: Answer) {
        self.ensure_started();
        if let Some(tx) = &self.tx {
            let _ = tx.send(WakeJob::Answer {
                home_root,
                request,
                answer,
            });
        }
    }

    fn poll_claimed(&mut self) -> Vec<WakeRequest> {
        let mut claimed = Vec::new();
        let Some(rx) = &self.rx else {
            return claimed;
        };
        loop {
            match rx.try_recv() {
                Ok(batch) => {
                    self.claim_in_flight = false;
                    claimed.extend(batch);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.claim_in_flight = false;
                    break;
                }
            }
        }
        claimed
    }
}

impl Drop for WindowWakeWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_wake_worker(job_rx: &Receiver<WakeJob>, result_tx: &Sender<Vec<WakeRequest>>) {
    while let Ok(job) = job_rx.recv() {
        match job {
            WakeJob::Claim { home_root, ctx } => {
                let claimed = match window_wake::claim(&home_root, window_wake::now_millis()) {
                    Ok(requests) => requests,
                    Err(error) => {
                        tracing::warn!(%error, "failed to claim window wake requests");
                        Vec::new()
                    }
                };
                let non_empty = !claimed.is_empty();
                if result_tx.send(claimed).is_err() {
                    return;
                }
                if non_empty {
                    ctx.request_repaint();
                }
            }
            WakeJob::Answer {
                home_root,
                request,
                answer,
            } => {
                if let Err(error) = window_wake::answer(&home_root, &request, &answer) {
                    tracing::warn!(%error, "failed to answer window wake request");
                }
            }
        }
    }
}

impl HorizonApp {
    /// Whether this window holds a confirmed persistent session lease on disk
    /// that a second `horizon` start can discover to wake it.
    pub(in crate::app) fn holds_session_lease(&self) -> bool {
        self.active_session
            .as_ref()
            .is_some_and(|session| session.persistent && session.lease_written)
    }

    /// Whether the platform toolkit supports hiding and re-showing the main
    /// window (`Visible(false)` / `Visible(true)`).
    #[cfg(target_os = "linux")]
    pub(in crate::app) fn platform_hides_windows(&self) -> bool {
        !self.observed_keyboard_inputs.is_wayland_backend()
    }

    #[cfg(not(target_os = "linux"))]
    pub(in crate::app) const fn platform_hides_windows(&self) -> bool {
        true
    }

    /// Whether this window can safely hide and be shown again by a second start.
    pub(in crate::app) fn can_hide_main_window(&self) -> bool {
        self.platform_hides_windows() && self.holds_session_lease()
    }

    /// Effective close policy for this window: Wayland quits immediately; a
    /// window without a session lease downgrades `KeepRunning` to `Ask`.
    fn close_choice(&self) -> WindowCloseSetting {
        let setting = self.template_config.features.when_window_closes;
        if !self.platform_hides_windows() {
            WindowCloseSetting::Quit
        } else if setting == WindowCloseSetting::KeepRunning && !self.holds_session_lease() {
            WindowCloseSetting::Ask
        } else {
            setting
        }
    }

    /// Whether a second plain `horizon` start should reveal this window instead
    /// of launching a separate window.
    pub(in crate::app) fn window_stays_open(&self) -> bool {
        self.close_choice() != WindowCloseSetting::Quit
    }

    /// Whether the main window is currently hidden in keep-running mode.
    pub(in crate::app) fn is_hidden_keep_running(&self) -> bool {
        self.keep_running.hidden
    }

    /// Whether a background window-wake claim is currently in flight.
    pub(in crate::app) fn window_wake_in_flight(&self) -> bool {
        self.window_wake.is_claim_in_flight()
    }

    /// Counts local running programs on the board.
    pub(in crate::app) fn running_programs(&self) -> RunningPrograms {
        self.board.running_programs()
    }

    /// Handles a close request on the main window: hides, exits, or opens the
    /// close confirmation dialog.
    pub(in crate::app) fn close_main_window(&mut self, ctx: &Context) {
        if self.shutdown_progress.is_some() || self.pending_session_switch.is_some() || self.keep_running.ask.is_some()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            return;
        }
        self.pending_close_workspace_panels = None;
        if self.close_choice() == WindowCloseSetting::KeepRunning {
            self.hide_main_window(ctx);
            return;
        }
        // Keep the viewport alive while asking or flushing shutdown state.
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        let running = self.running_programs();
        if self.close_choice() == WindowCloseSetting::Ask && !running.is_empty() {
            if self.keep_running.hidden {
                self.show_main_window(ctx);
            }
            self.keep_running.ask = Some(CloseAsk::new(running, false));
        } else {
            self.begin_shutdown();
        }
    }

    /// Handles `Menu > Quit Horizon`: asks when local programs are running,
    /// otherwise exits immediately.
    pub(in crate::app) fn request_quit(&mut self) {
        if self.shutdown_progress.is_some() {
            return;
        }
        let running = self.running_programs();
        if running.is_empty() {
            self.begin_shutdown();
        } else {
            self.keep_running.ask = Some(CloseAsk::new(running, true));
        }
    }

    /// Applies the user's answer to the close/quit confirmation modal.
    pub(in crate::app) fn answer_close_ask(&mut self, ctx: &Context, answer: CloseAnswer) {
        let Some(ask) = self.keep_running.ask.take() else {
            return;
        };
        let remembered = match answer {
            CloseAnswer::KeepRunning => WindowCloseSetting::KeepRunning,
            CloseAnswer::Quit => WindowCloseSetting::Quit,
            CloseAnswer::Cancel => WindowCloseSetting::Ask,
        };
        if ask.remember && answer != CloseAnswer::Cancel && self.can_hide_main_window() {
            let _ = self.persist_config_change("features.when_window_closes", |config| {
                config.features.when_window_closes = remembered;
            });
        }
        match answer {
            CloseAnswer::KeepRunning => {
                if self.can_hide_main_window() {
                    self.hide_main_window(ctx);
                }
            }
            CloseAnswer::Quit => self.begin_shutdown(),
            CloseAnswer::Cancel => {}
        }
    }

    /// Hides the main window while keeping all running programs and the session
    /// lease alive.
    pub(in crate::app) fn hide_main_window(&mut self, ctx: &Context) {
        let _ = self.drain_panel_output();
        let _ = self.auto_save_runtime_state();
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        self.keep_running.hidden = true;
        if !self.keep_running.told {
            self.keep_running.told = true;
            self.notifications.show(Notice::new(NOTICE));
        }
        self.keep_lease_of_hidden_window(ctx);
        // Schedule an immediate logic pass so `undrawn` arms terminal wakes as
        // soon as the window stops presenting.
        ctx.request_repaint();
    }

    /// Shows and focuses the main window again (e.g., on a second start).
    pub(in crate::app) fn show_main_window(&mut self, ctx: &Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.keep_running.hidden = false;
        ctx.request_repaint();
    }

    /// Keeps the session lease alive while the main window is hidden.
    pub(in crate::app) fn keep_lease_of_hidden_window(&mut self, ctx: &Context) {
        self.refresh_active_session_lease();
        self.poll_lease_answers();
        ctx.request_repaint_after(LEASE_KEEPALIVE);
    }

    /// Polls for claimed window-wake requests and dispatches a background claim
    /// when `has_pending_hint` indicates waiting request files.
    pub(in crate::app) fn poll_window_wake(&mut self, ctx: &Context, has_pending_hint: bool) {
        if !self.holds_session_lease() {
            return;
        }
        let home_root = self.session_store.home().root().to_path_buf();
        if has_pending_hint {
            self.window_wake.request_claim(home_root.clone(), ctx.clone());
        }
        let claimed = self.window_wake.poll_claimed();
        if claimed.is_empty() {
            return;
        }
        let busy = self.shutdown_progress.is_some() || self.pending_session_switch.is_some();
        let can_show = !busy && (self.keep_running.hidden || self.window_stays_open());
        if can_show {
            self.show_main_window(ctx);
        }
        for request in claimed {
            let reply = if busy {
                Answer::Refused {
                    reason: WINDOW_BUSY.to_owned(),
                }
            } else if can_show {
                Answer::Shown
            } else {
                Answer::Refused {
                    reason: KEEP_RUNNING_OFF.to_owned(),
                }
            };
            self.window_wake.send_answer(home_root.clone(), request, reply);
        }
    }

    /// Claims fresh window-wake requests on a background worker and answers each
    /// with [`KEEP_RUNNING_OFF`] because a headless home owns no window to show.
    pub(in crate::app) fn poll_headless_window_wake(&mut self, ctx: &Context, check_disk: bool) {
        if !self.holds_session_lease() {
            return;
        }
        let home_root = self.session_store.home().root().to_path_buf();
        if check_disk {
            self.window_wake.request_claim(home_root.clone(), ctx.clone());
        }
        for request in self.window_wake.poll_claimed() {
            let reason = if self.shutdown_progress.is_some() || self.pending_session_switch.is_some() {
                WINDOW_BUSY
            } else {
                KEEP_RUNNING_OFF
            };
            self.window_wake.send_answer(
                home_root.clone(),
                request,
                Answer::Refused {
                    reason: reason.to_owned(),
                },
            );
        }
    }

    /// Opens the over-window confirmation modal for closing all panels in a
    /// workspace. Empty workspaces need no confirmation.
    pub(in crate::app) fn request_close_workspace_panels(&mut self, workspace_id: WorkspaceId) {
        let has_panels = self
            .board
            .workspace(workspace_id)
            .is_some_and(|workspace| !workspace.panels.is_empty());
        if has_panels {
            self.pending_close_workspace_panels = Some(workspace_id);
        }
    }
}

mod ask;

#[cfg(test)]
mod tests;
