//! A message with its Enter in one input, against the live screens of the agents (SYNC-183).
use super::*;
use crate::sync::SyncNodeCatalog;
use crate::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION};

/// The agents whose input field the home can read.
const READABLE: [PanelKind; 3] = [PanelKind::Claude, PanelKind::Codex, PanelKind::Agy];
const TEXT: &str = "Check the sample parcel";
pub(super) const SETTLE_TIME: Duration = Duration::from_millis(250);
const JUST_BEFORE: Duration = Duration::from_millis(249);
pub(super) const LONG_AFTER: Duration = Duration::from_secs(60);

const CLAUDE_STATUS: &str = screen!("terminal/claude-status-overlay");
pub(super) const CODEX_COMMAND: &str = screen!("terminal/codex-perm-command-open");

const NO_FIELD: &str = "the home cannot read a message in the input field of this program; nothing was typed";
pub(super) const NO_PROOF_SCREEN: &str = "the home cannot read the input field of this program now; nothing was typed";
pub(super) const NO_PROOF_TEXT: &str = "the home cannot compare this text with the input field; nothing was typed";
pub(super) const AGENT_ENDED: &str = "the agent ended before the Enter";
pub(super) const SOMEBODY_TYPED: &str =
    "somebody typed in this terminal before the Enter; the text stands in the input field";
pub(super) const PROMPT_OPENED: &str = "a prompt opened before the Enter; the text stands in the input field";
pub(super) const NOT_SHOWN: &str =
    "the input field did not show exactly this text in time; it stands there without its Enter";

pub(super) type Ended = (InputOutcome, String);
type Change = fn(&mut Home);

pub(super) fn ended(outcome: InputOutcome, detail: &str) -> Ended {
    (outcome, detail.to_owned())
}

pub(super) fn delivered() -> Ended {
    ended(InputOutcome::Delivered, "")
}

pub(super) fn not_submitted(detail: &str) -> Ended {
    ended(InputOutcome::NotSubmitted, detail)
}

pub(super) fn paste(text: &str) -> Vec<u8> {
    format!("\x1b[200~{text}\x1b[201~").into_bytes()
}

pub(super) fn paste_and_enter(text: &str) -> Vec<u8> {
    [paste(text), b"\r".to_vec()].concat()
}

pub(super) fn message(text: &str) -> ClientInput {
    ClientInput {
        submit: true,
        ..raw(&paste(text), false)
    }
}

/// The idle screen of an agent with `text` in its input field.
pub(super) fn field(kind: PanelKind, text: &str) -> String {
    match kind {
        PanelKind::Claude => CLAUDE_FIELD.replace("DRAFT", text),
        PanelKind::Codex => CODEX_FIELD.replace("DRAFT", text),
        PanelKind::Agy => AGY_FIELD.replace("DRAFT", text),
        other => panic!("{other:?} has no field in these tests"),
    }
}

/// A recorded screen. Its file keeps each escape character as text.
pub(super) fn recorded(screen: &str) -> String {
    screen.replace("\\x1b", "\x1b").replace("\\x20", " ")
}

fn prompt(id: &str, label: &str) -> SyncActivePrompt {
    SyncActivePrompt {
        prompt_id: id.into(),
        label: label.into(),
        approve_bytes: b"1".to_vec(),
        reject_bytes: b"\x1b".to_vec(),
    }
}

impl Home {
    /// Type the text of `input` as the publisher does. Returns a result only when no Enter follows.
    pub(super) fn submit_at(&mut self, input: &ClientInput, now_ms: u64) -> Option<Ended> {
        let mut result = evaluate_panel_input(input, Some(&self.panel), now_ms, &mut self.held, false, self.now);
        if let Some(enter) = result.delayed_submit.take() {
            self.held.wait_for_enter(enter);
            return None;
        }
        Some((result.outcome, result.detail.unwrap_or_default()))
    }

    pub(super) fn submit(&mut self, input: &ClientInput) -> Option<Ended> {
        self.submit_at(input, 1_000)
    }

