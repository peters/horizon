//! A message with its Enter in one input, which the agent shows as a placeholder (SYNC-183).
use super::submit::{
    AGENT_ENDED, CODEX_COMMAND, LONG_AFTER, NO_PROOF_TEXT, NOT_SHOWN, PROMPT_OPENED, SETTLE_TIME, SOMEBODY_TYPED,
    delivered, ended, field, message, not_submitted, paste, paste_and_enter,
};
use super::*;

const CLAUDE_EMPTY: &str = screen!("claude-2-1-357-field-empty");
const CODEX_EMPTY: &str = screen!("codex-0-180-0-field-empty");
const PASTE_MODE: &[u8] = b"\x1b[?2004h";
/// The start of a terminal counts as an input.
const LONG_AFTER_START: Duration = Duration::from_secs(10);

/// A text, and the recorded screens before and after a paste with the same count.
struct Folded {
    kind: PanelKind,
    before: &'static str,
    after: &'static str,
    placeholder: &'static str,
    text: String,
}

impl Folded {
    /// The agent received the text and did not paint it yet.
    fn typed(&self) -> Home {
        let mut home = Home::new(self.kind, self.before);
        home.terminal.feed_test_bytes(PASTE_MODE);
        home.wait(LONG_AFTER_START);
        assert_eq!(home.submit(&message(&self.text)), None, "{}", self.placeholder);
        assert_eq!(home.writes(), paste(&self.text), "{}", self.placeholder);
        home
    }

    /// The screen after the paste with `shown` in the input field.
    fn showing(&self, shown: &str) -> String {
        assert_eq!(self.after.matches(self.placeholder).count(), 1, "{}", self.placeholder);
        self.after.replace(self.placeholder, shown)
    }
}

fn folded() -> [Folded; 4] {
    let words = "parcel ".repeat(130);
    let claude = |after, placeholder, text| Folded {
        kind: PanelKind::Claude,
        before: CLAUDE_EMPTY,
        after,
        placeholder,
        text,
    };
    [
        claude(
            screen!("claude-2-1-357-field-paste-7-lines"),
            "[Pasted text #1 +7 lines]",
            ["Check the parcel"; 8].join("\n"),
        ),
        claude(
            screen!("claude-2-1-357-field-paste-4-lines"),
            "[Pasted text #1 +4 lines]",
            "Check the parcels:\n\nthe first one\n\nthe second one".to_owned(),
        ),
        claude(
            screen!("claude-2-1-357-field-paste-1-line"),
            "[Pasted text #1 +1 line]",
            format!("{words}first\nand its weight"),
        ),
        Folded {
            kind: PanelKind::Codex,
            before: CODEX_EMPTY,
            after: screen!("codex-0-180-0-field-paste-1100-chars"),
            placeholder: "[Pasted Content 1100 chars]",
            text: format!("{words}first\n{}", "7".repeat(184)),
        },
    ]
}

/// Messages with nothing but pictures.
fn pictures() -> [Folded; 2] {
    let one = "'/home/sample/inbox/first.png'";
    [
        Folded {
            kind: PanelKind::Claude,
            before: CLAUDE_EMPTY,
            after: screen!("claude-2-1-357-field-two-pictures"),
            placeholder: "[Image #1] [Image #2]",
            text: format!("{one} '/home/sample/inbox/second.JPG'"),
        },
        Folded {
            kind: PanelKind::Codex,
            before: CODEX_EMPTY,
            after: screen!("codex-0-180-0-field-one-picture"),
            placeholder: "[Image #1]",
            text: one.to_owned(),
        },
    ]
}

#[test]
fn sync_long_message_gets_its_enter_behind_the_placeholder_with_its_count() {
    for long in folded() {
        let mut home = long.typed();
        assert!(
            home.pass(SETTLE_TIME * 2).is_empty(),
            "{} is not there yet",
            long.placeholder
        );
        home.show(long.after);
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{}", long.placeholder);
        assert!(
            home.pass(LONG_AFTER).is_empty(),
            "{} gives one result",
            long.placeholder
        );
        assert_eq!(home.writes(), paste_and_enter(&long.text), "{}", long.placeholder);
    }
}

