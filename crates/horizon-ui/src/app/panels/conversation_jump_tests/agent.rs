//! A synthetic Claude Code program: it writes finished rows one time and draws
//! its live region (the running reply, the status row, the input field) again
//! for each change, with the cursor movement of the real program.

use std::fmt::Write as _;

const RULE_WIDTH: usize = 118;
/// Clear the screen, clear the scrollback and go home: Claude Code starts a
/// complete redraw with this when its live region outgrows the screen, after a
/// resize and after a compaction.
pub(super) const CLEAR_ALL: &str = "\x1b[2J\x1b[3J\x1b[H";

pub(super) struct Agent {
    /// Every row that the program wrote for good.
    pub(super) transcript: String,
    live_rows: usize,
}

impl Agent {
    pub(super) fn with_turns(turns: usize) -> Self {
        let mut transcript = String::from("\x1b[?2004h");
        for turn in 1..=turns {
            transcript.push_str(&finished_turn(turn));
        }
        Self {
            transcript,
            live_rows: 0,
        }
    }

    /// The bytes that bring a new terminal to the present state.
    pub(super) fn start(&mut self, live: &str) -> String {
        let region = self.region(live);
        format!("{}{region}", self.transcript)
    }

    /// Draw the live region again with `live` above the input field.
    pub(super) fn draw(&mut self, live: &str) -> String {
        self.commit("", live)
    }

    /// Write `finished` rows for good and draw the live region below them.
    pub(super) fn commit(&mut self, finished: &str, live: &str) -> String {
        let erase = self.erase();
        self.transcript.push_str(finished);
        let region = self.region(live);
        format!("{erase}{finished}{region}")
    }

    /// Clear everything and write the same transcript again.
    pub(super) fn redraw(&mut self, live: &str) -> String {
        format!("{CLEAR_ALL}{}", self.start(live))
    }

    /// Replace a card of `rows` line breaks with `finished` and the live region.
    pub(super) fn start_after(&mut self, rows: usize, finished: &str, live: &str) -> String {
        self.live_rows = rows + 1;
        self.commit(finished, live)
    }

    pub(super) fn erase(&self) -> String {
        if self.live_rows > 1 {
            format!("\x1b[{}A\r\x1b[J", self.live_rows - 1)
        } else {
            "\r\x1b[J".to_owned()
        }
    }

    fn region(&mut self, live: &str) -> String {
        let rule = "─".repeat(RULE_WIDTH);
        let region = format!("{live}{rule}\r\n❯\u{a0}\x1b[7m \x1b[0m\r\n{rule}\r\n  ? for shortcuts");
        self.live_rows = region.matches("\r\n").count() + 1;
        region
    }
}

pub(super) fn prompt(text: &str) -> String {
    format!("\x1b[48;2;55;55;55m{:<RULE_WIDTH$}\x1b[0m\r\n\r\n", format!("❯ {text}"))
}

/// One finished turn. Turns take different forms, so a page holds prose, lists,
/// tools, tables and code of different heights.
pub(super) fn finished_turn(turn: usize) -> String {
    let mut out = prompt(&format!("Turn {turn:04}: inspect tide gauge {turn:04}."));
    match turn % 4 {
        0 => out.push_str(&tools(turn, 3)),
        1 => {
            let _ = write!(
                out,
                "● Gauge {turn:04} table.\r\n\r\n{}\r\n",
                table(turn, 4)
            );
        }
        2 => {
            let _ = write!(
                out,
                "● Gauge {turn:04} script.\r\n\r\n  ```sh\r\n  read-gauge --id {turn:04}\r\n  plot-gauge --id {turn:04}\r\n  ```\r\n\r\n"
            );
        }
        _ => {}
    }
    let _ = write!(
        out,
        "● Gauge {turn:04} is steady, and the harbour log of the day agrees with the reading of the sensor on pier {turn:04}. \
         The next\r\n  check of pier {turn:04} is at noon.\r\n\r\n  - Level {turn:04} stays below the mark.\r\n  - Salinity {turn:04} stays at its mean.\r\n\r\n"
    );
    out
}

pub(super) fn tools(turn: usize, count: usize) -> String {
    let mut out = String::new();
    for call in 1..=count {
        let _ = write!(
            out,
            "● Bash(read-log --pier {turn:04} --part {call:02})\r\n  ⎿  Part {turn:04}-{call:02} holds {call} rows.\r\n\r\n"
        );
    }
    out
}

pub(super) fn table(turn: usize, rows: usize) -> String {
    let mut out = String::from("  ┌──────────────┬──────────────┐\r\n  │ Station      │ Level        │\r\n");
    for row in 1..=rows {
        let _ = write!(
            out,
            "  ├──────────────┼──────────────┤\r\n  │ S{turn:04}-{row:02}     │ L{turn:04}-{row:02} m   │\r\n"
        );
    }
    out.push_str("  └──────────────┴──────────────┘\r\n");
    out
}

pub(super) fn status(seconds: usize) -> String {
    format!("\x1b[38;2;215;119;87m✻ Measuring…\x1b[39m ({seconds}s · ↓ {} tokens · esc to interrupt)\r\n\r\n", seconds * 40)
}

pub(super) fn question() -> String {
    "────────────────────────────────────────────────────\r\n\
     Bash command\r\n\r\n  rm -rf build_dir\r\n\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n\
     Do you want to proceed?\r\n❯ 1. Yes\r\n  2. Yes, and don't ask again\r\n  3. No\r\n\r\nEsc to cancel"
        .to_owned()
}