    /// Let `time` pass, look at each moment that the publisher would, and return the results.
    pub(super) fn pass(&mut self, time: Duration) -> Vec<Ended> {
        let end = self.now + time;
        let catalog = SyncNodeCatalog {
            panels: vec![self.panel.clone()],
            ..Default::default()
        };
        let mut results = Vec::new();
        while let Some(look) = self.held.next_enter_look().filter(|look| *look <= end) {
            self.now = self.now.max(look);
            results.extend(self.held.finish_due_enters(self.now, Some(&catalog)));
        }
        self.now = end;
        let outcome = |code| InputOutcome::try_from(code).expect("a known outcome");
        results
            .into_iter()
            .map(|status| (outcome(status.outcome), status.detail))
            .collect()
    }

    /// An agent of `kind` that received [`TEXT`] and did not paint it yet.
    fn typed(kind: PanelKind) -> Self {
        let mut home = Self::new(kind, &field(kind, ""));
        assert_eq!(home.submit(&message(TEXT)), None, "{kind:?}");
        assert_eq!(home.writes(), paste(TEXT), "{kind:?}");
        home
    }
}

#[test]
fn sync_submitted_message_gets_its_enter_when_the_field_shows_it() {
    for kind in READABLE {
        let mut home = Home::typed(kind);
        assert!(home.pass(SETTLE_TIME * 2).is_empty(), "{kind:?} shows no text yet");
        assert_eq!(home.writes(), paste(TEXT), "{kind:?}");

        home.show(&field(kind, TEXT));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter(TEXT), "{kind:?}");

        assert!(home.pass(LONG_AFTER).is_empty(), "{kind:?} gives one result");
        assert_eq!(home.writes(), paste_and_enter(TEXT), "{kind:?} gives one Enter");
    }
}

#[test]
fn sync_submitted_message_waits_for_the_settle_time_before_its_enter() {
    for kind in READABLE {
        let mut home = Home::typed(kind);
        home.show(&field(kind, TEXT));
        assert!(home.pass(JUST_BEFORE).is_empty(), "{kind:?}");
        assert_eq!(home.writes(), paste(TEXT), "{kind:?}");
        assert_eq!(home.pass(Duration::from_millis(1)), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter(TEXT), "{kind:?}");
    }
}

#[test]
fn sync_submitted_enter_never_reaches_a_prompt_that_opened_after_the_text() {
    for (kind, screen) in [
        (PanelKind::Codex, CODEX_FORM),
        (PanelKind::Codex, CODEX_COMMAND),
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Claude, CLAUDE_COMMAND),
        (PanelKind::Claude, CLAUDE_EDIT),
        (PanelKind::Claude, CLAUDE_STATUS),
        (PanelKind::Agy, AGY_QUESTION),
        (PanelKind::Agy, AGY_COMMAND),
    ] {
        for is_text_shown_first in [false, true] {
            let mut home = Home::typed(kind);
            if is_text_shown_first {
                home.show(&field(kind, TEXT));
                assert!(home.pass(SETTLE_TIME / 2).is_empty(), "{kind:?}");
            }
            let screen = screen.replace("\\x1b", "\x1b");
            home.show(&screen);
            let first_row = screen.lines().find(|row| !row.trim().is_empty());
            assert_eq!(
                home.pass(SETTLE_TIME),
                [not_submitted(PROMPT_OPENED)],
                "{kind:?} {first_row:?}"
            );

            // The prompt closes and the field shows the text again. The Enter stays out.
            home.show(&field(kind, TEXT));
            assert!(home.pass(LONG_AFTER).is_empty(), "{kind:?}");
            assert_eq!(home.writes(), paste(TEXT), "{kind:?}");
        }
    }
}

/// A hook reports a prompt before the agent paints it.
#[test]
fn sync_submitted_enter_waits_for_no_prompt_that_only_the_hook_knows() {
    for kind in READABLE {
        let mut home = Home::typed(kind);
        home.show(&field(kind, TEXT));
        home.panel.active_prompt = Some(prompt("hook-1", SYNC_PROMPT_LABEL_PERMISSION));
        assert_eq!(home.pass(SETTLE_TIME), [not_submitted(PROMPT_OPENED)], "{kind:?}");
        assert_eq!(home.writes(), paste(TEXT), "{kind:?}");
    }
}

