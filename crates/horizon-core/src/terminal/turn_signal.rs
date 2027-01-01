//! The turn of an agent that draws its own full screen, as its hooks report it (`SYNC-252`).
//!
//! Horizon reads no conversation from the screen of Grok and Pi. Their hooks say when a turn starts, asks and ends. The
//! inputs of the process say the rest: an Enter starts a turn before its report is here, and text without an Enter
//! stands in the message field of the agent.

use std::sync::PoisonError;
use std::time::Duration;

use alacritty_terminal::term::TermMode;

use super::answer_input::after_report;
use super::wake::OutputWakeState;
use crate::panel::current_unix_millis;
use crate::sync::SyncAgentTurn;

/// How long an Enter counts as the start of a turn without a report. It covers the start of the hook program and one
/// interval between two reads of its ledger. An Enter that starts no turn, for example after a command, ends here.
const REPORT_WAIT_MILLIS: i64 = 3_000;

const ESC: u8 = 0x1b;
const ENTER: u8 = b'\r';
const BACKSPACE: u8 = 0x7f;
const CTRL_C: u8 = 0x03;
const CTRL_H: u8 = 0x08;
const CTRL_U: u8 = 0x15;
const CTRL_W: u8 = 0x17;
const PASTE_END: &[u8] = b"\x1b[201~";
/// The first of the codes that the keyboard protocol has for keys without a character.
const FIRST_KEY_WITHOUT_CHARACTER: u32 = 57_344;

/// What an agent does, from its own reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportedTurn {
    /// A turn is open.
    Works,
    /// The turn waits for an answer of the person.
    Asks,
    /// No turn is open, and a message starts one.
    Rests,
}

impl ReportedTurn {
    /// The turn in the summary of a panel. `None`: the home reports no turn.
    #[must_use]
    pub fn from_sync(turn: i32) -> Option<Self> {
        match SyncAgentTurn::try_from(turn).ok()? {
            SyncAgentTurn::Unspecified => None,
            SyncAgentTurn::Works => Some(Self::Works),
            SyncAgentTurn::Asks => Some(Self::Asks),
            SyncAgentTurn::Rests => Some(Self::Rests),
        }
    }

    #[must_use]
    pub const fn to_sync(turn: Option<Self>) -> SyncAgentTurn {
        match turn {
            None => SyncAgentTurn::Unspecified,
            Some(Self::Works) => SyncAgentTurn::Works,
            Some(Self::Asks) => SyncAgentTurn::Asks,
            Some(Self::Rests) => SyncAgentTurn::Rests,
        }
    }
}

/// The last report of an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnReport {
    pub turn: ReportedTurn,
    /// When a hook of the agent last ran, in Unix milliseconds.
    pub updated_at_millis: i64,
}

/// The reports of the agent in one terminal, and the inputs that they do not know yet.
#[derive(Default)]
pub(super) struct TurnSignal {
    report: Option<TurnReport>,
    entered_at_millis: Option<i64>,
    field: TypedField,
}

impl TurnSignal {
    fn note_report(&mut self, report: Option<TurnReport>) {
        if self.report.is_none() {
            // The keys from before the first report went to a question of the start screen.
            self.field = TypedField::default();
        }
        self.report = report;
    }

    /// Take `bytes` that went to the process. `now_millis` runs only for an Enter.
    pub(super) fn hear(&mut self, bytes: &[u8], now_millis: impl FnOnce() -> i64) {
        match self.report.map(|report| report.turn) {
            None => {}
            // The keys choose an answer. The field below keeps its text, unless Ctrl+C clears it.
            Some(ReportedTurn::Asks) => {
                if bytes.contains(&CTRL_C) {
                    self.field = TypedField::default();
                }
            }
            Some(ReportedTurn::Works | ReportedTurn::Rests) => {
                if self.field.hear(bytes) {
                    self.entered_at_millis = Some(now_millis());
                }
            }
        }
    }

    /// How long the last Enter still counts as the start of a turn that no hook reported.
    fn report_wait(&self, now_millis: i64) -> Option<Duration> {
        let report = self.report.filter(|report| report.turn == ReportedTurn::Rests)?;
        let entered = self.entered_at_millis.filter(|at| *at > report.updated_at_millis)?;
        let left = (entered + REPORT_WAIT_MILLIS).saturating_sub(now_millis);
        u64::try_from(left)
            .ok()
            .filter(|left| *left > 0)
            .map(Duration::from_millis)
    }

