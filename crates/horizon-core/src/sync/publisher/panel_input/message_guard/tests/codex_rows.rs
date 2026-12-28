//! A message with its Enter while Codex draws rows with other words below its shaded input box (CONV-339, SYNC-214).
use super::submit::{
    CODEX_COMMAND, LONG_AFTER, NOT_SHOWN, SETTLE_TIME, delivered, message, not_submitted, paste, paste_and_enter,
    recorded,
};
use super::*;

const TEXT: &str = "Check the sample parcel på bordet and tell me what the label says";
const REPLY: &str = "\x1b[2m• \x1b[0mThe parcel is ready.\n\n";
const WORKING: &str = "\x1b[2m•\x1b[0m \x1b[1mWorking\x1b[0m \x1b[2m(34s • esc to interrupt)\x1b[0m\n\n";
const STATUS: [&str; 4] = [
    "  Sample-Model persistent fast · Context",
    "  39% left · ~/sample/garden-windows ·",
    "  sample-branch · parcel task with a",
    "  long name · 12 files changed · 4 …",
];
/// The hint rows that do not read as a row of the program by their words.
const HINTS: [&str; 6] = [
    "          Persistent (34s)",
    "              ∞ Persistent",
    "                 ⚠ 4 · f2",
    "              ∞ Sleeping",
    "       Pursuing goal (12m)",
    "               IDE context",
];
const SEARCH: &str = "  \x1b[2mreverse-i-search: \x1b[0;36mlabel\x1b[0m  enter accept · esc cancel";
const MODEL_PICKER: &str = screen!("terminal/codex-model-picker-open");
const EFFORT_PICKER: &str = screen!("terminal/codex-effort-picker-open");
const COMMAND_CENTER: &str = screen!("codex-0-179-0-command-center");
const COMMAND_CENTER_NARROW: &str = screen!("codex-0-179-0-command-center-60-columns");
const COMMAND_LIST: &str = screen!("codex-0-180-0-clear-menu-50-columns");
const SECOND_QUESTION: &str = screen!("codex-0-179-0-form-last-of-two");

fn shaded(columns: usize, text: &str) -> String {
    const COLORS: &str = "38;2;224;230;241;48;2;43;47;55m";
    let marker = format!("\x1b[0;1;{COLORS}›\x1b[0;{COLORS}");
    format!("\x1b[0;{COLORS}{text:<columns$}\x1b[0m\n").replace('›', &marker)
}

/// A window of `columns` with `draft` in the box, wrapped at the spaces, and the rows `below` it.
fn screen(columns: usize, above: &str, draft: &str, below: &[&str]) -> String {
    let mut rows = vec!["›".to_owned()];
    for word in draft.split(' ') {
        let last = rows.last_mut().expect("one row");
        if last.chars().count() + 1 + word.chars().count() < columns {
            last.push(' ');
            last.push_str(word);
        } else {
            rows.push(format!("  {word}"));
        }
    }
    let draft: String = rows.iter().map(|row| shaded(columns, row)).collect();
    let edge = shaded(columns, "");
    format!("{REPLY}{above}{edge}{draft}{edge}{}", below.join("\n"))
}

fn home(columns: u16, screen: &str) -> Home {
    let mut home = Home::new(PanelKind::Codex, "");
    home.terminal.resize_immediately(50, columns, 8, 16);
    home.show(screen);
    home
}

/// Codex got [`TEXT`] in its empty box and did not paint it yet.
fn typed(columns: usize, below: &[&str]) -> Home {
    let mut home = home(
        u16::try_from(columns).expect("columns"),
        &screen(columns, WORKING, "", below),
    );
    assert_eq!(home.submit(&message(TEXT)), None, "{below:?}");
    assert_eq!(home.writes(), paste(TEXT));
    home
}

#[test]
fn sync_submitted_message_gets_its_enter_above_each_row_of_codex() {
    for columns in [40, 60, 100] {
        for hint in HINTS {
            for below in [
                vec![hint],
                vec![STATUS[0], hint],
                [&STATUS[..3], &[hint]].concat(),
                STATUS.to_vec(),
            ] {
                for above in [WORKING, ""] {
                    let mut home = typed(columns, &below);
                    home.show(&screen(columns, above, TEXT, &below));
                    assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{columns} columns: {below:?}");
                    assert!(home.pass(LONG_AFTER).is_empty());
                    assert_eq!(home.writes(), paste_and_enter(TEXT), "{columns} columns: {below:?}");
                }
            }
        }
    }
}

