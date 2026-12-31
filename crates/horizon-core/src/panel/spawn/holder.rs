//! The holder that runs the program of an agent panel.
//!
//! An agent program that a person keeps through a restart runs in a holder of this
//! computer, and the terminal of its panel attaches to the socket of that holder
//! instead of starting the program in the process of Horizon. The decision runs on
//! the coordination worker: a start and a link both wait.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use horizon_pty_tap::frames::MAX_REPLAY_BYTES;

use crate::agent_work::{WORK_KIND_CLAUDE, WORK_KIND_ENV, WORK_OWNER_ENV, WorkStore};
use crate::panel_holder::{self, Hello, HolderError, Launch, Linked};
use crate::{HorizonHome, PanelKind};

/// The longest time that a new holder waits for the holder of the program that a
/// restart ended to go.
const CLEAR_BOUND: Duration = Duration::from_secs(5);
/// The pause between two probes of that wait.
const WAIT_PAUSE: Duration = Duration::from_millis(10);

/// The wait between the two sizes of an attach to a program of `kind`.
///
/// Pi keeps its conversation in the scrollback and draws all of it again when it
/// sees a new size. A full ring lost the start of that conversation: the working
/// animation of Pi alone fills it. A ring below its limit holds everything.
pub(in crate::panel) fn repaint_pause(kind: PanelKind, replay: &[u8]) -> Duration {
    if kind == PanelKind::Pi && replay.len() >= MAX_REPLAY_BYTES {
        panel_holder::REPAINT_PAUSE
    } else {
        Duration::ZERO
    }
}

/// Whether a panel with these properties runs its program in a holder: a local
/// agent panel that is neither an SSH terminal nor a remote machine terminal.
pub(in crate::panel) fn may_hold(kind: PanelKind, has_ssh: bool, has_machine: bool) -> bool {
    kind.is_agent() && !has_ssh && !has_machine
}

/// The link to the holder of a restored panel whose program still runs, and the
/// line that a holder which answers no link leaves for the person.
/// The caller judged that this panel may attach to a holder.
pub(in crate::panel) fn attached(home: &HorizonHome, local_id: &str) -> (Option<Linked>, Option<String>) {
    match panel_holder::linked(home, local_id) {
        Ok(link) => (link, None),
        Err(error) => (None, Some(notice(&error))),
    }
}

/// Put the launch of the program that still runs in the holder of a Claude Code panel into `env`.
///
/// The environment of the program is in no other place that this Horizon can read. The work ledger got the same launch
/// owner before the program started, and a new launch of the panel replaces it. Without a record, the panel shows the
/// output of its program without the parts that need the owner.
pub(in crate::panel) fn restore_launch_env(home: &HorizonHome, local_id: &str, env: &mut HashMap<String, String>) {
    match WorkStore::new(home.root()).read_report(local_id) {
        Ok(Some(record)) if record.kind == PanelKind::Claude => {
            env.insert(WORK_KIND_ENV.to_owned(), WORK_KIND_CLAUDE.to_owned());
            env.insert(WORK_OWNER_ENV.to_owned(), record.owner_token);
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "the launch owner of a kept program is not readable"),
    }
}

/// The link to the new holder that starts `launch`, once the holder of the program
/// before is gone. The caller judged that this panel runs its program in a holder.
pub(in crate::panel) fn started_here(home: &HorizonHome, launch: &Launch) -> (Option<Linked>, Option<String>) {
    started_within(home, launch, CLEAR_BOUND)
}

/// The same link once the holder of the program before is gone, or `bound` passed.
fn started_within(home: &HorizonHome, launch: &Launch, bound: Duration) -> (Option<Linked>, Option<String>) {
    let deadline = Instant::now() + bound;
    loop {
        match panel_holder::probe(home, &launch.local_id) {
            Ok(None) => break,
            _ if Instant::now() < deadline => thread::sleep(WAIT_PAUSE),
            Err(error) => return (None, Some(notice(&error))),
            Ok(Some(_)) => {
                return (
                    None,
                    Some(notice(&HolderError::AlreadyServing(launch.local_id.clone().into()))),
                );
            }
        }
    }
    match start_holder(home, launch).and_then(|_| panel_holder::linked(home, &launch.local_id)) {
        Ok(Some(link)) => (Some(link), None),
        Ok(None) => (
            None,
            Some(notice(&HolderError::NoAnswer(launch.local_id.clone().into()))),
        ),
        Err(error) => (None, Some(notice(&error))),
    }
}

/// Starts the holder of `launch` on a thread of a test, which starts no process.
#[cfg(test)]
fn start_holder(home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    panel_holder::serve_on_a_thread(home, launch)
}

/// Starts the holder of `launch` as a process of this computer.
#[cfg(not(test))]
fn start_holder(home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    panel_holder::start(home, launch)
}

/// The one line that a panel says when a holder cannot serve it.
fn notice(error: &HolderError) -> String {
    format!("This program runs in this window and ends with Horizon: {error}.\r\n")
}

#[cfg(test)]
mod tests;