/// Codex wraps a long status line to two rows while its input field has a text (CONV-192).
#[test]
fn sync_long_message_gets_its_enter_above_a_wrapped_status_line() {
    let [.., long] = folded();
    let mut home = Home::new(long.kind, &field(long.kind, ""));
    home.terminal.resize_immediately(60, 60, 8, 16);
    home.terminal.feed_test_bytes(PASTE_MODE);
    home.wait(LONG_AFTER_START);
    assert_eq!(home.submit(&message(&long.text)), None);

    // The placeholder takes the cells of the short text on the recorded screen.
    let screen = screen!("codex-0-180-0-status-60-columns");
    let recorded = "Check the sample parcel    ";
    assert_eq!(screen.matches(recorded).count(), 1);
    assert_eq!(recorded.len(), long.placeholder.len());
    home.show(&screen.replace(recorded, long.placeholder));
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    assert_eq!(home.writes(), paste_and_enter(&long.text));
}

#[test]
fn sync_long_message_stays_without_its_enter_behind_another_placeholder() {
    for long in folded() {
        let own = long.placeholder;
        let without_a_count = match long.kind {
            PanelKind::Codex => "[Pasted Content]",
            _ => "[Pasted text #1]",
        };
        for shown in [
            own.replace(" +", " +1").replace("1100", "1101"),
            without_a_count.to_owned(),
            format!("{own}{own}"),
            format!("{own} #2"),
            format!("{own} and a word"),
            format!("a word {own}"),
            own.trim_end_matches(']').to_owned(),
            "a word".to_owned(),
            String::new(),
        ] {
            let mut home = long.typed();
            home.show(&long.showing(&shown));
            assert_eq!(
                home.pass(LONG_AFTER),
                [not_submitted(NOT_SHOWN)],
                "{own} is not {shown:?}"
            );
            assert_eq!(home.writes(), paste(&long.text), "{own} is not {shown:?}");
        }
    }
}

#[test]
fn sync_long_message_goes_only_into_an_empty_input_field() {
    let refused = || Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY));
    for long in folded().into_iter().chain(pictures()) {
        // The same placeholder can be the first try of this message, or a paste of somebody else.
        for shown in [long.after.to_owned(), field(long.kind, "Unsent words")] {
            let mut home = Home::new(long.kind, &shown);
            home.terminal.feed_test_bytes(PASTE_MODE);
            assert_eq!(home.submit(&message(&long.text)), refused(), "{}", long.placeholder);
            assert!(home.writes().is_empty(), "{}", long.placeholder);
        }
    }
}

/// An agent needs time to draw an input. Until then a field with a text of somebody in it looks empty.
#[test]
fn sync_long_message_waits_until_an_earlier_input_is_on_the_screen() {
    let inputs: [fn(&mut Home); 2] = [
        |home| home.terminal.write_input(b"x"),
        |home| {
            assert_eq!(home.send(PASTE), Ok(()));
            assert_eq!(home.send(b"\r"), Ok(()));
        },
    ];
    for long in folded() {
        for send_input in inputs {
            let mut home = Home::new(long.kind, long.before);
            home.terminal.feed_test_bytes(PASTE_MODE);
            send_input(&mut home);
            let earlier = home.writes();
            assert_eq!(
                home.submit(&message(&long.text)),
                Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
                "{}",
                long.placeholder
            );
            assert_eq!(home.writes(), earlier, "{}", long.placeholder);

            // The input has the time of the real clock, so this ends well behind its second.
            home.wait(Duration::from_secs(3));
            assert_eq!(home.submit(&message(&long.text)), None, "{}", long.placeholder);
            home.show(long.after);
            assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{}", long.placeholder);
        }
    }
}

/// An agent can fold a shorter paste too, for example in a low terminal.
#[test]
fn sync_placeholder_of_a_short_message_counts_only_after_an_empty_field() {
    let long = &folded()[2];
    let text = "Check the parcel\nand its weight";
    for (is_input_before, result) in [(false, delivered()), (true, not_submitted(NOT_SHOWN))] {
        let mut home = Home::new(long.kind, long.before);
        home.terminal.feed_test_bytes(PASTE_MODE);
        if is_input_before {
            home.terminal.write_input(b"x");
        } else {
            home.wait(LONG_AFTER_START);
        }
        assert_eq!(home.submit(&message(text)), None);
        home.show(long.after);
        assert_eq!(home.pass(LONG_AFTER), [result], "input before: {is_input_before}");
    }
}

