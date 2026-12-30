//! The detailed transcript view of Codex and Claude Code takes no text (SYNC-220) and no Stop (SYNC-221) from an
//! away device.
use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::AgentInputField;
use horizon_sync_protocol::Attention;

use super::marked_text::{PERMISSION, from_device};
use super::permission::{CLAUDE_TRANSCRIPT_VIEW, CODEX_COMMAND, CODEX_TRANSCRIPT_VIEW};
use super::submit::message;
use super::*;
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::sync::publisher::panel_input::message_guard::detailed_view::{
    ENTER_NOT_SENT, NOT_STOPPED, NOT_TYPED, TOOK_CHARACTER,
};

/// How long the Enter of a refused text belongs to it.
const NEXT_INPUT: Duration = Duration::from_millis(250);
const LATE: Duration = Duration::from_secs(4);

pub(super) const CODEX_KEYS: [&str; 4] = [
    "⌃space select",
    " ↑/↓ to scroll · pgup/pgdn to page · home/end to jump",
    " q close · f3 find · esc browse prompts",
    "",
];
const CODEX_SCROLLED_UP: [&str; 4] = ["New activity · end latest", "", "", ""];
/// While the person browses the prompts, an Enter takes the conversation back to the marked prompt.
const CODEX_BROWSING: [&str; 4] = [
    "",
    "› Run the tide",
    "",
    "Browsing transcript · ←→/hl prompts · ^t details · ↵ rewind · esc back",
];
const SHOW_CURSOR: &str = "\x1b[?25h";
const CODEX_SEARCH: [&str; 4] = ["Find: tide", "Type to find · full transcript · esc cancel", "", ""];

/// The view that Codex draws with `--no-alt-screen`: the older rows go into the scrollback, and each row of the
/// ordinary screen belongs to the view. The cursor is hidden, but in the search it stands behind the text.
pub(super) fn codex_view_on_ordinary_screen((rows, columns): (usize, usize), footer: [&str; 4]) -> String {
    let title = format!("/ T R A N S C R I P T{}", " /".repeat(columns / 2 - 11));
    let older = "\n".repeat(rows);
    let row = rows - 3;
    let cursor = footer[0].strip_prefix("Find: ").map_or("\x1b[?25l".into(), |text| {
        format!("\x1b[{row};{}H\x1b[?25h", "Find: ".len() + text.len() + 1)
    });
    let footer = footer
        .map(|row| row.chars().take(columns).collect::<String>())
        .join("\n");
    format!(
        "• Older row\n{older}\x1b[H{title}\n\n› Run the tide\n\n• Running make tide\n\x1b[{row};1H{footer}{cursor}\x1b[0m"
    )
}

/// A message box in the text of the view, directly above its last row.
pub(super) fn claude_view_with_box(draft: &str) -> String {
    CLAUDE_FIELD
        .replace("DRAFT", draft)
        .replace("  ? for shortcuts", "  Showing detailed transcript · ctrl+o to toggle")
}

/// The view of each agent, and the empty input field after the person closed it.
fn views() -> [(PanelKind, String, String); 9] {
    let claude_field = CLAUDE_FIELD.replace("DRAFT", "");
    let codex_field = format!("{SHOW_CURSOR}{}", CODEX_FIELD.replace("DRAFT", ""));
    [
        (
            PanelKind::Codex,
            codex_view_on_ordinary_screen((60, 200), CODEX_KEYS),
            codex_field.clone(),
        ),
        (
            PanelKind::Codex,
            codex_view_on_ordinary_screen((60, 200), CODEX_SCROLLED_UP),
            codex_field.clone(),
        ),
        (
            PanelKind::Codex,
            codex_view_on_ordinary_screen((60, 200), CODEX_BROWSING),
            codex_field.clone(),
        ),
        (
            PanelKind::Codex,
            codex_view_on_ordinary_screen((60, 200), CODEX_SEARCH),
            codex_field.clone(),
        ),
        (
            PanelKind::Codex,
            CODEX_TRANSCRIPT_VIEW.to_owned(),
            format!("\x1b[?1049l{codex_field}"),
        ),
        (
            PanelKind::Claude,
            CLAUDE_TRANSCRIPT_VIEW.replace("dialog waiting · ", ""),
            claude_field.clone(),
        ),
        (
            PanelKind::Claude,
            CLAUDE_TRANSCRIPT_VIEW.replace("dialog waiting", "working"),
            claude_field.clone(),
        ),
        (PanelKind::Claude, claude_view_with_box(""), claude_field.clone()),
        (PanelKind::Claude, CLAUDE_TRANSCRIPT_VIEW.to_owned(), claude_field),
    ]
}

