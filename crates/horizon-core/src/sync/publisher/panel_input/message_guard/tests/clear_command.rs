//! The command that clears the context of an agent, as one input with its Enter (CONV-335, SYNC-183).
use super::enter_list::{is_held, numbered};
use super::submit::{
    LONG_AFTER, NO_PROOF_TEXT, PROMPT_OPENED, SETTLE_TIME, SOMEBODY_TYPED, delivered, ended, field, message,
    not_submitted, paste, paste_and_enter, recorded,
};
use super::*;

const CLEAR: &str = "/clear";
/// `/clear` in the field, with the menu that the real program opens below it.
const COMMAND_LIST: &str = screen!("claude-2-1-358-clear-menu-100-columns");
/// The same in Codex, whose menu opens above its field.
const CODEX_COMMAND_LIST: &str = screen!("codex-0-180-0-clear-menu-100-columns");
/// Codex draws its field between two lines when the terminal answered its question for the colors late.
const CODEX_RULED_EMPTY: &str = screen!("codex-0-180-0-ruled-field-empty");
const CODEX_RULED_COMMAND_LIST: &str = screen!("codex-0-180-0-ruled-clear-menu");
/// `/clear` in the field after an Escape in the time in which the agent cleared its context.
const LEFT_IN_FIELD: &str = screen!("claude-2-1-358-clear-left-in-field");
/// The agent waits for its hook before it clears its context.
const WAITS_FOR_HOOK: &str = screen!("claude-2-1-358-clear-waits-for-hook");
const LEFT: &str = "the input field did not show only the command in time; the command can still stand there";
const REMOVED: &str = "the input field did not show only the command in time, so the home removed it";
/// Longer than the wait for the field, and shorter than this wait and the wait for the command to leave it.
const FIELD_WAIT: Duration = Duration::from_millis(5_500);
const WORKS: &str = screen!("draft-chrome/claude-04a-working-empty-draft");

fn command_list() -> String {
    recorded(COMMAND_LIST)
}

fn other_command_selected() -> String {
    let screen = command_list();
    let other = screen.replace("  \x1b[38;2;177;185;249m❯ /", "  \x1b[38;2;177;185;249m❯ /a-");
    assert_ne!(other, screen);
    other
}

fn take_back() -> Vec<u8> {
    [paste(CLEAR).as_slice(), b"\x15"].concat()
}

/// Claude Code that received the command and did not paint it yet.
fn typed() -> Home {
    typed_in(PanelKind::Claude)
}

fn typed_in(kind: PanelKind) -> Home {
    typed_on(kind, &field(kind, ""))
}

fn typed_on(kind: PanelKind, empty: &str) -> Home {
    let mut home = Home::new(kind, empty);
    home.wait(LONG_AFTER);
    assert_eq!(home.submit(&message(CLEAR)), None);
    assert_eq!(home.writes(), paste(CLEAR));
    home
}

#[test]
fn sync_clear_command_gets_its_enter_one_time_when_the_field_shows_it() {
    for (kind, list) in [
        (PanelKind::Claude, COMMAND_LIST),
        (PanelKind::Codex, CODEX_COMMAND_LIST),
    ] {
        let mut home = typed_in(kind);
        assert!(home.pass(SETTLE_TIME * 2).is_empty(), "the field shows no command yet");
        home.show(&recorded(list));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert!(home.pass(LONG_AFTER).is_empty(), "one result");
        assert_eq!(home.writes(), paste_and_enter(CLEAR), "{kind:?}: one Enter");
    }
}

#[test]
fn sync_clear_command_reads_the_field_of_codex_between_two_lines() {
    let (empty, list) = (recorded(CODEX_RULED_EMPTY), recorded(CODEX_RULED_COMMAND_LIST));
    let mut home = typed_on(PanelKind::Codex, &empty);
    home.show(&list);
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    assert_eq!(home.writes(), paste_and_enter(CLEAR));

    let other = list.replace("› /clear", "› /clear-notes");
    assert_ne!(other, list);
    let mut home = typed_on(PanelKind::Codex, &empty);
    home.show(&other);
    assert!(home.pass(FIELD_WAIT).is_empty());
    assert_eq!(home.writes(), take_back());
    home.show(&empty);
    assert_eq!(home.pass(SETTLE_TIME), [ended(InputOutcome::Refused, REMOVED)]);
    assert_eq!(home.writes(), take_back(), "one key and no Enter");

    let mut home = Home::new(PanelKind::Codex, &list);
    home.wait(LONG_AFTER);
    let refused = Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY));
    assert_eq!(home.submit(&message(CLEAR)), refused);
    assert!(home.writes().is_empty());
}