/// An agent that waits for a message has a notice with the state of a prompt. It does not stop the message.
#[test]
fn sync_notice_of_an_idle_agent_does_not_stop_a_submitted_message() {
    let notice = |id: &str| Some(prompt(id, SYNC_PROMPT_LABEL_INPUT));
    for (after, result) in [
        (notice("idle-1"), delivered()),
        (None, delivered()),
        (notice("idle-2"), not_submitted(PROMPT_OPENED)),
    ] {
        let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
        home.panel.active_prompt = notice("idle-1");
        assert_eq!(home.submit(&message(TEXT)), None);
        home.show(&field(PanelKind::Claude, TEXT));
        home.panel.active_prompt = after;
        assert_eq!(home.pass(SETTLE_TIME), [result]);
    }
}

#[test]
fn sync_submitted_message_is_not_typed_while_a_hook_reports_a_permission_prompt() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    home.panel.active_prompt = Some(prompt("hook-1", SYNC_PROMPT_LABEL_PERMISSION));
    let result = home.submit(&message(TEXT));
    assert_eq!(
        result.map(|(outcome, _)| outcome),
        Some(InputOutcome::SubmitUnavailable)
    );
    assert!(home.writes().is_empty());
}

#[test]
fn sync_submitted_enter_stays_out_after_the_agent_ended() {
    let ends: [(&str, Change); 3] = [
        ("the panel has no terminal", |home| home.panel.terminal = None),
        ("the panel has a new process", |home| {
            home.panel.terminal = Home::new(PanelKind::Claude, IDLE).panel.terminal.clone();
        }),
        ("the process ended", |home| {
            let _ = home.terminal.shutdown_with_timeout(Duration::from_secs(2));
        }),
    ];
    for (case, end) in ends {
        let mut home = Home::typed(PanelKind::Claude);
        home.show(&field(PanelKind::Claude, TEXT));
        end(&mut home);
        assert_eq!(home.pass(SETTLE_TIME), [not_submitted(AGENT_ENDED)], "{case}");
        assert_eq!(home.writes(), paste(TEXT), "{case}");
    }

    let mut home = Home::typed(PanelKind::Claude);
    home.wait(SETTLE_TIME);
    let results = home.held.finish_due_enters(home.now, Some(&SyncNodeCatalog::default()));
    assert_eq!(results.len(), 1, "a panel that left the home gives a result too");
    assert_eq!(results[0].outcome, InputOutcome::NotSubmitted as i32);
    assert_eq!(home.writes(), paste(TEXT));
}

#[test]
fn sync_submitted_enter_stays_out_after_an_input_of_somebody_else() {
    for kind in READABLE {
        let mut home = Home::typed(kind);
        home.show(&field(kind, TEXT));
        // A key and its removal leave the same text in the field.
        home.terminal.write_input(b"x\x7f");
        assert_eq!(home.pass(SETTLE_TIME), [not_submitted(SOMEBODY_TYPED)], "{kind:?}");
        assert_eq!(home.writes(), paste(TEXT), "{kind:?}");
    }
}

#[test]
fn sync_submitted_enter_stays_out_while_the_field_shows_another_text() {
    for kind in READABLE {
        for shown in [
            "",
            "Check the sample",
            "Check the sample parcel now",
            "Now Check the sample parcel",
            "Check the sample parcels",
            "[Pasted text #1 +3 lines]",
            "[Pasted Content 24 chars]",
        ] {
            let mut home = Home::typed(kind);
            home.show(&field(kind, shown));
            assert_eq!(home.pass(LONG_AFTER), [not_submitted(NOT_SHOWN)], "{kind:?} {shown:?}");
            assert_eq!(home.writes(), paste(TEXT), "{kind:?} {shown:?}");
        }
    }
}