#[test]
fn sync_view_gets_no_text_and_no_enter() {
    for (kind, view, field) in views() {
        for (text, marked) in [(PASTE, false), (b"Fig and plum", false), (PASTE, true)] {
            for marked_enter in [false, marked] {
                let mut home = Home::new(kind, &view);
                assert_eq!(home.input(&raw(text, marked)), refused(NOT_TYPED), "{kind:?}: {view}");
                home.wait(NEXT_INPUT);
                assert_eq!(home.input(&raw(b"\r", marked_enter)), refused(NOT_TYPED));
                assert_eq!(home.writes(), b"", "{kind:?} {text:?} {marked}");

                home.show(&field);
                assert_eq!(home.input(&raw(text, marked)), Ok(()), "the view closed");
                assert_eq!(home.input(&raw(b"\r", marked_enter)), Ok(()));
                assert_eq!(home.writes(), [text, b"\r"].concat());
            }
        }
    }
}

/// The text did not go out, so its Enter alone must not go to the field that opens.
#[test]
fn sync_enter_of_a_refused_text_stays_out_after_the_view_closed() {
    for (kind, view, field) in views() {
        for marked in [false, true] {
            let mut home = Home::new(kind, &view);
            assert_eq!(home.input(&raw(PASTE, marked)), refused(NOT_TYPED));
            home.show(&field);
            assert_eq!(home.send(b"\r"), refused(NOT_TYPED), "{kind:?} {marked}");
            assert_eq!(home.writes(), b"");
        }
    }
}

#[test]
fn sync_view_gets_no_part_of_a_text_in_more_than_one_input() {
    let parts: [&[&[u8]]; 3] = [
        &[b"\x1b[200~Fig and ", b"plum", b" now\x1b[201~"],
        &[b"\x1b[200~Fig\x1b[20", b"1~"],
        &[b"\x1b[200~Fig", b"\t", b"\x1b[201~"],
    ];
    for (kind, view, field) in views() {
        for marked in [false, true] {
            for parts in parts {
                let mut home = Home::new(kind, &view);
                for (index, part) in parts.iter().enumerate() {
                    assert_eq!(home.input(&raw(part, marked)), refused(NOT_TYPED), "{kind:?} {part:?}");
                    home.wait(NEXT_INPUT);
                    if index == 0 {
                        home.show(&field);
                    }
                }
                assert_eq!(home.send(b"\r"), refused(NOT_TYPED));
                assert_eq!(home.writes(), b"");
            }
        }
    }
}

/// The number of an own-answer row can come with the text.
#[test]
fn sync_view_gets_no_own_answer() {
    for (kind, view, _) in views() {
        for (marked, reason) in [(false, CHANGED), (true, NOT_TYPED)] {
            let mut home = Home::new(kind, &view);
            assert_eq!(home.input(&raw(KEY_AND_PASTE, marked)), refused(reason), "{kind:?}");
            assert_eq!(home.send(b"\r"), refused(reason));
            assert_eq!(home.writes(), b"");
        }
    }
}

