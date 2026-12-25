//! A synthetic Claude Code program: it writes finished rows one time and draws
//! its live region (the running reply, the status row, the input field) again
//! for each change, with the cursor movement of the real program.

use std::fmt::Write as _;

const RULE_WIDTH: usize = 118;
/// Rows of the terminal in the rig.
pub(super) const SCREEN_ROWS: usize = 36;
/// Clear the screen, clear the scrollback and go home: Claude Code starts a
/// complete redraw with this when its live region outgrows the screen, after a
/// resize and after a compaction.
pub(super) const CLEAR_ALL: &str = "\x1b[2J\x1b[3J\x1b[H";

/// The program that the synthetic agent imitates.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Program {
    Claude,
    Codex,
    Agy,
}

pub(super) struct Agent {
    /// Every row that the program wrote for good.
    pub(super) transcript: String,
    /// Messages that wait on the prompt band above the status row.
    pub(super) waiting: Vec<String>,
    program: Program,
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
            waiting: Vec::new(),
            program: Program::Claude,
            live_rows: 0,
        }
    }

    /// Codex or agy with `turns` finished turns.
    pub(super) fn of_program(program: Program, turns: usize) -> Self {
        let mut transcript = String::from("\x1b[?2004h");
        for turn in 1..=turns {
            transcript.push_str(&other_turn(program, turn));
        }
        Self {
            transcript,
            waiting: Vec::new(),
            program,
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

    /// Write the screen again from its first row, with `below` at the end and
    /// the last transcript rows above it, as agy does for a form. The terminal
    /// does not scroll, so the other rows of the screen are gone.
    pub(super) fn open_form(&mut self, form: &str) -> String {
        self.paint_screen(form, true)
    }

    fn paint_screen(&mut self, below: &str, gap: bool) -> String {
        self.live_rows = below.matches("\r\n").count() + 1;
        let rows: Vec<&str> = self.transcript.trim_end_matches("\r\n").split("\r\n").collect();
        let has_blank = gap && self.live_rows < SCREEN_ROWS;
        let shown = SCREEN_ROWS.saturating_sub(self.live_rows + usize::from(has_blank));
        let mut out = String::from("\x1b[H");
        for row in &rows[rows.len().saturating_sub(shown)..] {
            let _ = write!(out, "{row}\x1b[K\r\n");
        }
        if has_blank {
            out.push_str("\x1b[K\r\n");
        }
        out + &below.replace("\r\n", "\x1b[K\r\n") + "\x1b[J"
    }

    /// The form closes, and all rows of the screen come back to their places.
    pub(super) fn close_form(&mut self, live: &str) -> String {
        let region = self.region(live);
        self.paint_screen(&region, false)
    }

    fn region(&mut self, live: &str) -> String {
        let rule = "─".repeat(RULE_WIDTH);
        let region = match self.program {
            Program::Claude if self.waiting.is_empty() => {
                format!("{live}{rule}\r\n❯\u{a0}\x1b[7m \x1b[0m\r\n{rule}\r\n  ? for shortcuts")
            }
            Program::Claude => {
                let bands: Vec<String> = self.waiting.iter().map(|text| waiting_band(text)).collect();
                format!(
                    "{}\r\n\x1b[38;2;153;153;153m  ⎿  Queued · ctrl+enter to send now\x1b[0m\r\n\r\n{live}{rule}\r\n\
                     \x1b[38;2;153;153;153m❯\u{a0}\x1b[0m\x1b[7mP\x1b[0;2mress up to edit queued messages\x1b[0m\r\n{rule}\r\n  \
                     ⏵⏵ auto mode on · esc to interrupt",
                    bands.join("\r\n\r\n")
                )
            }
            Program::Codex => format!(
                "{live}{rule}\r\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\r\n{rule}\r\n  ← for agents · ? for shortcuts"
            ),
            Program::Agy => format!(
                "{live}\x1b[90m{rule}\x1b[39m\r\n\x1b[94m>\x1b[39m\r\n\x1b[90m{rule}\x1b[39m\r\n? for shortcuts"
            ),
        };
        self.live_rows = region.matches("\r\n").count() + 1;
        region
    }
}

/// A message of the queue, without the colour of a sent message.
fn waiting_band(text: &str) -> String {
    let padding = " ".repeat(RULE_WIDTH.saturating_sub(text.chars().count() + 2));
    format!("\x1b[48;2;55;55;55m\x1b[38;2;153;153;153m❯ {text}\x1b[39m{padding}\x1b[0m")
}

pub(super) fn other_prompt(program: Program, text: &str) -> String {
    match program {
        Program::Claude => prompt(text),
        Program::Codex => format!(
            "\x1b[1;2m\x1b[38;2;238;238;238m\x1b[48;2;68;68;68m› \x1b[0m\x1b[38;2;238;238;238m\x1b[48;2;68;68;68m{text}\x1b[K\r\n\x1b[39m\x1b[49m\r\n"
        ),
        Program::Agy => format!(
            "\x1b[90m{}\x1b[39m\r\n\x1b[1m\x1b[34m> {text}\x1b[0m\r\n\r\n",
            "─".repeat(RULE_WIDTH)
        ),
    }
}

fn other_turn(program: Program, turn: usize) -> String {
    let question = other_prompt(program, &format!("Turn {turn:04}: inspect tide gauge {turn:04}."));
    let work = match program {
        Program::Claude => return finished_turn(turn),
        Program::Codex => format!(
            "\x1b[2m• \x1b[0mGauge {turn:04} opens now.\r\n\x1b[2m    ▸ 3 tool calls · Ran read-log {turn:04}\r\n\x1b[0m\r\n"
        ),
        Program::Agy => format!(
            "\x1b[37m○\x1b[39m \x1b[37mThought for 2.{}s\x1b[39m\r\n\x1b[32m●\x1b[39m \x1b[1mRan\x1b[0m \x1b[37m(read-log {turn:04})\x1b[39m\r\n\r\n",
            turn % 10
        ),
    };
    format!("{question}{work}{}", other_reply(program, turn, 5))
}

/// A reply of `rows` list rows in the form of `program`.
pub(super) fn other_reply(program: Program, turn: usize, rows: usize) -> String {
    let mark = match program {
        Program::Claude => "● ",
        Program::Codex => "\x1b[2m• \x1b[0m",
        Program::Agy => "  ",
    };
    let mut out = format!("{mark}Gauge {turn:04} is steady at the outer pier.\r\n\r\n");
    for row in 1..=rows {
        let _ = write!(out, "  - Reading {turn:04}-{row:02} stays below the mark.\r\n");
    }
    out.push_str("\r\n");
    out
}

/// Status row of Codex or agy, with a waiting question when `queued` is set.
pub(super) fn other_status(program: Program, seconds: usize, queued: bool) -> String {
    match program {
        Program::Claude => status(seconds),
        Program::Codex => {
            let queue = if queued {
                "\x1b[2m• \x1b[0mQueued follow-up inputs\r\n\x1b[2m  ? \x1b[0;1m\x1b[38;2;99;168;248m1 question\x1b[0m\r\n    \x1b[1mshift+←\x1b[0;2m to answer\x1b[0m\r\n\r\n"
            } else {
                ""
            };
            format!(
                "\x1b[1m\x1b[38;2;128;128;128m•\x1b[0m \x1b[2mWorking\x1b[0m \x1b[2m({seconds}s • \x1b[0;1mesc\x1b[0;2m to interrupt)\x1b[0m\r\n\r\n{queue}"
            )
        }
        Program::Agy => format!(
            "\x1b[33m●\x1b[39m \x1b[1m\x1b[33mRunning\x1b[0m \x1b[37m(read-log --part {seconds:02})\x1b[39m\r\n\r\n"
        ),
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
            let _ = write!(out, "● Gauge {turn:04} table.\r\n\r\n{}\r\n", table(turn, 4));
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
    format!(
        "\x1b[38;2;215;119;87m✻ Measuring…\x1b[39m ({seconds}s · ↓ {} tokens · esc to interrupt)\r\n\r\n",
        seconds * 40
    )
}

pub(super) fn question() -> String {
    "────────────────────────────────────────────────────\r\n\x20\
     Bash command\r\n\r\n  rm -rf build_dir\r\n\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n\x20\
     Do you want to proceed?\r\n❯ 1. Yes\r\n  2. Yes, and don't ask again\r\n  3. No\r\n\r\nEsc to cancel"
        .to_owned()
}
