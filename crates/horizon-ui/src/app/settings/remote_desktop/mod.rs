//! Device-local sharing outlives Settings, but never the window that owns the helper pipes.
mod view;
mod worker;

use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use egui::{Context, TextureHandle};
use horizon_core::personal_desktop::{Command, Failure, MAX_DEVICES, Mode, Reply};
use zeroize::Zeroizing;

use self::worker::{Event, Worker};

const INVITATION: Duration = Duration::from_mins(2);

#[derive(Default)]
enum Phase {
    #[default]
    Dormant,
    Starting,
    Offline,
    Idle,
    Enabling(Mode),
    Inviting,
    Scan(TextureHandle, Instant),
    Compare(Zeroizing<String>, Instant),
    Waiting,
}

impl Phase {
    fn expires(&self) -> Option<Instant> {
        match self {
            Self::Scan(_, end) | Self::Compare(_, end) => Some(*end),
            _ => None,
        }
    }

    fn inviting(&self) -> bool {
        matches!(self, Self::Inviting | Self::Scan(..) | Self::Compare(..))
    }
}

enum Confirmation {
    Remove(String),
    Disable,
}

#[derive(Clone, Copy)]
enum Problem {
    Missing,
    Closed,
    Host(Failure),
}

pub(in crate::app) struct RemoteDesktop {
    #[cfg(test)]
    pub(in crate::app) resume_requests: usize,
    worker: Option<Worker>,
    phase: Phase,
    problem: Option<Problem>,
    mode: Option<Mode>,
    devices: Vec<String>,
    active: Option<String>,
    confirmation: Option<Confirmation>,
    control: bool,
    name: String,
}

impl Default for RemoteDesktop {
    fn default() -> Self {
        Self {
            #[cfg(test)]
            resume_requests: 0,
            worker: None,
            phase: Phase::Dormant,
            problem: None,
            mode: None,
            devices: Vec::new(),
            active: None,
            confirmation: None,
            control: false,
            name: "My computer".into(),
        }
    }
}

impl RemoteDesktop {
    pub(in crate::app) fn resume(&mut self, ctx: &Context) {
        #[cfg(test)]
        {
            self.resume_requests += 1;
        }
        self.start(ctx, true);
    }

    fn start(&mut self, ctx: &Context, resume: bool) {
        if self.worker.is_some() || cfg!(test) {
            return;
        }
        *self = Self::default();
        self.worker = Worker::spawn(ctx.clone(), resume);
        if self.worker.is_some() {
            self.phase = Phase::Starting;
        } else {
            self.failed(Problem::Closed);
        }
    }

    fn failed(&mut self, problem: Problem) {
        *self = Self {
            phase: Phase::Offline,
            problem: Some(problem),
            ..Self::default()
        };
    }

    pub(in crate::app) fn poll(&mut self, ctx: &Context) {
        while let Some(worker) = &self.worker {
            match worker.events.try_recv() {
                Ok(Event::Dormant) => *self = Self::default(),
                Ok(Event::Missing) => self.failed(Problem::Missing),
                Ok(Event::Reply(reply, received)) => self.receive(ctx, reply, received),
                Err(TryRecvError::Empty) => break,
                Ok(Event::Closed) | Err(TryRecvError::Disconnected) => {
                    self.failed(self.problem.unwrap_or(Problem::Closed));
                }
            }
        }
        if self.phase.expires().is_some_and(|end| end <= Instant::now()) {
            self.send(Command::Cancel);
            self.problem = Some(Problem::Host(Failure::Expired));
        }
    }

    fn receive(&mut self, ctx: &Context, reply: Reply, received: Instant) {
        match reply {
            Reply::Off => {
                self.devices.clear();
                self.active = None;
                self.mode = None;
                self.control = false;
                self.phase = Phase::Waiting;
            }
            Reply::On(mode)
                if matches!(self.phase, Phase::Starting)
                    || matches!(self.phase, Phase::Enabling(requested) if mode == requested)
                    || self.mode == Some(mode) =>
            {
                // A recovered network sends the complete list again, ending with IDLE.
                self.mode = Some(mode);
                self.devices.clear();
                self.confirmation = None;
                self.problem = None;
                self.phase = Phase::Waiting;
            }
            Reply::Device(id) if self.devices.contains(&id) => {}
            Reply::Device(id) if self.devices.len() < MAX_DEVICES => self.devices.push(id),
            Reply::Removed(id) => self.devices.retain(|device| *device != id),
            Reply::Idle => {
                self.phase = Phase::Idle;
                self.active = None;
            }
            // Cancel and an already buffered invitation can cross on the two pipes.
            Reply::Qr(..) | Reply::Verify(_) if matches!(self.phase, Phase::Waiting) => {}
            Reply::Qr(mode, matrix) if matches!(self.phase, Phase::Inviting) && self.mode == Some(mode) => {
                self.phase = Phase::Scan(view::texture(ctx, &matrix), received + INVITATION);
            }
            Reply::Verify(number) => {
                if let Phase::Scan(_, end) = self.phase {
                    self.phase = Phase::Compare(number, end);
                } else {
                    self.failed(Problem::Closed);
                }
            }
            Reply::Active(id) if self.mode.is_some() && self.devices.contains(&id) => {
                self.active = Some(id);
                self.confirmation = None;
                self.problem = None;
            }
            Reply::Error(failure) => {
                self.problem = Some(Problem::Host(failure));
                self.phase = Phase::Waiting;
            }
            _ => self.failed(Problem::Closed),
        }
    }

    fn send(&mut self, command: Command) {
        self.confirmation = None;
        self.problem = None;
        self.phase = match command {
            Command::Enable(mode) => Phase::Enabling(mode),
            Command::Invite(_) => Phase::Inviting,
            _ => Phase::Waiting,
        };
        if !self.worker.as_ref().is_some_and(|worker| worker.send(command)) {
            self.failed(Problem::Closed);
        }
    }

    pub(super) fn leave(&mut self) {
        self.confirmation = None;
        if self.phase.inviting() {
            self.send(Command::Cancel);
        }
        if self.mode.is_none() && matches!(self.phase, Phase::Idle) {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests;