/// The device that got the result can send the Enter alone. The guard of an earlier message still looks at it.
#[test]
fn sync_enter_alone_after_a_text_without_one_keeps_its_guard() {
    let mut home = Home::typed(PanelKind::Codex);
    assert_eq!(home.pass(Duration::from_secs(5)), [not_submitted(NOT_SHOWN)]);
    home.show(&field(PanelKind::Codex, TEXT));
    assert_eq!(home.send(b"\r"), Ok(()));
    assert_eq!(home.writes(), paste_and_enter(TEXT));

    let mut home = Home::typed(PanelKind::Codex);
    assert_eq!(home.pass(Duration::from_secs(5)), [not_submitted(NOT_SHOWN)]);
    home.show(CODEX_FORM);
    assert!(home.send(b"\r").is_err());
    assert_eq!(home.writes(), paste(TEXT));
}

/// A refusal of the next message types nothing, so the first text is still the one that waits for an Enter.
#[test]
fn sync_refused_message_keeps_the_guard_of_the_text_before_it() {
    let mut home = Home::typed(PanelKind::Codex);
    assert_eq!(home.pass(Duration::from_secs(5)), [not_submitted(NOT_SHOWN)]);
    home.show(&field(PanelKind::Codex, TEXT));
    let next = message("Weigh the second parcel");
    assert_eq!(home.submit(&next), Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY)));
    home.show(CODEX_FORM);
    assert_eq!(home.submit(&next), Some(ended(InputOutcome::Refused, CHOOSE)));
    assert!(home.send(b"\r").is_err(), "the Enter would choose an option");
    assert_eq!(home.writes(), paste(TEXT));
}

#[test]
fn sync_submitted_message_keeps_its_enter_when_the_field_wraps_or_changes_its_width() {
    let text = "Check the sample parcel, write its weight on the label and put it on the shelf";
    let wrapped = "Check the sample parcel, write its\n  weight on the label and put it on\n  the shelf";
    for kind in READABLE {
        let mut home = Home::new(kind, &field(kind, ""));
        assert_eq!(home.submit(&message(text)), None, "{kind:?}");
        home.terminal.resize_immediately(50, 90, 8, 16);
        home.show(&field(kind, wrapped));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter(text), "{kind:?}");
    }
}

/// Recorded screens of the real programs before and after a text went into the field.
#[test]
fn sync_submitted_message_gets_its_enter_on_recorded_screens() {
    let idle_agy = field(PanelKind::Agy, "");
    for (kind, before, after, text) in [
        (
            PanelKind::Claude,
            screen!("draft-chrome/claude-01-empty"),
            screen!("terminal/c17-input-draft"),
            "e? https://example.com/billing/0000-AAAA-BBBB and a second sentence that is long enough to wrap onto \
             another line of the input box",
        ),
        (
            PanelKind::Codex,
            screen!("draft-chrome/codex-01-empty-placeholder"),
            screen!("draft-chrome/codex-05a-pasted-short-block-draft"),
            "First pasted line about parser.py.\n\nSecond pasted line about export.py.\n\
             Third pasted line about summary.py.",
        ),
        (
            PanelKind::Codex,
            screen!("draft-chrome/codex-01-empty-placeholder"),
            screen!("draft-chrome/codex-04-wrapped-long-line-draft"),
            "This is a single continuous wrapped line without any explicit newline characters that is deliberately \
             longer than one hundred and twenty terminal columns so that Codex wraps it across multiple display \
             rows in the input box.",
        ),
        (
            PanelKind::Agy,
            idle_agy.as_str(),
            screen!("terminal/c18-agy-draft"),
            "Unsent sample draft that continues on a second line.",
        ),
    ] {
        let mut home = Home::new(kind, &recorded(before));
        home.terminal.feed_test_bytes(b"\x1b[?2004h");
        assert_eq!(home.submit(&message(text)), None, "{kind:?} {text}");
        home.show(&recorded(after));
        assert_eq!(home.pass(LONG_AFTER), [delivered()], "{kind:?} {text}");
        assert_eq!(home.writes(), paste_and_enter(text), "{kind:?} {text}");
    }
}

