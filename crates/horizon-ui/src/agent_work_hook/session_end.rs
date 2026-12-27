//! The hook for the end of a session, which must answer also when the disk is slow.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use horizon_core::agent_work::HookInput;

use super::{HookContext, print_terminal_sequence};

/// Claude Code gives the hooks of a plugin 1.5 s at the end of a session, measured with version 2.1.358. After that it
/// reads no answer, and it clears all the same. The `timeout` of the plugin does not change this.
const LEDGER_LIMIT: Duration = Duration::from_secs(1);

/// Gives the event to the ledger in a second process, and the marker of a clear to Claude Code at the latest after
/// [`LEDGER_LIMIT`]. A thread is not sufficient: a process does not end while one of its threads waits for the disk.
///
/// Gives the exit status of the hook, or `None` when there is no second process and the input is not read.
pub(super) fn run(context: &HookContext) -> Option<i32> {
    // The second process starts first, so the ledger knows of this hook before the hook waits for its input.
    let mut ledger = Command::new(std::env::current_exe().ok()?)
        .arg("--agent-work-hook")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // The ledger refuses an empty input as it refuses one that is too long.
    let input = HookInput::read_bytes(context.kind, io::stdin().lock()).unwrap_or_default();
    let marker = context.clear_sequence(&input);

    let (stdin, stderr) = (ledger.stdin.take(), ledger.stderr.take());
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&input);
        }
        let mut errors = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut errors);
        }
        let _ = ended.send(errors);
    });
    let status = if let Ok(errors) = end.recv_timeout(LEDGER_LIMIT) {
        eprint!("{errors}");
        ledger.wait().ok().and_then(|status| status.code())
    } else {
        // It holds the lock of the record, and the same session can be open again before a late event. Nobody waits for
        // the end of the process.
        let _ = ledger.kill();
        eprintln!("agent work hook could not save evidence in time");
        None
    };
    if let Some(marker) = marker {
        print_terminal_sequence(&marker);
        return Some(0);
    }
    Some(status.unwrap_or(1))
}