#[test]
fn sync_submitted_enter_stays_out_above_a_row_of_codex_while_the_box_shows_another_text() {
    let longer = format!("{TEXT} now");
    let behind = format!("Old words {TEXT}");
    let (shorter, _) = TEXT.rsplit_once(' ').expect("two words");
    for hint in HINTS {
        for draft in ["", "Old words", shorter, &longer, &behind] {
            let mut home = typed(40, &[STATUS[0], hint]);
            home.show(&screen(40, WORKING, draft, &[STATUS[0], hint]));
            assert_eq!(home.pass(LONG_AFTER), [not_submitted(NOT_SHOWN)], "{hint}: {draft}");
            assert_eq!(home.writes(), paste(TEXT), "{hint}: {draft}");
        }

        // A text that stood in the box before the message.
        let mut home = home(40, &screen(40, WORKING, "Old words", &[STATUS[0], hint]));
        let result = home.submit(&message(TEXT));
        assert_eq!(
            result,
            Some((InputOutcome::Refused, FIELD_NOT_EMPTY.to_owned())),
            "{hint}"
        );
        assert!(home.writes().is_empty(), "{hint}");
    }
}

/// The history search shows an earlier message in the box, and its Enter only takes that message over.
#[test]
fn sync_submitted_enter_never_reaches_an_open_search_of_codex() {
    let below = [STATUS[0], SEARCH];
    let mut home = typed(60, &[STATUS[0], HINTS[0]]);
    home.show(&screen(60, WORKING, TEXT, &below));
    assert_eq!(home.pass(LONG_AFTER), [not_submitted(NOT_SHOWN)]);
    assert_eq!(home.writes(), paste(TEXT));

    for draft in ["", TEXT, "Old words"] {
        let mut home = self::home(60, &screen(60, WORKING, draft, &below));
        let result = home.submit(&message(TEXT));
        assert_eq!(
            result,
            Some((InputOutcome::Refused, FIELD_NOT_EMPTY.to_owned())),
            "{draft}"
        );
        assert_eq!(home.send(&paste(TEXT)), refused(FIELD_NOT_EMPTY), "{draft}");
        assert!(home.writes().is_empty(), "{draft}");
    }
}

#[test]
fn sync_submitted_enter_never_reaches_a_question_or_list_of_codex_with_a_row_below_it() {
    let below_the_box = |rows: &[&str]| screen(80, "", TEXT, rows);
    let in_box = below_the_box(&["  Delete the parcel? [y/N]"]);
    let approval = below_the_box(&[
        "  Would you like to run the following command?",
        "  $ parcel --check",
        "  › 1. Yes, proceed (y)",
        "    2. No (esc)",
        "  Press enter to confirm or esc to cancel",
    ]);
    let screens = [
        CODEX_FORM,
        SECOND_QUESTION,
        CODEX_OTHER_TEXT,
        CODEX_COMMAND,
        MODEL_PICKER,
        EFFORT_PICKER,
        COMMAND_CENTER,
        COMMAND_CENTER_NARROW,
        COMMAND_LIST,
        &in_box,
        &approval,
    ];
    for (index, screen) in screens.into_iter().map(recorded).enumerate() {
        for hint in ["", HINTS[0], HINTS[1]] {
            let screen = format!("{}\n{hint}", screen.trim_end());
            let mut late = typed(80, &["  tab to queue message"]);
            late.show(&screen);
            let results = late.pass(LONG_AFTER);
            assert_eq!(late.writes(), paste(TEXT), "screen {index}, {hint:?}: {results:?}");

            let mut early = home(80, &screen);
            let result = early.submit(&message(TEXT));
            assert!(
                result.is_some() && early.writes().is_empty(),
                "screen {index}, {hint:?}: {result:?}"
            );
        }
    }
}
