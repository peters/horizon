//! The last check of a model change before its first key (SYNC-195, CONV-313): the live input line must be empty.
//!
//! The command clears the line before it types, so a text that is there would be lost.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::AgentKind;
use horizon_core::sync::SavedSettings;
use horizon_core::{
    AgentProcessLife, BackgroundWork, LiveInputLine, LiveLineVerdict, ModelSwitchRefusal, SyncTerminalHandle,
    WorkSource,
};

use super::{Flow, JobState, ModelSwitchJob, TICK, closed_failure, refused};
use crate::app::HorizonApp;

/// A command of another device stands in the line for a moment. A text that stays longer is a draft.
const LINE_READ_TIME: Duration = Duration::from_secs(1);

pub(super) struct LineRead {
    work: BackgroundWork,
    saved: Option<SavedSettings>,
    running: Option<Receiver<LiveInputLine>>,
    last: Option<LiveInputLine>,
    next_at: Instant,
    until: Instant,
}

impl LineRead {
    pub(super) fn new(saved: Option<SavedSettings>, now: Instant) -> Self {
        Self {
            work: BackgroundWork::new(),
            saved,
            running: None,
            last: None,
            next_at: now,
            until: now + LINE_READ_TIME,
        }
    }

    /// Take the answer of the worker when it is there.
    fn receive(&mut self, now: Instant) {
        let Some(running) = &self.running else { return };
        self.last = match running.try_recv() {
            Ok(line) => Some(line),
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return,
        };
        self.running = None;
        self.next_at = now + TICK;
    }

    /// Whether the last read still describes `terminal` and lets the command go out.
    fn lets_command_out(&self, terminal: &SyncTerminalHandle, now: Instant) -> bool {
        let Some(line) = self.last.as_ref().filter(|line| line.is_current(terminal)) else {
            return false;
        };
        match line.verdict() {
            LiveLineVerdict::Empty => true,
            // The line can show up a moment later. A screen where it never does keeps its model changes.
            LiveLineVerdict::NotFound => now >= self.until,
            LiveLineVerdict::Refused(_) => false,
        }
    }

    fn refusal(&self) -> ModelSwitchRefusal {
        match self.last.as_ref().map(LiveInputLine::verdict) {
            Some(LiveLineVerdict::Refused(reason)) => reason,
            _ => ModelSwitchRefusal::AgentBusy,
        }
    }

    fn start(
        &mut self,
        ctx: Option<&Context>,
        (kind, life): (AgentKind, AgentProcessLife),
        terminal: SyncTerminalHandle,
        now: Instant,
    ) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.cloned();
        let spawned = self.work.spawn(WorkSource::Sync, "agent-live-line", move |ticket| {
            let answer = LiveInputLine::read(kind, life, &terminal);
            ticket.finish(
                || tx.send(answer).is_ok(),
                || {
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                },
            );
        });
        match spawned {
            Ok(()) => self.running = Some(rx),
            Err(_) => self.next_at = now + TICK,
        }
    }
}

impl HorizonApp {
    /// Read the live line until it is empty, then go on to the first key in the same pass of the frame loop. When the
    /// time ends first, the change ends with the reason and the agent received nothing.
    pub(super) fn poll_line(
        &self,
        ctx: Option<&Context>,
        job: &mut ModelSwitchJob,
        mut read: LineRead,
        now: Instant,
    ) -> Flow {
        let live = self.board.panel(job.panel_id).and_then(|panel| {
            let kind = panel.kind.conversation_agent_kind()?;
            let terminal = panel.terminal()?;
            Some((
                (kind, AgentProcessLife::from_terminal(terminal)),
                terminal.sync_handle(),
            ))
        });
        let Some((agent, terminal)) = live else {
            let (outcome, detail) = closed_failure();
            return Flow::Done(outcome, detail);
        };
        read.receive(now);
        if read.lets_command_out(&terminal, now) {
            match self.take_baseline(job, read.saved.take(), now) {
                // The terminal is locked, so its screen may change: this read is used up.
                Flow::Wait(JobState::Ready(saved)) => {
                    read.saved = saved;
                    read.last = None;
                }
                flow => {
                    job.reads_line = false;
                    return flow;
                }
            }
        }
        if now >= read.until {
            let reason = read.refusal();
            job.refusal = Some(reason);
            return refused(reason.message());
        }
        if read.running.is_none() && now >= read.next_at {
            read.start(ctx, agent, terminal, now);
        }
        Flow::Wait(JobState::ReadingLine(read))
    }
}