#[test]
fn sync_submitted_message_while_working_enqueues_in_home_queue_for_all_agents() {
    let working_agy = "> Count badges.\r\n\r\n● Command(sleep 10)\r\n\r\n⣾ Generating...\r\n\r\n\
                       ────────────────────────────────────────\r\n>\r\n\
                       ────────────────────────────────────────\r\nesc to cancel\r\n";
    let working_opencode = "┃  Count badges\r\n\r\n⣾ Thinking... (esc to interrupt)\r\n";
    let working_pi = "\x1b[48;2;52;53;65m Count badges\x1b[K\x1b[0m\r\n\
                      \x1b[48;2;52;53;65m\x1b[K\x1b[0m\r\n\
                      \r\n⠋ Working... (esc to interrupt)\r\n\
                      ────────────────────────────────────────\r\n \r\n\
                      ────────────────────────────────────────\r\n";
    let working_grok = "❯ Count badges\r\n\r\n◆ Checking...\r\n\r\n✽ Running... (esc to interrupt)\r\n\r\n\
                        ────────────────────────────────────────\r\n❯ \r\n\
                        ╰─ sample model ────────────────────────╯\r\n";
    for (kind, working_screen) in [
        (
            PanelKind::Claude,
            recorded(screen!("draft-chrome/claude-04a-working-empty-draft")),
        ),
        (
            PanelKind::Codex,
            recorded(screen!("draft-chrome/codex-07a-working-empty-draft")),
        ),
        (PanelKind::Agy, working_agy.to_owned()),
        (PanelKind::OpenCode, working_opencode.to_owned()),
        (PanelKind::KiloCode, working_opencode.to_owned()),
        (PanelKind::Pi, working_pi.to_owned()),
        (PanelKind::Grok, working_grok.to_owned()),
    ] {
        let mut home = Home::new(kind, &working_screen);
        home.terminal.feed_test_bytes(b"\x1b[?2004h");
        assert_eq!(
            home.submit(&message("First queued task.\n\nSecond line.")),
            Some(delivered()),
            "{kind:?}"
        );
        assert_eq!(
            home.submit(&message("Second queued task.")),
            Some(delivered()),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?} must not write while working");
        assert_eq!(
            home.terminal.message_queue().previews(),
            vec![
                "First queued task. Second line.".to_owned(),
                "Second queued task.".to_owned(),
            ],
            "{kind:?}"
        );
        assert_eq!(
            home.submit(&message("/compact")),
            Some(ended(
                InputOutcome::Refused,
                "Wait for the agent to finish before running a command.",
            )),
            "{kind:?}"
        );
        let stop: &[u8] = if kind == PanelKind::Grok { b"\x03" } else { b"\x1b" };
        assert_eq!(home.send(stop), Ok(()), "{kind:?}");
        let queue = home.terminal.message_queue();
        assert_eq!(queue.len(), 2, "{kind:?}: a Stop keeps the messages");
        assert!(!queue.has_waiting(), "{kind:?}: and they wait for the person");
    }
}

#[test]
fn sync_submitted_message_with_line_breaks_needs_a_program_that_takes_a_paste() {
    let text = "Check the parcel.\nWrite its weight.";
    for kind in [PanelKind::Claude, PanelKind::Codex] {
        let mut home = Home::new(kind, &field(kind, ""));
        assert_eq!(
            home.submit(&message(text)),
            Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
            "{kind:?} would read the line break as an Enter"
        );
        assert!(home.writes().is_empty(), "{kind:?}");

        home.terminal.feed_test_bytes(b"\x1b[?2004h");
        assert_eq!(home.submit(&message(text)), None, "{kind:?}");
        home.show(&field(kind, "Check the parcel.\n  Write its weight."));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter(text), "{kind:?}");
    }
}

