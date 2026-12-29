//! Menus whose second option is longer than a row. The rows are recordings of Codex 0.180.0 or the output of the wrap
//! library that it uses.

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, document};

use super::*;

const RECORDED_72: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/codex-0-180-0-long-command-72-columns.txt");
const RECORDED_120: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/codex-0-180-0-long-command-120-columns.txt");
const LIST: &str = "cat notes/harbour-list.txt && echo this is a plain sample text that only makes the line longer than \
                    one row >> notes/harbour-copy.txt";
const LIST_72: &str = "  $ cat notes/harbour-list.txt && echo this is a plain sample text
  that only makes the line longer than one row >> notes/harbour-
  copy.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `cat notes/
     harbour-list.txt && echo this is a plain sample text that only
     makes the line longer than one row >> notes/harbour-copy.txt` (p)";
const LIST_120: &str =
    "  $ cat notes/harbour-list.txt && echo this is a plain sample text that only makes the line longer than one row >>
  notes/harbour-copy.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `cat notes/harbour-list.txt && echo this is a plain sample
     text that only makes the line longer than one row >> notes/harbour-copy.txt` (p)";

/// The menu of Codex around `rows`: the command, the first option and the second option.
fn menu_of(rows: &str) -> String {
    format!(
        "  {COMMAND}\n\n  Environment: local\n\n{rows}\n  3. No, and tell Codex what to do differently (esc)\n\n  {FOOTER}"
    )
}

fn screen_of(columns: u16, text: &str) -> Terminal {
    let (terminal, _mirror) = Terminal::spawn_synced_mirror(30, columns, 100);
    terminal.set_program_title_for_test(TITLE);
    terminal.feed_static_bytes(text.replace('\n', "\r\n").as_bytes());
    terminal
}

/// The label of the second option when the reader finds the menu in `text` and `terminal` proves it.
fn proved(terminal: &Terminal, text: &str) -> Option<String> {
    let lines = TerminalLines::from_raw_lines(0, text.lines());
    let doc = document::build(AgentKind::Codex, &lines, None);
    let prompt = doc.permission_prompt?;
    let mut source = TitleSource::default();
    source.prove(terminal, terminal.prompt_generation(), Some(&prompt));
    source.permission.map(|_| prompt.options[1].label.clone())
}

/// The proof of a menu that Codex draws with `rows` on a grid of `columns`.
fn proved_at(columns: u16, rows: &str) -> Option<String> {
    let text = menu_of(rows);
    proved(&screen_of(columns, &text), &text)
}

/// The proof of the recording `text` on a grid of `rows`. The reader gets all rows of the recording.
fn proved_recording(rows: u16, columns: u16, text: &str) -> Option<String> {
    let text = text.trim_end_matches('\n');
    let (terminal, _mirror) = Terminal::spawn_synced_mirror(rows, columns, 100);
    terminal.set_program_title_for_test(TITLE);
    terminal.feed_static_bytes(text.replace('\n', "\r\n").as_bytes());
    proved(&terminal, text)
}

fn label(command: &str) -> String {
    format!("Yes, and don't ask again for commands that start with `{command}` (p)")
}

#[test]
fn sync_the_recorded_menu_of_a_long_command_proves_its_full_label() {
    for (columns, text, mark) in [(72, RECORDED_72, "24708b"), (120, RECORDED_120, "34afa3")] {
        let command = format!(
            "touch mark-{mark}.txt && echo this is a harmless sample text that only makes the line longer than one row \
             of a panel >> mark-{mark}.txt"
        );
        assert_eq!(
            proved_recording(30, columns, text),
            Some(label(&command)),
            "{columns} columns"
        );
    }
}

#[test]
fn sync_a_menu_that_the_top_of_the_screen_cuts_has_no_buttons() {
    // The title of the menu is row 13 of 30 at 72 columns. It is the first row of a screen with 18 rows.
    assert!(proved_recording(18, 72, RECORDED_72).is_some());
    for rows in (4..18).rev() {
        assert_eq!(proved_recording(rows, 72, RECORDED_72), None, "{rows} rows");
    }
}

