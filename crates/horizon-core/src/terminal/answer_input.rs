//! Which input can be the answer to a question of the program.

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// The bits of a mouse button code that mark motion and the wheel.
const MOTION_OR_WHEEL: u16 = 32 | 64;

/// Whether a person or a program can have sent `bytes` on purpose. Reports that a terminal sends by itself, pointer
/// motion and the wheel are not an answer. An unknown sequence can be one, because a key can send it.
pub(super) fn can_answer(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let Some(rest) = after_report(bytes) else {
            return true;
        };
        bytes = rest;
    }
    false
}

/// The input after the report that `bytes` starts with, or `None` when it starts with no report.
pub(super) fn after_report(bytes: &[u8]) -> Option<&[u8]> {
    match bytes {
        [ESC, b'[', b'I' | b'O', rest @ ..] => Some(rest),
        [ESC, b'[', b'M', button, position @ ..] => {
            // A position is one byte, or two in the UTF-8 form. It never holds an `ESC`.
            let end = position.iter().position(|byte| *byte == ESC).unwrap_or(position.len());
            let moves = u16::from(button.checked_sub(32)?) & MOTION_OR_WHEEL != 0;
            (moves && (2..=4).contains(&end)).then(|| position.split_at(end).1)
        }
        [ESC, b'[', sequence @ ..] => after_control_report(sequence),
        // The reply to a question about a color, the clipboard or the terminal.
        [ESC, b']' | b'P' | b'_', text @ ..] => {
            let end = text.iter().position(|byte| matches!(*byte, BEL | ESC))?;
            match text.split_at(end).1 {
                [BEL, rest @ ..] | [ESC, b'\\', rest @ ..] => Some(rest),
                _ => None,
            }
        }
        _ => None,
    }
}

/// As [`after_report`], for the part after `ESC [`.
fn after_control_report(sequence: &[u8]) -> Option<&[u8]> {
    let end = sequence.iter().position(|byte| (0x40..=0x7e).contains(byte))?;
    let (parameters, [last, rest @ ..]) = sequence.split_at(end) else {
        return None;
    };
    let report = match (parameters, last) {
        ([b'<', button @ ..], b'M' | b'm') => mouse_button(button)? & MOTION_OR_WHEEL != 0,
        // The position of the cursor. `F3` with a modifier has the same form.
        ([_, ..], b'R' | b'n' | b't') | ([b'?' | b'>' | b'=', ..], b'c') | ([b'?', ..], b'u') | ([.., b'$'], b'y') => {
            true
        }
        _ => false,
    };
    report.then_some(rest)
}

fn mouse_button(parameters: &[u8]) -> Option<u16> {
    let number = parameters.split(|byte| *byte == b';').next()?;
    std::str::from_utf8(number).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::can_answer;
    use crate::terminal::{Terminal, TerminalSpawnOptions};

    #[test]
    fn a_report_of_the_terminal_a_pointer_that_moves_and_the_wheel_are_no_answer() {
        for report in [
            b"\x1b[I".as_slice(),
            b"\x1b[O",
            b"\x1b[O\x1b[I",
            b"\x1b[12;40R",
            b"\x1b[?12;40R",
            b"\x1b[?6c",
            b"\x1b[>0;2600;1c",
            b"\x1b[0n",
            b"\x1b[?997;1n",
            b"\x1b[?2026;2$y",
            b"\x1b[?1u",
            b"\x1b[8;40;120t",
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07",
            b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b[?6c",
            b"\x1bP>|Terminal 1.0\x1b\\",
            // Motion without a button, motion with one, and the wheel.
            b"\x1b[<35;10;5M",
            b"\x1b[<32;10;5M",
            b"\x1b[<64;10;5M\x1b[<64;10;5M",
            b"\x1b[<85;10;5M",
            b"\x1b[M\x60\x2a\x25\x1b[M\x61\x2a\x25",
            b"\x1b[M\x43\x2a\x25",
            b"\x1b[M\x60\xc4\x80\xc4\x81",
        ] {
            assert!(!can_answer(report), "{:?}", String::from_utf8_lossy(report));
        }
        assert!(!can_answer(b""));
    }

    #[test]
    fn a_key_a_text_a_paste_and_a_click_can_be_an_answer() {
        for input in [
            b"1".as_slice(),
            b"\r",
            b"\x1b",
            b"\x1b[27u",
            b"\x1b[49;1u",
            b"\x1b[13;2u",
            b"\x1b[A",
            b"\x1bOA",
            b"\x1b[3~",
            b"\x1bP",
            b"\x1b]",
            b"\x1b[",
            b"\x1b[M",
            b"\x1b[200~\x1b[I\x1b[201~",
            b"make tide",
            b"\x1b[<0;10;5M",
            b"\x1b[<0;10;5m",
            b"\x1b[M\x20\x2a\x25",
            b"\x1b[M\x23\x2a\x25",
            // A report and then a key.
            b"\x1b[I1",
            b"\x1b[<64;10;5M\r",
            b"\x1b[?6c\x1b[B",
        ] {
            assert!(can_answer(input), "{:?}", String::from_utf8_lossy(input));
        }
    }

    /// The program asks for focus reports, for its cursor and for the terminal, and shows each byte that it receives.
    fn curious_program() -> Terminal {
        let script = "stty -echo raw; printf '\\033[?1004h\\033[6n\\033[c'; exec od -An -c";
        Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            rows: 20,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 20,
            window_id: 1,
            replay_bytes: Vec::new(),
            env: std::collections::HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("terminal")
    }

    #[test]
    fn a_live_terminal_that_reports_by_itself_gives_no_answer() {
        let mut terminal = curious_program();
        let started = Instant::now();
        while !terminal.take_answered_query()
            || !terminal
                .mode()
                .contains(alacritty_terminal::term::TermMode::FOCUS_IN_OUT)
        {
            assert!(started.elapsed() < Duration::from_secs(10), "the program never asked");
            std::thread::sleep(Duration::from_millis(10));
            terminal.process_events();
        }
        terminal.set_focused(true);
        terminal.set_focused(false);
        terminal.write_pointer_motion(b"\x1b[<35;10;5M");
        terminal.resize(24, 90, 8, 16);
        // The wheel sends arrow keys to a full-screen program, so only its source tells it apart.
        terminal.write_wheel(b"\x1bOA");
        let away = terminal.sync_handle();
        assert!(away.write_input(b"\x1b[I"));
        assert!(away.write_input(b"\x1b[<64;10;5M"));
        assert_eq!(terminal.answer_at_millis(), None);

        assert!(away.write_input(b"\x1b[B"));
        let first = terminal.answer_at_millis().expect("a key of an away device");
        std::thread::sleep(Duration::from_millis(5));
        terminal.write_wheel(b"\x1bOA");
        assert_eq!(terminal.answer_at_millis(), Some(first));
        terminal.write_input(b"1");
        assert!(terminal.answer_at_millis().expect("a key") > first);
        let _ = terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}