#[test]
fn sync_text_that_the_field_would_not_show_as_it_is_goes_back_before_it_is_typed() {
    let long = |characters: usize| "parcel ".repeat(characters / 7 + 1)[..characters].trim_end().to_owned() + "s";
    for (kind, text) in [
        (PanelKind::Claude, long(801)),
        (PanelKind::Agy, long(201)),
        (PanelKind::Agy, "one\ntwo".into()),
        (PanelKind::Claude, "/compact".into()),
        (PanelKind::Claude, "/clear now".into()),
        (PanelKind::Codex, "/clear".into()),
        (PanelKind::Claude, "!list the parcels".into()),
        (PanelKind::Claude, "# a note".into()),
        (PanelKind::Claude, "&check the parcel".into()),
        (PanelKind::Claude, "?".into()),
        (PanelKind::Claude, "Read @parcels".into()),
        (PanelKind::Codex, "Use $labels".into()),
        (PanelKind::Claude, "Ends with a \\".into()),
        (PanelKind::Codex, "a\ttab".into()),
        (PanelKind::Codex, "Look at /work/parcel.PNG please".into()),
        (PanelKind::Codex, "cafe\u{301}".into()),
        (
            PanelKind::Codex,
            "a \u{1f469}\u{200d}\u{1f680} and a \u{2764}\u{fe0f}".into(),
        ),
        (PanelKind::Codex, "a\rb".into()),
    ] {
        let mut home = Home::new(kind, &field(kind, ""));
        home.terminal.feed_test_bytes(b"\x1b[?2004h");
        let start: String = text.chars().take(30).collect();
        assert_eq!(
            home.submit(&message(&text)),
            Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
            "{kind:?} {start:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?} {start:?}");
        // The two inputs that the device sends after this result still arrive.
        assert_eq!(home.send(&paste(&text)), Ok(()), "{kind:?} {start:?}");
    }
}

#[test]
fn sync_program_without_a_readable_field_gets_no_submitted_message() {
    for (kind, screen) in [
        (PanelKind::OpenCode, screen!("terminal/c18-opencode")),
        (PanelKind::KiloCode, screen!("terminal/c18-kilo")),
        (PanelKind::Pi, screen!("terminal/c18-pi-draft")),
        (PanelKind::Grok, screen!("terminal/c18-grok")),
        (PanelKind::Grok, screen!("terminal/c18-grok-draft")),
        (PanelKind::Shell, "$ "),
    ] {
        let mut home = Home::new(kind, &recorded(screen));
        let unsupported = Some(ended(InputOutcome::SubmitUnsupported, NO_FIELD));
        assert_eq!(home.submit(&message(TEXT)), unsupported, "{kind:?}");

        // The device asks only one time, so a state that passes must not change the answer.
        home.panel.active_prompt = Some(prompt("hook-1", SYNC_PROMPT_LABEL_PERMISSION));
        assert_eq!(home.submit(&message(TEXT)), unsupported, "{kind:?} with a prompt");
        let almost_over = ClientInput {
            ttl_ms: 1_000,
            ..message(TEXT)
        };
        assert_eq!(
            home.submit(&almost_over),
            unsupported,
            "{kind:?} at the end of its life"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}

#[test]
fn sync_submitted_message_never_reaches_an_open_question() {
    for (kind, screen) in [
        (PanelKind::Codex, CODEX_FORM),
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Claude, CLAUDE_REVIEW),
        (PanelKind::Agy, AGY_QUESTION),
        (PanelKind::Agy, AGY_TEXT_FIELD),
    ] {
        let mut home = Home::new(kind, screen);
        assert_eq!(
            home.submit(&message(TEXT)),
            Some(ended(InputOutcome::Refused, CHOOSE)),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}

/// The own-answer row takes a text as an answer and not as a message, so the home cannot prove this input there.
#[test]
fn sync_submitted_message_goes_back_untyped_while_the_cursor_is_on_the_own_answer_row() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(
        home.submit(&message(TEXT)),
        Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_SCREEN))
    );
    assert!(home.writes().is_empty());
    assert_eq!(
        home.send(&paste(TEXT)),
        Ok(()),
        "the two inputs still work as an own answer"
    );
}