    fn turn(&self, now_millis: i64) -> Option<ReportedTurn> {
        let report = self.report?;
        Some(if self.report_wait(now_millis).is_some() {
            ReportedTurn::Works
        } else {
            report.turn
        })
    }
}

/// An estimate of the text in the message field of the agent, from the keys that went there.
///
/// It is a count and not a copy of the text. A key that removes a word counts as an empty field, and a text that the
/// agent puts there itself does not count. The person can always send the waiting messages by hand.
#[derive(Clone, Copy, Default)]
struct TypedField {
    characters: usize,
    in_paste: bool,
}

impl TypedField {
    /// Returns whether `bytes` have an Enter for the field.
    fn hear(&mut self, mut bytes: &[u8]) -> bool {
        // The end of a paste can arrive in two parts. An Enter alone is never a part of a paste.
        self.in_paste &= bytes != [ENTER];
        let mut entered = false;
        while let Some((&first, rest)) = bytes.split_first() {
            if self.in_paste {
                bytes = self.hear_paste(bytes);
                continue;
            }
            bytes = match first {
                ENTER => {
                    entered = true;
                    self.characters = 0;
                    rest
                }
                CTRL_C | CTRL_U | CTRL_W => {
                    self.characters = 0;
                    rest
                }
                BACKSPACE | CTRL_H => {
                    self.characters = self.characters.saturating_sub(1);
                    rest
                }
                ESC => self.hear_sequence(bytes, &mut entered),
                ..0x20 => rest,
                _ => {
                    let end = bytes.iter().position(|byte| *byte < 0x20 || *byte == BACKSPACE);
                    let (text, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
                    self.characters += count_characters(text);
                    rest
                }
            };
        }
        entered
    }

    fn hear_paste<'a>(&mut self, bytes: &'a [u8]) -> &'a [u8] {
        let end = bytes.windows(PASTE_END.len()).position(|part| part == PASTE_END);
        let (text, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
        self.characters += count_characters(text);
        self.in_paste = end.is_none();
        rest.get(PASTE_END.len()..).unwrap_or_default()
    }

    /// Take the sequence that `bytes` starts with. Returns the input after it.
    fn hear_sequence<'a>(&mut self, bytes: &'a [u8], entered: &mut bool) -> &'a [u8] {
        if let Some(rest) = after_report(bytes) {
            return rest;
        }
        match bytes {
            // A click has a button and a position of one byte each.
            [ESC, b'[', b'M', _, _, _, rest @ ..] | [ESC, b'O', _, rest @ ..] => rest,
            [ESC, b'[', sequence @ ..] => {
                let Some(end) = sequence.iter().position(|byte| (0x40..=0x7e).contains(byte)) else {
                    return &[];
                };
                match (&sequence[..end], sequence[end]) {
                    (b"200", b'~') => self.in_paste = true,
                    (parameters, b'u') => *entered |= self.hear_key(parameters).unwrap_or_default(),
                    _ => {}
                }
                &sequence[end + 1..]
            }
            // Alt+Enter is a new line in the field.
            [ESC, ENTER, rest @ ..] => {
                self.characters += 1;
                rest
            }
            [ESC, BACKSPACE, rest @ ..] => {
                self.characters = 0;
                rest
            }
            [ESC, key, rest @ ..] if *key != ESC => rest,
            [_, rest @ ..] => rest,
            [] => &[],
        }
    }

    /// Take a key in the form of the keyboard protocol, `code;modifiers:event`. Returns whether it is an Enter.
    fn hear_key(&mut self, parameters: &[u8]) -> Option<bool> {
        const SHIFT: u32 = 1;
        const ALT: u32 = 2;
        const CTRL: u32 = 4;
        const MODIFIERS: u32 = 0x3f;
        const RELEASE: u32 = 3;
        let text = std::str::from_utf8(parameters).ok()?;
        let mut fields = text.split(';');
        let code: u32 = fields.next()?.split(':').next()?.parse().ok()?;
        let mut modifiers = fields.next().unwrap_or_default().split(':');
        let held = modifiers.next().and_then(|held| held.parse::<u32>().ok()).unwrap_or(1);
        let held = held.saturating_sub(1) & MODIFIERS;
        if modifiers.next().and_then(|event| event.parse().ok()) == Some(RELEASE) {
            return None;
        }
        match code {
            13 if held == 0 => {
                self.characters = 0;
                return Some(true);
            }
            13 => self.characters += 1,
            127 if held & (ALT | CTRL) == 0 => self.characters = self.characters.saturating_sub(1),
            127 => self.characters = 0,
            // Ctrl with C, U and W.
            99 | 117 | 119 if held == CTRL => self.characters = 0,
            32..FIRST_KEY_WITHOUT_CHARACTER if held & !SHIFT == 0 => self.characters += 1,
            _ => {}
        }
        Some(false)
    }
}