/// A person scrolls and closes the view with keys.
#[test]
fn sync_keys_always_reach_the_view() {
    let keys: [&[u8]; 15] = [
        b"q",
        b"/",
        b" ",
        b"\x1b",
        b"\x03",
        b"\x14",
        b"\x0f",
        b"\x05",
        b"\t",
        b"\r",
        b"\x1b[A",
        b"\x1b[B",
        b"\x1b[5~",
        b"\x1b[6~",
        b"\x1b[<64;1;1M",
    ];
    for (kind, view, _) in views() {
        for marked in [false, true] {
            for key in keys {
                let mut home = Home::new(kind, &view);
                home.has(Attention::Idle);
                assert_eq!(home.input(&raw(key, marked)), Ok(()), "{kind:?} {key:?} {marked}");
                assert_eq!(home.writes(), key);
            }
        }
        for attention in [Attention::Done, Attention::Exited] {
            let mut home = Home::new(kind, &view);
            home.has(attention);
            assert_eq!(home.send(b"\x1b"), Ok(()), "{kind:?} {attention:?}: no work to stop");
        }
        // A refused text holds back only its own Enter.
        for key in keys.into_iter().filter(|key| *key != b"\r") {
            let mut home = Home::new(kind, &view);
            home.has(Attention::Idle);
            assert_eq!(home.input(&raw(PASTE, true)), refused(NOT_TYPED));
            assert_eq!(home.input(&raw(key, true)), Ok(()), "{kind:?} {key:?}");
            assert_eq!(home.input(&raw(b"\r", true)), Ok(()), "the key ended the pair");
            assert_eq!(home.writes(), [key, b"\r"].concat());
        }
    }
}

/// The view reads Escape and Ctrl+C as its own keys, so a Stop would leave the agent at work.
#[test]
fn sync_stop_stays_out_of_the_view() {
    let stops: [&[u8]; 3] = [b"\x1b", b"\x03", b"\x1b[27u"];
    for (kind, view, field) in views() {
        for attention in [
            Attention::Unspecified,
            Attention::Working,
            Attention::Background,
            Attention::NeedsYou,
        ] {
            for stop in stops {
                let mut home = Home::new(kind, &view);
                home.has(attention);
                for _ in 0..2 {
                    assert_eq!(home.send(stop), refused(NOT_STOPPED), "{kind:?} {attention:?}: {view}");
                }
                assert_eq!(home.writes(), b"");

                home.show(&field);
                assert_eq!(home.send(stop), Ok(()), "the view closed");
                assert_eq!(home.writes(), stop);
            }
        }
    }
}

/// The keys that close the view, and the keys that a person types in the terminal itself.
#[test]
fn sync_person_can_close_the_view_while_the_agent_works() {
    let close: [&[u8]; 3] = [b"q", b"\x14", b"\x0f"];
    let typed: [&[u8]; 2] = [b"\x1b", b"\x03"];
    for (kind, view, _) in views() {
        for (keys, marked) in [(&close[..], false), (&typed[..], true)] {
            for key in keys {
                let mut home = Home::new(kind, &view);
                home.has(Attention::Working);
                assert_eq!(home.input(&raw(key, marked)), Ok(()), "{kind:?} {key:?}");
                assert_eq!(home.writes(), *key);
            }
        }
    }
}

/// The words of the view in a reply do not hold a Stop back.
#[test]
fn sync_stop_passes_on_a_screen_that_is_not_the_view() {
    for (kind, field, words) in [
        (PanelKind::Codex, CODEX_FIELD, "/ T R A N S C R I P T / / /"),
        (
            PanelKind::Claude,
            CLAUDE_FIELD,
            "Showing detailed transcript · ctrl+o to toggle",
        ),
    ] {
        let screen = format!("{SHOW_CURSOR}• The reply\n{words}\n\n{}", field.replace("DRAFT", ""));
        let mut home = Home::new(kind, &screen);
        home.has(Attention::Working);
        assert_eq!(home.send(b"\x1b"), Ok(()), "{kind:?}");
        assert_eq!(home.writes(), b"\x1b");
    }
}

