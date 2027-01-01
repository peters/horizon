//! The second key of a Stop (CONV-355).
//!
//! `OpenCode` and Kilo Code answer the first Escape with "esc again to interrupt" and stop at the second one. Two
//! Escapes in one write count as one key there, so the second one goes out on its own a moment later.

use std::time::Duration;

use horizon_conversation::AgentKind;

use super::SyncTerminalHandle;

/// Measured: 50 ms between the two keys is enough, and both programs wait some seconds for the second one.
const SECOND_STOP_DELAY: Duration = Duration::from_millis(120);

/// Whether a working agent of `kind` stops only at a second Escape.
const fn stops_at_second_key(kind: AgentKind) -> bool {
    match kind {
        AgentKind::OpenCode | AgentKind::KiloCode => true,
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Grok | AgentKind::Pi => false,
    }
}

impl SyncTerminalHandle {
    /// Complete a Stop of a working agent after its first key went out as input `typed`, see
    /// [`SyncTerminalHandle::input_count`]. No key goes out when somebody typed since.
    pub(crate) fn finish_stop(&self, kind: AgentKind, typed: u64) {
        if !stops_at_second_key(kind) {
            return;
        }
        let terminal = self.clone();
        let second_key = move || {
            std::thread::sleep(SECOND_STOP_DELAY);
            let _ = terminal.write_input_if_untouched(typed, b"\x1b");
        };
        let started = std::thread::Builder::new()
            .name("horizon-second-stop".into())
            .spawn(second_key);
        if let Err(error) = started {
            tracing::warn!(%error, "the second key of a Stop did not go out");
        }
    }
}

impl super::Terminal {
    /// As [`SyncTerminalHandle::finish_stop`], directly after the first key of a Stop on this computer.
    pub fn finish_stop(&self, kind: AgentKind) {
        let terminal = self.sync_handle();
        terminal.finish_stop(kind, terminal.input_count());
    }

    /// How many inputs of a person or a program this process received.
    #[must_use]
    pub fn input_count(&self) -> u64 {
        self.output_wake.input_count()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::super::{Terminal, TerminalSpawnOptions};
    use super::*;

    fn stopped(kind: AgentKind, typed_between: Option<&[u8]>) -> Vec<Vec<u8>> {
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; exec sleep 30".into()],
            cwd: None,
            rows: 7,
            cols: 40,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 20,
            window_id: 1,
            replay_bytes: Vec::new(),
            env: std::collections::HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("terminal");
        let writes = Arc::new(Mutex::new(Vec::<(Vec<u8>, Instant)>::new()));
        let seen = Arc::clone(&writes);
        let away = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, at| {
            seen.lock().expect("writes").push((bytes.to_vec(), at));
        }));
        let typed = away.write_counted_input(b"\x1b").expect("the first key");
        away.finish_stop(kind, typed);
        if let Some(bytes) = typed_between {
            assert!(away.write_input(bytes));
        }
        std::thread::sleep(SECOND_STOP_DELAY * 4);
        let _ = terminal.shutdown_with_timeout(Duration::from_secs(2));
        let writes = writes.lock().expect("writes");
        if let [(_, first), (key, second)] = writes.as_slice()
            && key == b"\x1b"
        {
            assert!(second.duration_since(*first) >= SECOND_STOP_DELAY, "{kind:?}");
        }
        writes.iter().map(|(bytes, _)| bytes.clone()).collect()
    }

    #[test]
    fn a_stop_writes_a_second_escape_only_for_the_agents_that_need_it() {
        let escape = || b"\x1b".to_vec();
        for kind in [AgentKind::OpenCode, AgentKind::KiloCode] {
            assert_eq!(stopped(kind, None), [escape(), escape()], "{kind:?}");
            assert_eq!(
                stopped(kind, Some(b"text")),
                [escape(), b"text".to_vec()],
                "{kind:?}: somebody typed after the first key"
            );
        }
        for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy, AgentKind::Pi] {
            assert_eq!(stopped(kind, None), [escape()], "{kind:?}");
        }
    }
}
