use std::sync::mpsc;

use alacritty_terminal::event::Event;

use super::RuntimeTitle;

/// A full holder ring may start anywhere in the output, including in an
/// escape sequence. Its length alone proves neither a cut nor a true start.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum ReplayStart {
    #[default]
    Ordinary,
    AtLimit,
    ControlFragment {
        len: usize,
        stamp: u64,
    },
}

impl ReplayStart {
    pub(crate) fn from_holder(bytes: &[u8]) -> Self {
        if bytes.len() != horizon_pty_tap::frames::MAX_REPLAY_BYTES {
            return Self::Ordinary;
        }
        let prefix = &bytes[..bytes.len().min(256)];
        let Some(fragment) = leading_style_fragment(prefix).or_else(|| leading_redraw_fragment(prefix)) else {
            return Self::AtLimit;
        };
        Self::ControlFragment {
            len: fragment.len(),
            stamp: stamp(fragment),
        }
    }

    pub(crate) const fn at_limit(self) -> bool {
        !matches!(self, Self::Ordinary)
    }

    /// Check the worker's copy. A redraw can replace the initial content
    /// before the first snapshot or while its row is still editable.
    pub(crate) fn matches_fragment(self, line: &str) -> bool {
        let Self::ControlFragment { len, stamp: expected } = self else {
            return false;
        };
        line.len() == len && stamp(line.as_bytes()) == expected
    }
}

