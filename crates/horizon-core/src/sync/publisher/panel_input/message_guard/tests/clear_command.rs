//! The command that clears the context of an agent, as one input with its Enter (CONV-335, SYNC-183).
use super::submit::{
    LONG_AFTER, NO_PROOF_TEXT, NOT_SHOWN, PROMPT_OPENED, SETTLE_TIME, SOMEBODY_TYPED, delivered, ended, field, message,
    not_submitted, paste, paste_and_enter, recorded,
};
use super::*;

const CLEAR: &str = "/clear";
/// `/clear` in the field, with the menu that the real program opens below it.
const COMMAND_LIST: &str = screen!("claude-2-1-358-clear-menu-100-columns");
const WORKS: &str = screen!("draft-chrome/claude-04a-working-empty-draft");

fn command_list() -> String {
    recorded(COMMAND_LIST)
}

/// Claude Code that received the command and did not paint it yet.
fn typed() -> Home {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    home.wait(LONG_AFTER);
    assert_eq!(home.submit(&message(CLEAR)), None);
    assert_eq!(home.writes(), paste(CLEAR));
    home
}

#[test]
fn sync_clear_command_gets_its_enter_one_time_when_the_field_shows_it() {
    let mut home = typed();
    assert!(home.pass(SETTLE_TIME * 2).is_empty(), "the field shows no command yet");
    home.show(&command_list());
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    assert!(home.pass(LONG_AFTER).is_empty(), "one result");
    assert_eq!(home.writes(), paste_and_enter(CLEAR), "one Enter");
}

#[test]
fn sync_clear_command_is_not_typed_unless_the_agent_waits_with_an_empty_field() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, "half a text"));
    home.wait(LONG_AFTER);
    assert_eq!(
        home.submit(&message(CLEAR)),
        Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY))
    );
    assert!(home.writes().is_empty());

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
    let changes: [(&str, Change, &str); 5] = [
        ("a prompt", |home| home.show(CLAUDE_COMMAND), PROMPT_OPENED),
        (
            "a key of somebody",
            |home| {
                assert!(home.terminal.sync_handle().write_input(b"x"));
                home.show(&command_list());
            },
            SOMEBODY_TYPED,
        ),
        ("a turn", |home| home.show(&recorded(WORKS)), NOT_SHOWN),
        (
            "a joined text",
            |home| home.show(&field(PanelKind::Claude, "half a text /clear")),
            NOT_SHOWN,
        ),
        (
            "another command in the menu",
            |home| home.show(&command_list().replace("  \x1b[38;2;177;185;249m❯ /", "  \x1b[38;2;177;185;249m❯ /a-")),
            NOT_SHOWN,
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
fn sync_clear_command_in_the_field_of_a_working_agent_gets_no_enter() {
    let works = recorded(WORKS).replace("❯ ", "❯ /clear");
    assert_ne!(works, recorded(WORKS));
    let mut home = typed();
    home.show(&works);
    assert_eq!(home.pass(LONG_AFTER), [not_submitted(NOT_SHOWN)]);
    assert_eq!(home.writes(), paste(CLEAR));
}
