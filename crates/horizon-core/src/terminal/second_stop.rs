//! The second key of a Stop (CONV-355).
//!
//! `OpenCode` and Kilo Code answer the first Escape with "esc again to interrupt" and stop at the second one. Two
//! Escapes in one write count as one key there, so the second one goes out on its own a moment later.
//!
//! Grok stops at the first Ctrl+C, but asks first when agents of its own run. A second Ctrl+C says yes. It goes out only
//! while the reports of Grok still show an open turn: the same key to an idle Grok starts to close it.

use std::time::Duration;

use horizon_conversation::AgentKind;

use super::{ReportedTurn, SyncTerminalHandle};

/// Measured: 50 ms between the two keys is enough, and both programs wait some seconds for the second one.
const SECOND_STOP_DELAY: Duration = Duration::from_millis(120);

/// Longer than the report of a stopped turn needs: the start of the hook program and one read of its ledger.
const GROK_STOP_REPORT: Duration = Duration::from_millis(1_500);

/// The second key for a working agent of `kind`, and how long after the first one it goes out.
const fn second_key(kind: AgentKind) -> Option<(Duration, &'static [u8])> {
    match kind {
        AgentKind::OpenCode | AgentKind::KiloCode => Some((SECOND_STOP_DELAY, b"\x1b")),
        AgentKind::Grok => Some((GROK_STOP_REPORT, b"\x03")),
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Pi => None,
    }
}

impl SyncTerminalHandle {
    /// Complete a Stop of a working agent after its first key went out as input `typed`, see
    /// [`SyncTerminalHandle::input_count`]. No key goes out when somebody typed since.
    pub(crate) fn finish_stop(&self, kind: AgentKind, typed: u64) {
        let Some((delay, key)) = second_key(kind) else {
            return;
        };
        let terminal = self.clone();
        let second_key = move || {
            std::thread::sleep(delay);
            if kind != AgentKind::Grok || terminal.reported_turn() == Some(ReportedTurn::Works) {
                let _ = terminal.write_input_if_untouched(typed, key);
            }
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

    use super::super::{Terminal, TerminalSpawnOptions, TurnReport};
    use super::*;

    fn stopped(kind: AgentKind, typed_between: Option<&[u8]>, turn: Option<ReportedTurn>) -> Vec<Vec<u8>> {
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; printf READY; exec sleep 30".into()],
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
        let started = Instant::now();
        // Ctrl+C ends the shell until its terminal is raw.
        while !terminal.last_lines_text(7).contains("READY") {
            assert!(started.elapsed() < Duration::from_secs(10), "the terminal is not raw");
            std::thread::sleep(Duration::from_millis(5));
        }
        terminal.note_turn_report(turn.map(|turn| TurnReport {
            turn,
            updated_at_millis: 1,
        }));
        let (delay, key) = second_key(kind).unwrap_or((SECOND_STOP_DELAY, b"\x1b"));
        let writes = Arc::new(Mutex::new(Vec::<(Vec<u8>, Instant)>::new()));
        let seen = Arc::clone(&writes);
        let away = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, at| {
            seen.lock().expect("writes").push((bytes.to_vec(), at));
        }));
        let typed = away.write_counted_input(key).expect("the first key");
        away.finish_stop(kind, typed);
        if let Some(bytes) = typed_between {
            assert!(away.write_input(bytes));
        }
        std::thread::sleep(delay + SECOND_STOP_DELAY * 3);
        let _ = terminal.shutdown_with_timeout(Duration::from_secs(2));
        let writes = writes.lock().expect("writes");
        if let [(_, first), (second_bytes, second)] = writes.as_slice()
            && second_bytes == key
        {
            assert!(second.duration_since(*first) >= delay, "{kind:?}");
        }
        writes.iter().map(|(bytes, _)| bytes.clone()).collect()
    }

    #[test]
    fn a_stop_writes_a_second_escape_only_for_the_agents_that_need_it() {
        let escape = || b"\x1b".to_vec();
        for kind in [AgentKind::OpenCode, AgentKind::KiloCode] {
            assert_eq!(stopped(kind, None, None), [escape(), escape()], "{kind:?}");
            assert_eq!(
                stopped(kind, Some(b"text"), None),
                [escape(), b"text".to_vec()],
                "{kind:?}: somebody typed after the first key"
            );
        }
        for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy, AgentKind::Pi] {
            assert_eq!(stopped(kind, None, None), [escape()], "{kind:?}");
        }
    }

    #[test]
    fn grok_gets_a_second_key_only_while_it_still_reports_an_open_turn() {
        let key = || b"\x03".to_vec();
        for (turn, typed_between, sent) in [
            (Some(ReportedTurn::Works), None, vec![key(), key()]),
            (Some(ReportedTurn::Works), Some(b"n"), vec![key(), b"n".to_vec()]),
            (Some(ReportedTurn::Rests), None, vec![key()]),
            (Some(ReportedTurn::Asks), None, vec![key()]),
            (None, None, vec![key()]),
        ] {
            let typed_between = typed_between.map(<[u8; 1]>::as_slice);
            assert_eq!(stopped(AgentKind::Grok, typed_between, turn), sent, "{turn:?}");
        }
    }
}
