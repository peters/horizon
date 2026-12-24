//! The saved agent settings around a model change: read before the first key and put back at the end, on a worker.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

use horizon_core::sync::{SavedSettings, SyncInputOutcome};

use super::{Failure, Flow, JobState, ModelSwitchJob, SETTINGS_TIMEOUT, refused};

pub(super) fn poll_capture(rx: Receiver<std::io::Result<SavedSettings>>, deadline: Instant, now: Instant) -> Flow {
    match rx.try_recv() {
        Ok(Ok(saved)) => Flow::Next(JobState::Ready(Some(saved))),
        Ok(Err(_)) | Err(TryRecvError::Disconnected) => refused("the home could not read the agent settings"),
        Err(TryRecvError::Empty) if now < deadline => Flow::Wait(JobState::Capturing(rx, deadline)),
        Err(TryRecvError::Empty) => refused("the agent settings did not answer in time"),
    }
}

impl ModelSwitchJob {
    /// End the change with `failure`. After a key went to the agent, the saved settings go back first, so that a
    /// half-done change never becomes the default for new sessions. Without a key the agent saved nothing, and a write
    /// could only remove what another program saved since the read.
    pub(super) fn fail(&mut self, saved: Option<SavedSettings>, failure: Failure, now: Instant) -> Flow {
        match saved.filter(|_| self.typed) {
            Some(saved) => self.start_restore(saved, Some(failure), now),
            None => Flow::Done(failure.0, failure.1),
        }
    }

    pub(super) fn start_restore(&mut self, saved: SavedSettings, failure: Option<Failure>, now: Instant) -> Flow {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("agent-settings-restore".into())
            .spawn(move || {
                let _ = tx.send(saved.restore());
            });
        match spawned {
            Ok(_) => Flow::Next(JobState::Restoring(rx, now + SETTINGS_TIMEOUT, failure)),
            Err(_) => self.restore_failed(failure),
        }
    }

    pub(super) fn poll_restore(
        &mut self,
        rx: Receiver<std::io::Result<()>>,
        deadline: Instant,
        failure: Option<Failure>,
        now: Instant,
    ) -> Flow {
        match rx.try_recv() {
            Ok(Ok(())) => match failure {
                Some((outcome, detail)) => Flow::Done(outcome, detail),
                None => Flow::Done(SyncInputOutcome::Delivered, String::new()),
            },
            Err(TryRecvError::Empty) if now < deadline => Flow::Wait(JobState::Restoring(rx, deadline, failure)),
            Ok(Err(_)) | Err(_) => self.restore_failed(failure),
        }
    }

    fn restore_failed(&mut self, failure: Option<Failure>) -> Flow {
        const NOT_PUT_BACK: &str = "the agent default could not be put back";
        // Another try would read the wrong default as the saved one, so no state of the agent excuses this end.
        self.refusal = None;
        match failure {
            Some((outcome, detail)) => Flow::Done(outcome, format!("{detail}; {NOT_PUT_BACK}")),
            None => refused(&format!("the model changed, but {NOT_PUT_BACK}")),
        }
    }
}