#[test]
fn sync_a_cut_option_proves_its_full_label_at_each_width() {
    assert_eq!(proved_at(72, LIST_72), Some(label(LIST)));
    assert_eq!(proved_at(120, LIST_120), Some(label(LIST)));
    let rows = "  $ cat notes/harbour-list.txt && echo this is a plain sample text that only
  makes the line longer than one row >> notes/harbour-copy.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `cat notes/harbour-
     list.txt && echo this is a plain sample text that only makes the line
     longer than one row >> notes/harbour-copy.txt` (p)";
    assert_eq!(proved_at(80, rows), Some(label(LIST)));
    let rows = "  $ cat notes/harbour-list.txt && echo this is a plain
  sample text that only makes the line longer than one row
  >> notes/harbour-copy.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with
     `cat notes/harbour-list.txt && echo this is a plain
     sample text that only makes the line longer than one
     row >> notes/harbour-copy.txt` (p)";
    assert_eq!(proved_at(60, rows), Some(label(LIST)));
    let rows = format!("  $ {LIST}\n\n› 1. Yes, proceed (y)\n  2. {}", label(LIST));
    assert_eq!(proved_at(200, &rows), Some(label(LIST)));
    // The last option and the footer have no room here, so the menu has no buttons.
    let rows = "  $ cat notes/harbour-list.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for
     commands that start with `cat notes/
     harbour-list.txt` (p)
  3. No, and tell Codex what to do
     differently (esc)

  Press enter to confirm or esc to cance";
    let text = format!("  Would you like to run the following\n  command?\n\n{rows}");
    assert_eq!(proved(&screen_of(40, &text), &text), None);
    // The footer has room here, but the title has not.
    let rows = "  $ cat notes/harbour-list.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands
     that start with `cat notes/harbour-
     list.txt` (p)
  3. No, and tell Codex what to do
     differently (esc)

  Press enter to confirm or esc to cancel";
    let text = format!("  Would you like to run the following\n  command?\n\n{rows}");
    assert_eq!(proved(&screen_of(44, &text), &text), None);
}

#[test]
fn sync_a_cut_option_keeps_wide_characters_and_a_word_wider_than_a_row() {
    let rows = "  $ echo 今日の港の一覧と潮位表と船の名前と天気と風の強さと波の高さと月の形 &&
  echo done with the list

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `echo 今日の港の一覧
     と潮位表と船の名前と天気と風の強さと波の高さと月の形 && echo done with the
     list` (p)";
    let command = "echo 今日の港の一覧と潮位表と船の名前と天気と風の強さと波の高さと月の形 && echo done with the list";
    assert_eq!(proved_at(80, rows), Some(label(command)));

    let word =
        "harbourlistwithoutanycutinitsnamewhichiswiderthanarowofthepanelandsoitiscutinthemiddleofthewordbycodex.txt";
    let rows = format!(
        "  $ cat notes/\n  {word}\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with \
         `cat notes/\n     {word}` (p)"
    );
    // The command has a new row at the same place, so nothing tells whether a space was there.
    assert_eq!(proved_at(120, &rows), None);
    let rows = "  $ cat notes/
  harbourlistwithoutanycutinitsnamewhichiswiderthanarowofthepanelandsoitiscuti
  nthemiddleofthewordbycodex.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `cat notes/
     harbourlistwithoutanycutinitsnamewhichiswiderthanarowofthepanelandsoitiscut
     inthemiddleofthewordbycodex.txt` (p)";
    assert_eq!(proved_at(80, rows), None);
}

