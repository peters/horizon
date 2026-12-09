//! Execution driver for [`super::clone_step::CloneStepController`].
//!
//! Keeps all worker-thread handle polling in one place so `clone_step.rs`
//! focuses on rendering and state transitions.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::dir_search;
#[cfg(test)]
use horizon_core::repo_clone::CloneJobOptions;
use horizon_core::repo_clone::flow::{CloneEffect, CloneStepEvent};
use horizon_core::repo_clone::{CloneJob, DestinationError, DestinationState, check_destination};

pub(super) const DEST_CHECK_DEBOUNCE: Duration = Duration::from_millis(120);

type DestinationCheckResult = (PathBuf, Result<DestinationState, DestinationError>);

pub(super) struct LocalCloneDriver {
    pending_check: Option<(PathBuf, Instant)>,
    check_rx: Option<mpsc::Receiver<DestinationCheckResult>>,
    clone_job: Option<CloneJob>,
    repaint_ctx: Option<Context>,
    #[cfg(test)]
    suppress_effects_for_test: bool,
    #[cfg(test)]
    git_program_for_test: Option<PathBuf>,
}

pub(super) enum CloneDriver {
    Local(LocalCloneDriver),
}

impl CloneDriver {
    pub(super) fn new_local(
        repaint_ctx: Option<Context>,
        #[cfg(test)] suppress_effects_for_test: bool,
        #[cfg(test)] git_program_for_test: Option<PathBuf>,
    ) -> Self {
        Self::Local(LocalCloneDriver {
            pending_check: None,
            check_rx: None,
            clone_job: None,
            repaint_ctx,
            #[cfg(test)]
            suppress_effects_for_test,
            #[cfg(test)]
            git_program_for_test,
        })
    }

    pub(super) fn set_repaint_ctx_if_none(&mut self, ctx: &Context) {
        let Self::Local(local) = self;
        if local.repaint_ctx.is_none() {
            local.repaint_ctx = Some(ctx.clone());
        }
    }

    pub(super) fn abbreviate_path(&self, path: &Path) -> String {
        let Self::Local(_) = self;
        dir_search::abbreviate_home(path)
    }

    pub(super) fn parse_destination_input(&self, raw: &str) -> PathBuf {
        let Self::Local(_) = self;
        let trimmed = raw.trim();
        if trimmed == "~" || trimmed.starts_with("~/") {
            dir_search::expand_tilde(trimmed)
        } else {
            PathBuf::from(trimmed)
        }
    }

    pub(super) fn cancel_local_only(&mut self) {
        let Self::Local(local) = self;
        if let Some(job) = local.clone_job.take() {
            job.cancel();
        }
        local.pending_check = None;
        local.check_rx = None;
    }

    pub(super) fn cancel_local_and_wait(&mut self, timeout: Duration) -> bool {
        let Self::Local(local) = self;
        local.pending_check = None;
        local.check_rx = None;
        local
            .clone_job
            .take()
            .is_none_or(|mut job| job.cancel_and_wait_for(timeout))
    }

    pub(super) fn run_effect(&mut self, effect: CloneEffect, debounce_check: bool, now: Instant) {
        let Self::Local(local) = self;
        local.run_effect(effect, debounce_check, now);
    }

    pub(super) fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<CloneStepEvent> {
        let Self::Local(local) = self;
        local.poll(ctx, now)
    }
}

impl LocalCloneDriver {
    fn run_effect(&mut self, effect: CloneEffect, debounce_check: bool, now: Instant) {
        #[cfg(test)]
        if self.suppress_effects_for_test {
            if matches!(effect, CloneEffect::CancelClone) {
                if let Some(job) = self.clone_job.take() {
                    job.cancel();
                }
                self.pending_check = None;
                self.check_rx = None;
            }
            return;
        }

        match effect {
            CloneEffect::CheckDestination(path) => {
                if debounce_check {
                    self.pending_check = Some((path, now));
                } else {
                    self.pending_check = None;
                    self.start_destination_check(path);
                }
            }
            CloneEffect::StartClone { source, destination } => {
                self.pending_check = None;
                self.check_rx = None;
                #[cfg(test)]
                let job = if let Some(git_program) = &self.git_program_for_test {
                    CloneJob::start_with_options(
                        source,
                        destination,
                        CloneJobOptions {
                            git_program: Some(git_program.clone()),
                            ..CloneJobOptions::default()
                        },
                    )
                } else {
                    CloneJob::start(source, destination)
                };
                #[cfg(not(test))]
                let job = CloneJob::start(source, destination);
                self.clone_job = Some(job);
            }
            CloneEffect::CancelClone => {
                if let Some(job) = self.clone_job.take() {
                    job.cancel();
                }
                self.pending_check = None;
                self.check_rx = None;
            }
            CloneEffect::OpenWorkspace(_) => {}
        }
    }

    fn start_destination_check(&mut self, path: PathBuf) {
        let repaint = self.repaint_ctx.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = check_destination(&path);
            let _ = tx.send((path, result));
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
        self.check_rx = Some(rx);
    }

    fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<CloneStepEvent> {
        let mut events = Vec::new();

        if let Some((path, scheduled_at)) = &self.pending_check {
            let elapsed = now.saturating_duration_since(*scheduled_at);
            if elapsed >= DEST_CHECK_DEBOUNCE {
                let path = path.clone();
                self.pending_check = None;
                self.start_destination_check(path);
            } else {
                ctx.request_repaint_after(DEST_CHECK_DEBOUNCE.saturating_sub(elapsed));
            }
        }

        if let Some(rx) = &self.check_rx {
            match rx.try_recv() {
                Ok((path, result)) => {
                    self.check_rx = None;
                    events.push(CloneStepEvent::DestinationChecked { path, result });
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.check_rx = None;
                }
            }
        }

        let mut received_clone_event = false;
        while let Some(job) = &self.clone_job {
            match job.try_recv() {
                Ok(event) => {
                    received_clone_event = true;
                    events.push(CloneStepEvent::Clone(event));
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.clone_job = None;
                    break;
                }
            }
        }
        if received_clone_event {
            ctx.request_repaint();
        }

        events
    }
}