#[test]
fn sync_submitted_message_never_joins_a_text_in_the_field() {
    for kind in READABLE {
        let mut home = Home::new(kind, &field(kind, "left over"));
        assert_eq!(
            home.submit(&message(TEXT)),
            Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY)),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}

/// The home restarted between the text and the Enter, and the hub sent the input again.
#[test]
fn sync_submitted_message_is_not_typed_a_second_time_into_a_field_that_shows_it() {
    for kind in READABLE {
        let mut home = Home::new(kind, &field(kind, TEXT));
        assert_eq!(
            home.submit(&message(TEXT)),
            Some(not_submitted(
                "this text already stands in the input field without its Enter"
            )),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?} takes the Enter alone");

        // The agent still paints the text that this Enter submitted.
        let result = home.submit(&message(TEXT));
        assert_eq!(
            result.map(|(outcome, _)| outcome),
            Some(InputOutcome::Refused),
            "{kind:?}"
        );
        assert_eq!(home.writes(), b"\r", "{kind:?}");
    }

    // A form that opened in the meantime does not get the Enter alone.
    let mut home = Home::new(PanelKind::Codex, &field(PanelKind::Codex, TEXT));
    assert!(home.submit(&message(TEXT)).is_some());
    home.show(CODEX_FORM);
    assert!(home.send(b"\r").is_err());
    assert!(home.writes().is_empty());
}

#[test]
fn sync_submit_mark_needs_one_complete_paste() {
    for bytes in [
        b"Fig".as_slice(),
        b"\r",
        b"Fig\r",
        b"\x1b[200~Fig",
        b"Fig\x1b[201~",
        b"\x1b[200~Fig\x1b[201~\r",
        b"4\x1b[200~Fig\x1b[201~",
        b"\x1b[200~\x1b[201~",
        b"\x1b[200~  \x1b[201~",
        b"\x1b[200~Fig\x1b[201~\x1b[200~Pear\x1b[201~",
        b"\x1b[200~\xff\x1b[201~",
    ] {
        let mut home = Home::new(PanelKind::Codex, &field(PanelKind::Codex, ""));
        let input = ClientInput {
            submit: true,
            ..raw(bytes, false)
        };
        assert_eq!(
            home.submit(&input),
            Some(ended(
                InputOutcome::Refused,
                "a message with its Enter must be one complete paste"
            )),
            "{bytes:?}"
        );
        assert!(home.writes().is_empty(), "{bytes:?}");
    }
}

/// An Enter at the very end of the life of an input would submit a message that its sender reads as expired.
#[test]
fn sync_submitted_message_gets_no_enter_after_its_life() {
    let created = 1_000;
    let input = ClientInput {
        ttl_ms: 10_000,
        ..message(TEXT)
    };
    let mut home = Home::new(PanelKind::Codex, &field(PanelKind::Codex, ""));
    assert_eq!(
        home.submit_at(&input, created + 7_600),
        Some(ended(InputOutcome::Expired, "")),
        "2.4 s are too short for the Enter"
    );
    assert!(home.writes().is_empty());

    assert_eq!(home.submit_at(&input, created + 7_000), None);
    assert!(home.pass(Duration::from_millis(999)).is_empty());
    home.show(&field(PanelKind::Codex, TEXT));
    assert_eq!(home.pass(Duration::from_millis(1)), [not_submitted(NOT_SHOWN)]);
    assert_eq!(home.writes(), paste(TEXT));
}

#[test]
fn sync_message_guard_still_covers_the_message_after_a_submitted_one() {
    let mut home = Home::typed(PanelKind::Codex);
    home.show(&field(PanelKind::Codex, TEXT));
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);

    // The agent did not paint its field again, so the old text does not refuse the next message.
    let next = "Then write its weight";
    assert_eq!(home.submit(&message(next)), None);
    assert!(home.pass(SETTLE_TIME).is_empty(), "the field shows the first message");
    home.show(&field(PanelKind::Codex, next));
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    assert_eq!(home.writes(), [paste_and_enter(TEXT), paste_and_enter(next)].concat());
}
