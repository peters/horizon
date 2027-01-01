//! An agent takes its waiting messages between two steps of a turn (`SYNC-255`).
//!
//! The work hook of an agent runs while the agent waits for it. It asks each Horizon of its home over a local socket
//! whether messages wait for its panel. The app thread then gives them through the input that the agent reads as the
//! words of its person, and the hook ends. Without an answer in time, each message stays in the queue.

mod client;
mod server;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::panel::PanelKind;
use crate::panel::conversation::PanelMessageQueueHandle;

pub use client::{announce, pick_up, takes_messages_between_steps};

/// How long a request waits for the app thread to begin with it.
const BEGIN_BOUND: Duration = Duration::from_millis(1200);
/// How long the app thread has from there to the Enter. The hook of Claude Code and Pi has 3 seconds in total.
const FINISH_BOUND: Duration = Duration::from_millis(800);
/// How long the hook waits in total, and how long one side waits for a line of the other side.
const ANSWER_BOUND: Duration = Duration::from_millis(2200);
const MAX_REQUEST_BYTES: u64 = 4 * 1024;

/// The private folder of the sockets, one socket for each Horizon that runs on this home.
fn socket_folder(home_root: &Path) -> PathBuf {
    home_root.join("pickup")
}

/// How the messages reach the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickupCarrier {
    /// Horizon types them into the agent, which reads them before its next step.
    Typed,
    /// The hook gives them to the agent as a message of its person.
    Hook,
}

impl PickupCarrier {
    /// The way in which an agent of `kind` reads the words of its person in the middle of a turn.
    #[must_use]
    pub const fn of(kind: PanelKind) -> Option<Self> {
        match kind {
            PanelKind::Claude | PanelKind::Codex | PanelKind::Pi | PanelKind::Grok => Some(Self::Typed),
            // Agy keeps a typed message until its turn ends.
            PanelKind::Agy => Some(Self::Hook),
            _ => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PickupCall {
    panel: String,
    owner: String,
    carrier: PickupCarrier,
    /// The agent only says that it asks for messages later in this turn.
    #[serde(default)]
    announces: bool,
}

/// What the app did with a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickupAnswer {
    /// Nothing waits, or the agent cannot take a message now.
    Nothing,
    /// The messages and their Enter went to the terminal of the agent.
    Typed,
    /// The text that the hook gives to the agent.
    Message(String),
}

/// What a connection of the server sends back.
enum Outcome {
    Answer(PickupAnswer),
    /// The messages `ids` leave the queue only when the hook has them.
    HandOver {
        queue: PanelMessageQueueHandle,
        ids: Vec<u64>,
        text: String,
    },
}

struct Request {
    carrier: PickupCarrier,
    since: Instant,
    begun: bool,
    outcome: Option<Outcome>,
}

#[derive(Default)]
struct DeskState {
    /// The panels for which a message waits, by their local ID.
    waiting: HashSet<String>,
    /// The panels whose agent asked at least one time.
    asked: HashSet<String>,
    requests: HashMap<String, Request>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<DeskState>,
    settled: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, DeskState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the app thread and the hooks of its agents meet. No method waits for a hook or for a file.
#[derive(Clone, Default)]
pub struct PickupDesk {
    shared: Arc<Shared>,
}

impl PickupDesk {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Serve the hooks of this home on threads of its own. `wake` runs when a request needs the app thread.
    /// Without the socket, each message goes out when its agent is done.
    pub fn serve(&self, home_root: PathBuf, wake: impl Fn() + Send + Sync + 'static) {
        server::start(Arc::clone(&self.shared), home_root, Arc::new(wake));
    }

    /// The panels for which a message waits now. A hook of another panel gets its answer without the app thread.
    pub fn set_waiting(&self, panels: HashSet<String>) {
        let mut state = self.shared.lock();
        if state.waiting != panels {
            state.waiting = panels;
        }
    }

    /// Whether the agent of `panel` asks for its messages between its steps.
    #[must_use]
    pub fn asks_between_steps(&self, panel: &str) -> bool {
        self.shared.lock().asked.contains(panel)
    }

    /// The open request of `panel` that nobody began with.
    #[must_use]
    pub fn open_request(&self, panel: &str, now: Instant) -> Option<PickupCarrier> {
        let state = self.shared.lock();
        let request = state.requests.get(panel)?;
        let open = !request.begun && now.saturating_duration_since(request.since) < BEGIN_BOUND;
        open.then_some(request.carrier)
    }

    /// Begin with the request of `panel`. Returns `false` when its hook does not wait any more.
    #[must_use]
    pub fn begin(&self, panel: &str) -> bool {
        let mut state = self.shared.lock();
        let Some(request) = state.requests.get_mut(panel).filter(|request| !request.begun) else {
            return false;
        };
        request.begun = true;
        true
    }

    /// The app wrote the Enter, or cannot do more: the hook of `panel` ends.
    pub fn finish(&self, panel: &str, answer: PickupAnswer) {
        self.settle(panel, Outcome::Answer(answer));
    }

    /// Give `text` to the hook of `panel`. The messages `ids` leave `queue` in the same moment, and they come back when
    /// the hook did not get them.
    pub fn hand_over(&self, panel: &str, queue: PanelMessageQueueHandle, ids: Vec<u64>, text: String) {
        self.settle(panel, Outcome::HandOver { queue, ids, text });
    }

    fn settle(&self, panel: &str, outcome: Outcome) {
        if let Some(request) = self.shared.lock().requests.get_mut(panel) {
            request.begun = true;
            request.outcome = Some(outcome);
        }
        self.shared.settled.notify_all();
    }
}