/// One character can be a key of the view or a message.
#[test]
fn sync_enter_behind_one_character_stays_out_of_the_view() {
    for (kind, view, field) in views() {
        let mut home = Home::new(kind, &view);
        assert_eq!(home.send(b"y"), Ok(()));
        assert_eq!(home.send(b"\r"), refused(TOOK_CHARACTER), "{kind:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "a second Enter is a key");

        let mut home = Home::new(kind, &field);
        assert_eq!(home.send(b"y"), Ok(()));
        home.show(&view);
        assert_eq!(home.send(b"\r"), refused(ENTER_NOT_SENT), "{kind:?}");
        assert_eq!(home.writes(), b"y");
    }
}

/// The text is already in the field, or the view took a part of it.
#[test]
fn sync_enter_stays_out_when_the_view_opened_after_the_text() {
    for (kind, view, field) in views() {
        for (text, marked) in [(PASTE, false), (b"Fig and plum", false), (PASTE, true)] {
            let mut home = Home::new(kind, &field);
            assert_eq!(home.input(&raw(text, marked)), Ok(()));
            home.show(&view);
            home.wait(LATE);
            let reason = if marked && view.contains("dialog waiting") {
                crate::panel::conversation::permission_decision::PROMPT_OUT_OF_VIEW
            } else {
                ENTER_NOT_SENT
            };
            assert_eq!(home.send(b"\r"), refused(reason), "{kind:?} {marked}: {view}");
            assert_eq!(home.writes(), text);
            assert!(home.held.active_pastes.is_empty(), "a model change waits for no Enter");
        }
        // Without its end mark the agent would read the next keys as text.
        for marked in [false, true] {
            let mut home = Home::new(kind, &field);
            assert_eq!(home.input(&raw(b"\x1b[200~Fig ", marked)), Ok(()));
            home.show(&view);
            assert_eq!(home.input(&raw(b"and plum\x1b[201~", marked)), Ok(()), "{kind:?}");
            assert!(home.send(b"\r").is_err());
            assert_eq!(home.writes(), b"\x1b[200~Fig and plum\x1b[201~");
        }
    }
}

#[test]
fn sync_two_devices_do_not_share_a_refusal_in_the_view() {
    for (kind, view, field) in views() {
        for marked in [false, true] {
            let mut home = Home::new(kind, &view);
            assert_eq!(home.input(&raw(PASTE, marked)), refused(NOT_TYPED));
            home.show(&field);
            // The other device types a complete message between the text and the Enter of the first one.
            for bytes in [PASTE, b"\r"] {
                assert_eq!(home.input(&from_device("away-2", raw(bytes, marked))), Ok(()));
            }
            assert_eq!(home.send(b"\r"), refused(NOT_TYPED), "{kind:?} {marked}");
            assert_eq!(home.writes(), [PASTE, b"\r"].concat());
        }
    }
}

/// Only the rows that the agent draws for the view count.
#[test]
fn sync_text_passes_on_a_screen_that_is_not_the_view() {
    let codex_quote = format!(
        "\x1b[?1049h• Notes\n{}",
        CODEX_TRANSCRIPT_VIEW.replace("\x1b[?1049h", "")
    );
    let claude_view = CLAUDE_TRANSCRIPT_VIEW.replace("dialog waiting · ", "");
    let claude_quote = format!("{claude_view}\n{}", CLAUDE_FIELD.replace("DRAFT", ""));
    for (kind, screen) in [
        (PanelKind::Codex, codex_quote.as_str()),
        (
            PanelKind::Codex,
            "\x1b[?1049h/ T R A N S C R I P T /\n\n• Running make tide\n",
        ),
        (PanelKind::Codex, "\x1b[?1049h\x1b[2m• \x1b[0mAll done.\n"),
        (PanelKind::Codex, &claude_view),
        (PanelKind::Claude, &claude_quote),
        (PanelKind::Claude, "\x1b[?1049h  notes.txt\n\n  1 row\n"),
        (PanelKind::Claude, CODEX_TRANSCRIPT_VIEW),
        (PanelKind::Shell, CODEX_TRANSCRIPT_VIEW),
        (PanelKind::Shell, &claude_view),
    ] {
        for marked in [false, true] {
            let mut home = Home::new(kind, screen);
            assert_eq!(home.input(&raw(PASTE, marked)), Ok(()), "{kind:?}: {screen}");
            assert_eq!(home.input(&raw(b"\r", marked)), Ok(()));
            assert_eq!(home.writes(), [PASTE, b"\r"].concat());
        }
    }
}

/// The device then sends the text and its Enter as two inputs, and the home refuses those.
#[test]
fn sync_submitted_message_in_the_view_goes_back_untyped() {
    for (kind, view, _) in views() {
        let mut home = Home::new(kind, &view);
        let now = home.now;
        let result = evaluate_panel_input(&message("Fig"), Some(&home.panel), 1_000, &mut home.held, false, now);
        assert_eq!(result.outcome, InputOutcome::SubmitUnavailable, "{kind:?}");
        assert!(result.delayed_submit.is_none());
        assert_eq!(home.send(PASTE), refused(NOT_TYPED));
        assert_eq!(home.send(b"\r"), refused(NOT_TYPED));
        assert_eq!(home.writes(), b"");
    }
}

/// Without the last row of the view, the same box is the input field.
#[test]
fn sync_box_in_the_view_is_not_the_input_field() {
    let view = claude_view_with_box("");
    let field = CLAUDE_FIELD.replace("DRAFT", "");
    for (screen, is_field) in [(&view, false), (&field, true)] {
        let home = Home::new(PanelKind::Claude, screen);
        let live = LiveAgentScreen::read(AgentKind::Claude, &home.terminal.sync_handle());
        assert_eq!(live.shows_transcript_view, !is_field, "{screen}");
        assert_eq!(live.field == AgentInputField::Empty, is_field, "{screen}");
        assert_eq!(live.field == AgentInputField::Unavailable, !is_field, "{screen}");
    }
}

/// Codex draws the view again for the new size. An away device can have about 45 columns.
#[test]
fn sync_view_of_codex_on_the_ordinary_screen_follows_the_size_of_the_panel() {
    for (rows, columns) in [(30_u16, 45_u16), (24, 32), (12, 60), (50, 101)] {
        for footer in [CODEX_KEYS, CODEX_SCROLLED_UP, CODEX_BROWSING, CODEX_SEARCH] {
            for marked in [false, true] {
                let size = (usize::from(rows), usize::from(columns));
                let view = codex_view_on_ordinary_screen(size, footer);
                let mut home = Home::new(PanelKind::Codex, &codex_view_on_ordinary_screen((60, 200), footer));
                home.terminal.resize_test_grid(rows, columns);
                home.show(&view);
                assert_eq!(home.input(&raw(PASTE, marked)), refused(NOT_TYPED), "{size:?} {view}");
                assert_eq!(home.input(&raw(b"\r", marked)), refused(NOT_TYPED));
                assert_eq!(home.writes(), b"");

                home.show(&format!("{SHOW_CURSOR}{}", CODEX_FIELD.replace("DRAFT", "")));
                assert_eq!(home.input(&raw(PASTE, marked)), Ok(()), "the view closed: {size:?}");
                assert_eq!(home.input(&raw(b"\r", marked)), Ok(()));
                assert_eq!(home.writes(), [PASTE, b"\r"].concat());
            }
        }
    }
}

/// Rows of the view that stay after it closed do not count.
#[test]
fn sync_text_passes_after_the_view_of_codex_closed_on_the_ordinary_screen() {
    let view = codex_view_on_ordinary_screen((60, 200), CODEX_KEYS);
    let field = format!("{SHOW_CURSOR}{}", CODEX_FIELD.replace("DRAFT", ""));
    for marked in [false, true] {
        for closed in [
            Closed::Cleared,
            Closed::InScrollback,
            Closed::RowsStay,
            Closed::ProgramEnded,
        ] {
            let mut home = Home::new(PanelKind::Codex, &view);
            assert_eq!(home.input(&raw(PASTE, marked)), refused(NOT_TYPED));
            home.wait(LATE);
            match closed {
                Closed::Cleared => home.show(&field),
                Closed::InScrollback => home.clear_and_show(&field),
                // The title is still the first row, and the field or a shell is below the older rows.
                Closed::RowsStay | Closed::ProgramEnded => {
                    let below = match closed {
                        Closed::RowsStay => field.clone(),
                        _ => format!("{SHOW_CURSOR}user@host:~$ "),
                    };
                    show_below_old_title(&home, 54, &below);
                }
            }
            assert_eq!(home.input(&raw(PASTE, marked)), Ok(()), "{closed:?} {marked}");
            assert_eq!(home.input(&raw(b"\r", marked)), Ok(()));
            assert_eq!(home.writes(), [PASTE, b"\r"].concat());
        }
    }
}

/// The view closed, but its title stays in the first row of the ordinary screen.
fn show_below_old_title(home: &Home, row: usize, below: &str) {
    let below = below.trim_end_matches('\n').replace('\n', "\r\n");
    home.terminal
        .feed_test_bytes(format!("\x1b[{row};1H\x1b[J{below}").as_bytes());
    home.terminal.sync_handle().output_wake.bump_generation();
    let rows = home.terminal.last_lines_text(60);
    assert!(rows.starts_with("/ T R A N S C R I P T"), "{rows}");
}

/// Below an old title, the cursor decides. Without a cursor the home cannot know that the view closed.
#[test]
fn sync_old_title_of_codex_holds_a_text_back_only_without_a_cursor() {
    let view = codex_view_on_ordinary_screen((60, 200), CODEX_KEYS);
    let field = CODEX_FIELD.replace("DRAFT", "");
    let works = format!("• Working (10s • esc to interrupt)\n\n{field}");
    for below in [works.as_str(), &field, "user@host:~$ "] {
        for marked in [false, true] {
            let mut home = Home::new(PanelKind::Codex, &view);
            show_below_old_title(&home, 3, below);
            assert_eq!(home.input(&raw(PASTE, marked)), refused(NOT_TYPED), "{below}");
            assert_eq!(home.input(&raw(b"\r", marked)), refused(NOT_TYPED));
            home.has(Attention::Working);
            assert_eq!(home.send(b"\x03"), refused(NOT_STOPPED), "{below}");
            home.has(Attention::Idle);
            assert_eq!(home.input(&raw(b"\x03", marked)), Ok(()), "keys pass");
            assert_eq!(home.writes(), b"\x03");

            show_below_old_title(&home, 3, &format!("{below}{SHOW_CURSOR}"));
            assert_eq!(home.input(&raw(PASTE, marked)), Ok(()), "{below}");
            assert_eq!(home.input(&raw(b"\r", marked)), Ok(()));
            assert_eq!(home.writes(), [b"\x03", PASTE, b"\r"].concat());
        }
    }
}

/// A menu below an old title keeps its own reason. The option keys of the menu are keys.
#[test]
fn sync_menu_below_an_old_title_of_codex_keeps_its_own_reason() {
    let view = codex_view_on_ordinary_screen((60, 200), CODEX_KEYS);
    let permission = CODEX_COMMAND.replace("\\x1b", "\x1b");
    for (menu, reason) in [(permission.as_str(), PERMISSION), (CODEX_FORM, CHOOSE)] {
        for cursor in ["", SHOW_CURSOR] {
            let rows: Vec<_> = menu.trim_end().lines().collect();
            let menu = format!("{}{cursor}", rows[rows.len().saturating_sub(40)..].join("\n"));
            let mut home = Home::new(PanelKind::Codex, &view);
            show_below_old_title(&home, 3, &menu);
            assert_eq!(home.send(PASTE), refused(reason), "{cursor:?}: {menu}");
            assert_eq!(home.send(b"\r"), refused(reason));
            assert_eq!(home.writes(), b"");

            // A text with the mark passes as terminal input when the home knows that the view closed.
            let mut home = Home::new(PanelKind::Codex, &view);
            show_below_old_title(&home, 3, &menu);
            let is_view = cursor.is_empty();
            let passes = if is_view { refused(NOT_TYPED) } else { Ok(()) };
            assert_eq!(home.input(&raw(PASTE, true)), passes, "{cursor:?}: {menu}");
            assert_eq!(home.writes(), if is_view { b"" } else { PASTE });
            assert_eq!(home.input(&raw(b"1", true)), Ok(()), "keys pass");
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Closed {
    Cleared,
    InScrollback,
    RowsStay,
    ProgramEnded,
}