fn stamp(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// A synchronized redraw can lose just the initial ESC. Require the cursor
/// controls and the closing sequence in the same short frame.
fn leading_redraw_fragment(prefix: &[u8]) -> Option<&[u8]> {
    const START: &[u8] = b"[?2026h";
    const SYNC: &[u8] = b"\x1b[?2026";
    let updates = prefix.strip_prefix(START)?.strip_prefix(b"\x1b[?25l")?;
    let end = updates.windows(SYNC.len()).position(|part| part == SYNC)?;
    let body = updates[..end].strip_suffix(b"\x1b[?25h")?;
    (body.starts_with(b"\x1b[") && updates.get(end + SYNC.len()) == Some(&b'l')).then_some(START)
}

/// Require a parameter tail, visible text and a second, intact style
/// sequence. Keep only a fingerprint of that run, never the replay text.
fn leading_style_fragment(prefix: &[u8]) -> Option<&[u8]> {
    let (run, next) = prefix.split_at(prefix.iter().position(|&b| b == 0x1b)?);
    let next = next.strip_prefix(b"\x1b[")?;
    let end = next.iter().position(|&b| b == b'm')?;
    if !next[..end]
        .iter()
        .all(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
    {
        return None;
    }
    let text = std::str::from_utf8(run).ok()?;
    let (params, body) = text.split_once('m')?;
    if !params.contains(';')
        || !params.split(';').all(|part| {
            (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()) && part.parse::<u8>().is_ok()
        })
        || body.trim().is_empty()
        || body.chars().any(char::is_control)
    {
        return None;
    }
    Some(text.trim_end_matches(' ').as_bytes())
}

#[derive(Default)]
pub(super) struct ReplayRestoreState {
    pub(super) title: RuntimeTitle,
}

pub(super) fn drain_replay_events(event_rx: &mpsc::Receiver<Event>) -> ReplayRestoreState {
    let mut state = ReplayRestoreState::default();

    while let Ok(event) = event_rx.try_recv() {
        match event {
            Event::Title(title) => state.title.apply_incoming(&title),
            Event::ResetTitle => state.title.reset(),
            Event::ClipboardStore(_, _)
            | Event::ClipboardLoad(_, _)
            | Event::ColorRequest(_, _)
            | Event::PtyWrite(_)
            | Event::TextAreaSizeRequest(_)
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange
            | Event::Wakeup
            | Event::Bell
            | Event::Exit
            | Event::ChildExit(_) => {}
        }
    }

    // Pinning is a live-session contract. Replay still prefers an in-stream
    // HORIZON_TITLE over later ordinary OSC 0 / ResetTitle, then releases the
    // pin so a restored panel does not ignore post-restart title updates.
    state.title.release_pin();
    state
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use alacritty_terminal::event::Event;
    use alacritty_terminal::sync::FairMutex;
    use alacritty_terminal::term::{self, Term};
    use alacritty_terminal::vte::ansi::Rgb;

    use super::drain_replay_events;
    use crate::terminal::support::replay_terminal_bytes;
    use crate::terminal::{TerminalDimensions, TerminalEventProxy, TerminalSshTrust};

    #[test]
    fn replaying_device_status_queries_emits_side_effect_events() {
        let (term, event_rx) = replay_test_term();

        replay_terminal_bytes(&term, b"\x1b[6n");

        let mut saw_cursor_report = false;
        while let Ok(event) = event_rx.try_recv() {
            if matches!(event, Event::PtyWrite(ref text) if text == "\x1b[1;1R") {
                saw_cursor_report = true;
                break;
            }
        }

        assert!(saw_cursor_report);
    }

    #[test]
    fn drain_replay_events_preserves_title_and_discards_side_effect_requests() {
        let formatter = |color: Rgb| format!("rgb:{:02x}/{:02x}/{:02x}", color.r, color.g, color.b);
        let (tx, rx) = mpsc::channel();

        // Populate the replay queue with the side-effect requests we need to drop.
        tx.send(Event::PtyWrite("\x1b[1;1R".to_string()))
            .expect("pty write event");
        tx.send(Event::ColorRequest(11, std::sync::Arc::new(formatter)))
            .expect("color request event");
        tx.send(Event::Title("restored title".to_string()))
            .expect("title event");

        let state = drain_replay_events(&rx);

        assert_eq!(state.title, super::RuntimeTitle::Open("restored title".to_string()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn drain_replay_events_keeps_horizon_title_over_later_ordinary_titles() {
        let (tx, rx) = mpsc::channel();

        tx.send(Event::Title("HORIZON_TITLE:set:PR comments".to_string()))
            .expect("horizon title event");
        tx.send(Event::Title(": horizon".to_string()))
            .expect("ordinary title event");
        tx.send(Event::ResetTitle).expect("reset title event");

        let state = drain_replay_events(&rx);

        assert_eq!(state.title, super::RuntimeTitle::Open("PR comments".to_string()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn replaying_osc_bytes_pins_horizon_title_over_later_ordinary_titles() {
        let (term, event_rx) = replay_test_term();

        replay_terminal_bytes(
            &term,
            b"\x1b]0;HORIZON_TITLE:set:PR comments: Docker lifecycle\x07\x1b]0;: horizon\x07",
        );

        let state = drain_replay_events(&event_rx);

        assert_eq!(
            state.title,
            super::RuntimeTitle::Open("PR comments: Docker lifecycle".to_string())
        );
    }

    #[test]
    fn terminal_reads_keep_text_when_a_multibyte_character_straddles_two_reads() {
        use alacritty_terminal::index::{Column, Line};
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

        // The next byte after a split 'ø' can be a whole letter before another 'ø'.
        let text = "sjøløve og blåbær";
        for split in 1..text.len() {
            let (term, _events) = replay_test_term();
            let mut terminal = term.lock();
            let mut parser = Processor::<StdSyncHandler>::default();
            let (first, rest) = text.as_bytes().split_at(split);
            parser.advance(&mut *terminal, first);
            parser.advance(&mut *terminal, rest);

            let row = &terminal.grid()[Line(0)];
            let visible: String = (0..text.chars().count()).map(|i| row[Column(i)].c).collect();
            assert_eq!(visible, text, "split at byte {split}");
        }
    }

    #[test]
    fn replaying_8200_kitty_keyboard_mode_pushes_keeps_terminal_alive() {
        let (term, _event_rx) = replay_test_term();
        let mut payload = Vec::with_capacity(8200 * 6 + 6);
        for _ in 0..8200 {
            payload.extend_from_slice(b"\x1b[>1u");
        }
        payload.extend_from_slice(b"alive\r\n");

        replay_terminal_bytes(&term, &payload);

        let locked = term.lock();
        assert!(
            locked
                .mode()
                .contains(alacritty_terminal::term::TermMode::DISAMBIGUATE_ESC_CODES),
            "terminal should retain Kitty keyboard mode after 8200 pushes"
        );
    }

    #[cfg(unix)]
    #[test]
    fn spawning_panel_with_8200_replayed_kitty_keyboard_pushes_stays_alive() {
        let mut payload = Vec::with_capacity(8200 * 6);
        for _ in 0..8200 {
            payload.extend_from_slice(b"\x1b[>1u");
        }

        let mut terminal = crate::terminal::Terminal::spawn(crate::terminal::TerminalSpawnOptions {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), "sleep 5".to_string()],
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 256,
            window_id: 99,
            replay_bytes: payload,
            env: std::collections::HashMap::new(),
            kitty_keyboard: true,
        })
        .expect("spawn terminal with 8200 replayed kitty mode pushes");

        assert!(
            !terminal.child_exited(),
            "panel should stay alive after replaying 8200 keyboard mode pushes"
        );
        terminal.end_program("kitty-replay-8200-test");
    }

    fn replay_test_term() -> (Arc<FairMutex<Term<TerminalEventProxy>>>, mpsc::Receiver<Event>) {
        let (event_tx, event_rx) = mpsc::channel();
        let dimensions = TerminalDimensions::new(24, 80);
        let config = term::Config {
            scrolling_history: 256,
            kitty_keyboard: true,
            ..term::Config::default()
        };

        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &dimensions,
            TerminalEventProxy::new(event_tx, Arc::default(), TerminalSshTrust::default()),
        )));

        (term, event_rx)
    }
}