fn count_characters(text: &[u8]) -> usize {
    // Each character of UTF-8 has one byte that does not continue another one.
    text.iter().filter(|byte| **byte & 0xc0 != 0x80).count()
}

impl OutputWakeState {
    fn with_turn_signal<T>(&self, read: impl FnOnce(&mut TurnSignal) -> T) -> T {
        read(&mut self.inputs().lock().unwrap_or_else(PoisonError::into_inner).turn)
    }
}

impl super::Terminal {
    /// Keep what the hooks of the agent say now. `None` while no hook of this launch ran.
    pub fn note_turn_report(&self, report: Option<TurnReport>) {
        self.output_wake.with_turn_signal(|signal| signal.note_report(report));
    }

    /// The turn of an agent that draws its own full screen, or `None` when its screen says it, or when nobody knows.
    #[must_use]
    pub fn reported_turn(&self) -> Option<ReportedTurn> {
        let turn = self
            .output_wake
            .with_turn_signal(|signal| signal.turn(current_unix_millis()))?;
        self.mode().contains(TermMode::ALT_SCREEN).then_some(turn)
    }

    /// How long [`Self::reported_turn`] says that the agent works only because of an Enter.
    #[must_use]
    pub fn turn_report_wait(&self) -> Option<Duration> {
        self.output_wake
            .with_turn_signal(|signal| signal.report_wait(current_unix_millis()))
    }

    /// Whether a person typed text into the message field of the agent and did not send it. Known only together with
    /// [`Self::reported_turn`].
    #[must_use]
    pub fn agent_field_has_text(&self) -> bool {
        self.output_wake.with_turn_signal(|signal| signal.field.characters > 0)
    }
}