#[test]
fn sync_clear_command_is_not_typed_unless_the_agent_waits_with_an_empty_field() {
    for kind in [PanelKind::Claude, PanelKind::Codex] {
        // The command of somebody else is a text of somebody too.
        for text in ["half a text", CLEAR] {
            let mut home = Home::new(kind, &field(kind, text));
            home.wait(LONG_AFTER);
            let refused = Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY));
            assert_eq!(home.submit(&message(CLEAR)), refused, "{kind:?} {text}");
            assert!(home.pass(LONG_AFTER).is_empty());
            assert!(home.writes().is_empty(), "{kind:?} {text}");
        }
    }

    let works = recorded(WORKS);
    for (name, screen) in [
        ("a turn", works.as_str()),
        ("a permission prompt", CLAUDE_COMMAND),
        ("a question", CLAUDE_MULTI),
    ] {
        let mut home = Home::new(PanelKind::Claude, screen);
        home.wait(LONG_AFTER);
        let result = home.submit(&message(CLEAR));
        assert!(
            matches!(
                result,
                Some((InputOutcome::Refused | InputOutcome::SubmitUnavailable, _))
            ),
            "{name}: {result:?}"
        );
        assert!(home.writes().is_empty(), "{name}");
    }

    // Somebody typed a moment ago, and the field does not show it yet.
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert!(home.terminal.sync_handle().write_input(b"x"));
    assert_eq!(
        home.submit(&message(CLEAR)),
        Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT))
    );
    assert!(home.writes().is_empty());
}

#[test]
fn sync_clear_command_keeps_its_enter_back_when_the_state_changed() {
    type Change = fn(&mut Home);
    let changes: [(&str, Change, &str); 4] = [
        ("a prompt", |home| home.show(CLAUDE_COMMAND), PROMPT_OPENED),
        (
            "a key of somebody",
            |home| {
                assert!(home.terminal.sync_handle().write_input(b"x"));
                home.show(&command_list());
            },
            SOMEBODY_TYPED,
        ),
        ("a turn", |home| home.show(&recorded(WORKS)), LEFT),
        (
            "a joined text",
            |home| home.show(&field(PanelKind::Claude, "half a text /clear")),
            LEFT,
        ),
    ];
    for (name, change, reason) in changes {
        let mut home = typed();
        change(&mut home);
        assert_eq!(home.pass(LONG_AFTER), [not_submitted(reason)], "{name}");
        home.show(&command_list());
        assert!(home.pass(LONG_AFTER).is_empty(), "{name}");
        assert_eq!(home.writes(), paste(CLEAR), "{name}");
    }
}

/// Claude Code takes a message while it works. The command would then wait and clear a later turn.
#[test]
fn sync_clear_command_without_its_enter_leaves_the_field_again() {
    let works = recorded(WORKS).replace("❯\u{a0}", "❯\u{a0}\x1b[0m/clear");
    assert_ne!(works, recorded(WORKS));
    for (name, screen) in [
        ("another command in the menu", other_command_selected()),
        ("a turn", works),
    ] {
        let mut home = typed();
        home.show(&screen);
        assert!(
            home.pass(FIELD_WAIT).is_empty(),
            "{name}: the field still shows the command"
        );
        assert_eq!(home.writes(), take_back(), "{name}");
        home.show(&field(PanelKind::Claude, ""));
        assert_eq!(
            home.pass(SETTLE_TIME),
            [ended(InputOutcome::Refused, REMOVED)],
            "{name}"
        );
        assert!(home.pass(LONG_AFTER).is_empty(), "{name}: one result");
        assert_eq!(home.writes(), take_back(), "{name}: one key and no Enter");

        // The field is free for the next message.
        home.wait(LONG_AFTER);
        assert_eq!(home.submit(&message("Check the parcel")), None, "{name}");
    }
}