#[test]
fn sync_a_cut_that_can_stand_for_two_commands_has_no_buttons() {
    let rows = |command: &str| {
        format!(
            "  $ {command}\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `cat notes/\n     \
             harbour-list.txt and then a long tail of words up to the end` (p)"
        )
    };
    let tail = "and then a long tail of words up to the end";
    let one_word = rows(&format!("cat notes/harbour-list.txt {tail}"));
    assert_eq!(
        proved_at(72, &one_word),
        Some(label(&format!("cat notes/harbour-list.txt {tail}")))
    );
    let two_words = rows(&format!("cat notes/ harbour-list.txt {tail}"));
    assert_eq!(
        proved_at(72, &two_words),
        Some(label(&format!("cat notes/ harbour-list.txt {tail}")))
    );
    for command in [
        "cat notes/ harbour-list.txt notes/harbour-list.txt",
        "cat notes/  harbour-list.txt",
        "other",
    ] {
        assert_eq!(proved_at(72, &rows(command)), None, "{command}");
    }
}

#[test]
fn sync_command_text_that_looks_like_the_menu_has_no_buttons() {
    // The same text inside a row of the command and of the option is only text.
    let rows = "  $ echo the harbour list for today has these rows and then it says 3. No, and
  tell Codex what to do differently (esc) at the end

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `echo the harbour
     list for today has these rows and then it says 3. No, and tell Codex what
     to do differently (esc) at the end` (p)";
    let command = "echo the harbour list for today has these rows and then it says 3. No, and tell Codex what to do \
                   differently (esc) at the end";
    assert_eq!(proved_at(80, rows), Some(label(command)));

    for lower in [
        "3. No, and tell Codex what to do differently (esc)",
        "› 1. Yes, proceed (y)",
        "Press enter to confirm or esc to cancel",
    ] {
        let rows = format!(
            "  $ echo the list of the harbour {lower}\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for \
             commands that start with `echo the list of the harbour\n     {lower}` (p)"
        );
        assert_eq!(proved_at(88, &rows), None, "{lower}");
    }
}

#[test]
fn sync_rows_that_codex_does_not_draw_have_no_buttons() {
    let second = "\n     text that only";
    for (from, to) in [
        // A wrong indent, an empty row, a row that is not a part of the option, and a missing row.
        (second, "\n      text that only"),
        (second, "\n    text that only"),
        (second, "\n\n     text that only"),
        (second, "\n     Choose a color\n     text that only"),
        (second, "\n     that only"),
        // The last word has room on the row above.
        ("sample\n     text that", "\n     sample text that"),
    ] {
        let rows = LIST_120.replace(from, to);
        assert_ne!(rows, LIST_120);
        assert_ne!(proved_at(120, &rows), Some(label(LIST)), "{to:?}");
    }
    let text = menu_of(LIST_120).replace("(esc)\n", "(esc)\n     and one more row\n");
    assert_eq!(proved(&screen_of(120, &text), &text), None);
}

#[test]
fn sync_a_cut_option_has_no_buttons_after_a_resize_until_codex_draws_again() {
    let text = menu_of(LIST_72);
    // Rows for 72 columns on a wider grid.
    assert_eq!(proved(&screen_of(120, &text), &text), None);

    let text = menu_of(LIST_120);
    let mut terminal = screen_of(120, &text);
    assert_eq!(proved(&terminal, &text), Some(label(LIST)));
    for columns in [100, 72, 200] {
        terminal.resize_test_grid(30, columns);
        assert_eq!(proved(&terminal, &text), None, "{columns} columns");
    }

    let mut home = Home::new();
    let open = home.open();
    home.terminal.resize_test_grid(10, 60);
    assert!(!home.answer(&open), "an answer to the menu before the resize");
    assert_eq!(home.look(Instant::now()), None);
    assert_eq!(home.keys(), b"");
}

#[test]
fn sync_a_command_that_the_screen_shows_in_part_has_no_buttons() {
    let options = "\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for this command in this session (p)";
    let full = format!("  $ cat notes/one.txt\n  cat notes/two.txt{options}");
    assert!(proved_at(120, &full).is_some());
    let clipped = format!("  $ cat notes/one.txt\n  [… 41 lines] ^a view all{options}");
    assert_eq!(proved_at(120, &clipped), None);
    // A command that holds a second heading. The reader can start at either one.
    let second = format!("  $ cat notes/one.txt\n  {COMMAND}\n  $ cat notes/two.txt{options}");
    assert_eq!(proved_at(120, &second), None);
}