#[test]
fn sync_long_message_loses_its_enter_to_a_change_after_the_text() {
    type Change = fn(&mut Home, PanelKind);
    let changes: [(&str, Change); 4] = [
        (SOMEBODY_TYPED, |home, _| home.terminal.write_input(b"x\x7f")),
        (AGENT_ENDED, |home, _| home.panel.terminal = None),
        (AGENT_ENDED, |home, _| {
            let _ = home.terminal.shutdown_with_timeout(Duration::from_secs(2));
        }),
        (PROMPT_OPENED, |home, kind| {
            let prompt = match kind {
                PanelKind::Codex => CODEX_COMMAND,
                _ => CLAUDE_COMMAND,
            };
            home.show(&prompt.replace("\\x1b", "\x1b"));
        }),
    ];
    for long in folded().into_iter().chain(pictures()) {
        for (detail, change) in changes {
            let mut home = long.typed();
            home.show(long.after);
            assert!(home.pass(SETTLE_TIME / 2).is_empty(), "{}", long.placeholder);
            change(&mut home, long.kind);
            assert_eq!(home.pass(SETTLE_TIME), [not_submitted(detail)], "{}", long.placeholder);
            assert_eq!(home.writes(), paste(&long.text), "{}", long.placeholder);
        }
    }
}

/// An agent reads a picture before it shows it. It can also keep the paths as text.
#[test]
fn sync_pictures_without_words_get_their_enter_behind_one_placeholder_each() {
    for sent in pictures() {
        for shown in [sent.placeholder, &sent.text] {
            let mut home = sent.typed();
            assert!(home.pass(Duration::from_secs(8)).is_empty(), "{shown} is not there yet");
            home.show(&sent.showing(shown));
            assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{shown}");
            assert!(home.pass(LONG_AFTER).is_empty(), "{shown} gives one result");
            assert_eq!(home.writes(), paste_and_enter(&sent.text), "{shown}");
        }
    }
}

#[test]
fn sync_pictures_without_words_stay_without_their_enter_behind_another_field() {
    for sent in pictures() {
        let own = sent.placeholder;
        for shown in [
            format!("{own} [Image #3]"),
            format!("{own} and a word"),
            own.replacen("[Image #1]", "", 1),
            own.replacen("[Image #1]", "'/home/sample/inbox/other.png'", 1),
            "[Pasted text #1 +1 line]".to_owned(),
            String::new(),
        ] {
            let mut home = sent.typed();
            home.show(&sent.showing(&shown));
            assert_eq!(
                home.pass(LONG_AFTER),
                [not_submitted(NOT_SHOWN)],
                "{own} is not {shown:?}"
            );
            assert_eq!(home.writes(), paste(&sent.text), "{own} is not {shown:?}");
        }
    }
}

/// Somebody can have sent a picture that the agent still reads, and one placeholder looks like another.
#[test]
fn sync_pictures_without_words_wait_until_an_earlier_picture_is_on_the_screen() {
    for sent in pictures() {
        let mut home = Home::new(sent.kind, sent.before);
        home.terminal.feed_test_bytes(PASTE_MODE);
        home.terminal.write_input(b"x");
        let earlier = home.writes();
        for _ in 0..2 {
            assert_eq!(
                home.submit(&message(&sent.text)),
                Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
                "{}",
                sent.placeholder
            );
            home.wait(Duration::from_secs(5));
        }
        assert_eq!(home.writes(), earlier, "{}", sent.placeholder);

        home.wait(Duration::from_secs(5));
        assert_eq!(home.submit(&message(&sent.text)), None, "{}", sent.placeholder);
    }
}

/// The agent can be older than this terminal, so nobody knows when it got its last input.
#[test]
fn sync_pictures_without_words_wait_after_the_start_of_the_terminal() {
    for sent in pictures() {
        let mut home = Home::new(sent.kind, sent.before);
        home.terminal.feed_test_bytes(PASTE_MODE);
        assert_eq!(
            home.submit(&message(&sent.text)),
            Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
            "{}",
            sent.placeholder
        );
        assert!(home.writes().is_empty(), "{}", sent.placeholder);

        home.wait(LONG_AFTER_START);
        assert_eq!(home.submit(&message(&sent.text)), None, "{}", sent.placeholder);
    }
}

/// These placeholders have no count, or nobody recorded them.
#[test]
fn sync_long_message_without_a_count_goes_back_before_it_is_typed() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_EMPTY.to_owned()),
        (PanelKind::Agy, field(PanelKind::Agy, "")),
    ] {
        let mut home = Home::new(kind, &screen);
        home.terminal.feed_test_bytes(PASTE_MODE);
        let text = format!("{}last", "parcel ".repeat(200));
        assert_eq!(
            home.submit(&message(&text)),
            Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}