#[test]
fn sync_clear_command_that_does_not_leave_the_field_is_reported_and_gets_one_key() {
    let mut home = typed();
    home.show(&other_command_selected());
    assert_eq!(home.pass(LONG_AFTER), [not_submitted(LEFT)]);
    assert!(home.pass(LONG_AFTER).is_empty());
    assert_eq!(home.writes(), take_back());
}

/// The person at the home typed between the command and the key that would remove it.
#[test]
fn sync_clear_command_stays_when_somebody_typed_behind_it() {
    let mut home = typed();
    home.show(&other_command_selected());
    assert!(home.pass(SETTLE_TIME).is_empty());
    assert!(home.terminal.sync_handle().write_input(b"s"));
    assert_eq!(home.pass(LONG_AFTER), [not_submitted(SOMEBODY_TYPED)]);
    assert_eq!(home.writes(), paste(CLEAR));

    let mut home = typed();
    home.show(&other_command_selected());
    assert!(home.pass(FIELD_WAIT).is_empty());
    assert!(home.terminal.sync_handle().write_input(b"s"));
    home.show(&field(PanelKind::Claude, ""));
    assert_eq!(home.pass(LONG_AFTER), [not_submitted(LEFT)]);
    assert_eq!(home.writes(), take_back());
}

/// The agent would read the command and the text as one line, clear its context again and lose the text.
#[test]
fn sync_message_never_joins_a_clear_command_that_stands_in_the_field() {
    let mut home = Home::new(PanelKind::Claude, &recorded(LEFT_IN_FIELD));
    home.wait(LONG_AFTER);
    assert_eq!(
        home.submit(&message("Check the parcel")),
        Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY))
    );
    let parts = paste("Check the parcel");
    assert_eq!(home.send(&parts), refused(FIELD_NOT_EMPTY));
    assert_eq!(home.send(b"\r"), refused(FIELD_NOT_EMPTY));
    assert!(home.writes().is_empty());
}

/// Claude Code waits for its hook at the end of a session. Escape then puts the command back into the field.
#[test]
fn sync_stop_does_not_reach_an_agent_that_clears_its_context() {
    const CLEARS: &str = "the agent clears its context, so a stop has no effect now";
    for key in [b"\x1b".as_slice(), b"\x03"] {
        let mut home = typed();
        home.show(&command_list());
        assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
        assert_eq!(home.send(key), refused(CLEARS), "directly after the Enter");
        home.show(&recorded(WAITS_FOR_HOOK));
        home.wait(LONG_AFTER);
        assert_eq!(home.send(key), refused(CLEARS), "while the hook runs");
        assert_eq!(home.writes(), paste_and_enter(CLEAR));

        // A person who types in the terminal itself, an answer to a prompt and a stop of a turn go out.
        assert_eq!(home.input(&raw(key, true)), Ok(()));
        home.show(CLAUDE_COMMAND);
        assert_eq!(home.send(key), Ok(()), "a prompt");
        home.show(&recorded(WORKS));
        assert_eq!(home.send(key), Ok(()), "a turn");
    }
}

/// A prompt can open directly after the Enter. Escape is an answer there.
#[test]
fn sync_stop_directly_after_a_clear_command_still_answers_a_prompt() {
    let mut home = typed();
    home.show(&command_list());
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    home.show(CLAUDE_COMMAND);
    assert_eq!(home.send(b"\x1b"), Ok(()));
}

/// A stop that waits behind the command gets free with its Enter, which is the time that brings the command back.
#[test]
fn sync_stop_that_waited_behind_a_clear_command_is_judged_after_its_enter() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    home.wait(LONG_AFTER);
    assert_eq!(home.submit(&numbered(1, message(CLEAR))), None);
    let stop = numbered(2, raw(b"\x1b", false));
    assert!(is_held(&home.held.try_hold_at(stop, home.now)));
    home.show(&command_list());
    assert_eq!(home.pass(SETTLE_TIME).len(), 1);
    let released = home.held.pop_next_due_release(home.now).expect("the stop is free");
    assert!(home.input(&released.input).is_err());
    assert_eq!(home.writes(), paste_and_enter(CLEAR));
}