impl super::SyncTerminalHandle {
    /// As [`super::Terminal::reported_turn`], for a caller that looked at the screen itself.
    pub(crate) fn reported_turn(&self) -> Option<ReportedTurn> {
        self.output_wake
            .with_turn_signal(|signal| signal.turn(current_unix_millis()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(turn: ReportedTurn, updated_at_millis: i64) -> TurnReport {
        TurnReport {
            turn,
            updated_at_millis,
        }
    }

    fn resting() -> TurnSignal {
        let mut signal = TurnSignal::default();
        signal.note_report(Some(report(ReportedTurn::Rests, 1_000)));
        signal
    }

    fn type_at(signal: &mut TurnSignal, at: i64, inputs: &[&[u8]]) {
        for bytes in inputs {
            signal.hear(bytes, || at);
        }
    }

    #[test]
    fn an_enter_starts_the_turn_before_its_report_and_only_for_a_short_time() {
        let mut signal = resting();
        assert_eq!(signal.turn(2_000), Some(ReportedTurn::Rests));
        type_at(&mut signal, 2_000, &[b"\x1b[200~fix it\x1b[201~", b"\r"]);
        assert_eq!(signal.turn(2_001), Some(ReportedTurn::Works));
        assert_eq!(signal.report_wait(4_000), Some(Duration::from_secs(1)));
        assert_eq!(signal.turn(5_000), Some(ReportedTurn::Rests), "no hook ran after it");

        // A read of the ledger from before the Enter changes nothing, and a later report decides.
        type_at(&mut signal, 6_000, &[b"go", b"\r"]);
        signal.note_report(Some(report(ReportedTurn::Rests, 5_900)));
        assert_eq!(signal.turn(6_100), Some(ReportedTurn::Works));
        signal.note_report(Some(report(ReportedTurn::Rests, 6_050)));
        assert_eq!(
            signal.turn(6_100),
            Some(ReportedTurn::Rests),
            "the turn is over already"
        );
        signal.note_report(Some(report(ReportedTurn::Works, 6_060)));
        assert_eq!(signal.turn(600_000), Some(ReportedTurn::Works));
        assert_eq!(signal.report_wait(6_100), None);
    }

    #[test]
    fn a_launch_without_a_report_has_no_turn_and_no_text_in_its_field() {
        let mut signal = TurnSignal::default();
        type_at(&mut signal, 10, &[b"y", b"\r", b"draft"]);
        assert_eq!(signal.turn(11), None);
        signal.note_report(Some(report(ReportedTurn::Rests, 20)));
        assert_eq!(signal.turn(21), Some(ReportedTurn::Rests));
        assert_eq!(signal.field.characters, 0);
        signal.note_report(None);
        assert_eq!(signal.turn(22), None, "the program started again");
    }

    #[test]
    fn the_keys_of_an_answer_are_no_text_and_no_new_turn() {
        let mut signal = resting();
        signal.note_report(Some(report(ReportedTurn::Works, 2_000)));
        type_at(&mut signal, 2_100, &[b"my draft"]);
        signal.note_report(Some(report(ReportedTurn::Asks, 3_000)));
        type_at(&mut signal, 3_100, &[b"y", b"\x1b[B", b"\r"]);
        assert_eq!(signal.turn(3_101), Some(ReportedTurn::Asks));
        assert_eq!(signal.field.characters, 8, "the draft still stands in the field");
        type_at(&mut signal, 3_200, &[b"\x03"]);
        assert_eq!(signal.field.characters, 0);
        signal.note_report(Some(report(ReportedTurn::Rests, 3_300)));
        assert_eq!(signal.turn(3_301), Some(ReportedTurn::Rests));
    }

    #[test]
    fn the_field_holds_text_until_it_is_sent_or_removed() {
        for (inputs, left) in [
            (&[b"half".as_slice()][..], 4),
            (&["blåbær".as_bytes()], 6),
            (&[b"half", b"\x7f", b"\x08"], 2),
            (&[b"ab", b"\x7f\x7f\x7f"], 0),
            (&[b"half", b"\x15"], 0),
            (&[b"two words", b"\x17"], 0),
            (&[b"two words", b"\x1b\x7f"], 0),
            (&[b"half", b"\x03"], 0),
            (&[b"half", b"\r"], 0),
            // A new line is text. An arrow, Tab, Esc, a click and the wheel are not.
            (&[b"a", b"\x1b\r", b"b"], 3),
            (
                &[
                    b"\x1b[A",
                    b"\x1bOB",
                    b"\t",
                    b"\x1b",
                    b"\x1b[M !!",
                    b"\x1b[<0;4;5M",
                    b"\x1b[<64;4;5M",
                ],
                0,
            ),
            // A paste keeps its lines. Its end can arrive later, also in two parts.
            (&[b"\x1b[200~a\rb\x1b[201~"], 3),
            (&[b"\x1b[200~a\r", b"b\x1b[201~", b"\x7f"], 2),
            (&[b"\x1b[200~ab\x1b[20", b"1~", b"\r"], 0),
            // The same keys in the form of the keyboard protocol, with a release that counts for nothing.
            (&[b"\x1b[97u", b"\x1b[97;1:3u", b"\x1b[98;2u", b"\x1b[13;2u"], 3),
            (&[b"ab", b"\x1b[127u"], 1),
            (&[b"ab", b"\x1b[127;5u"], 0),
            (&[b"ab", b"\x1b[99;5u"], 0),
            (&[b"ab", b"\x1b[13u"], 0),
            (&[b"\x1b[57441u", b"\x1b[97;5u", b"\x1b[27u"], 0),
        ] {
            let mut signal = resting();
            type_at(&mut signal, 2_000, inputs);
            assert_eq!(signal.field.characters, left, "{inputs:?}");
        }
    }

    #[test]
    fn only_an_enter_for_the_field_counts_as_sent() {
        for (bytes, enters) in [
            (b"\r".as_slice(), true),
            (b"text\r", true),
            (b"\x1b[13u", true),
            (b"\x1b[13;1:1u", true),
            (b"\x1b[13;1:3u", false),
            (b"\x1b[13;2u", false),
            (b"\x1b\r", false),
            (b"\x1b[200~a\rb\x1b[201~", false),
            (b"\n", false),
        ] {
            assert_eq!(TypedField::default().hear(bytes), enters, "{bytes:?}");
        }
    }
}
