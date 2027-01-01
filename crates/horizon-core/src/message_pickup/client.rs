//! The side of the work hook.

use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{ANSWER_BOUND, PickupAnswer, PickupCall, PickupCarrier, socket_folder};
use crate::agent_work::GROK_FOLLOW_UP_ENV;
use crate::panel::PanelKind;
use crate::panel_holder::connect_with_read_timeout;

/// The agent gets this time to read the typed Enter before its hook ends. On a busy computer, Claude Code 2.1.358 needed
/// 240 ms. When the agent needs more time, it reads the messages at the step after this one.
const ENTER_SETTLE: Duration = Duration::from_millis(400);

/// Whether this process of an agent of `kind` reads a message in the middle of a turn. A Grok that Horizon started
/// before it had this function keeps a typed message until its turn ends.
#[must_use]
pub fn takes_messages_between_steps(kind: PanelKind) -> bool {
    PickupCarrier::of(kind).is_some()
        && (kind != PanelKind::Grok || std::env::var(GROK_FOLLOW_UP_ENV).is_ok_and(|value| value == "steer"))
}

/// Tell each Horizon of this home that the agent of `panel` takes messages between the steps of the turn that begins.
/// A person who writes during the first step then reads the correct time.
pub fn announce(home_root: &Path, panel: &str, owner: &str, kind: PanelKind) {
    let _ = ask_each(home_root, panel, owner, kind, true);
}

/// Let the Horizon that shows `panel` give its waiting messages to the agent. Returns the text that the hook must give
/// itself. A home without a socket, a late answer and an error give `None`.
#[must_use]
pub fn pick_up(home_root: &Path, panel: &str, owner: &str, kind: PanelKind) -> Option<String> {
    ask_each(home_root, panel, owner, kind, false)
}

fn ask_each(home_root: &Path, panel: &str, owner: &str, kind: PanelKind, announces: bool) -> Option<String> {
    let call = PickupCall {
        panel: panel.to_owned(),
        owner: owner.to_owned(),
        carrier: PickupCarrier::of(kind)?,
        announces,
    };
    let mut line = serde_json::to_vec(&call).ok()?;
    line.push(b'\n');
    let since = Instant::now();
    for entry in std::fs::read_dir(socket_folder(home_root)).ok()?.flatten() {
        let left = ANSWER_BOUND.saturating_sub(since.elapsed());
        if left.is_zero() {
            break;
        }
        match ask(&entry.path(), &line, left) {
            Ok(Some(PickupAnswer::Message(text))) => return Some(text),
            Ok(Some(PickupAnswer::Typed)) => {
                std::thread::sleep(ENTER_SETTLE);
                return None;
            }
            // Another Horizon of this home can have the messages.
            Ok(Some(PickupAnswer::Nothing) | None) | Err(_) => {}
        }
    }
    None
}

/// The answer of one Horizon, or `None` when it does not know the launch of this panel.
fn ask(socket: &Path, line: &[u8], bound: Duration) -> io::Result<Option<PickupAnswer>> {
    let mut stream = connect_with_read_timeout(socket, bound)?;
    stream.set_write_timeout(Some(bound))?;
    stream.write_all(line)?;
    let mut answer = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut answer)?;
    if !answer.ends_with('\n') {
        return Ok(None);
    }
    let answer = serde_json::from_str(&answer).map_err(io::Error::from)?;
    if matches!(answer, PickupAnswer::Message(_)) {
        // The messages leave the queue for good only with this line.
        stream.write_all(b"ok\n")?;
    }
    Ok(Some(answer))
}
