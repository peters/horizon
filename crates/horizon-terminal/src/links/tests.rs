use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi;

use super::{find_file_path_at_column, find_url_at_column, hyperlink_at};
use crate::logical_line::{RowJoin, logical_line_at};
use crate::test_size::TestSize;
use crate::{Target, TargetSpan, target_at, target_span_at};

fn test_term(rows: usize, cols: usize, bytes: &[u8]) -> Term<VoidListener> {
    let config = term::Config {
        scrolling_history: 256,
        ..term::Config::default()
    };
    let mut term = Term::new(config, &TestSize::new(rows, cols), VoidListener);
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
    parser.advance(&mut term, bytes);
    term
}

fn at(line: i32, col: usize) -> Point {
    Point::new(Line(line), Column(col))
}

fn uri_at(term: &Term<VoidListener>, point: Point) -> Option<String> {
    hyperlink_at(term, point).map(|hyperlink| hyperlink.uri().to_owned())
}

fn text(target: Option<Target>) -> Option<String> {
    target.map(Target::into_text)
}

#[test]
fn target_at_returns_osc8_uri_for_labeled_text() {
    let term = test_term(24, 80, b"Read \x1b]8;;https://x.ai/terms\x07Terms\x1b]8;;\x07");

    assert_eq!(
        target_at(&term, at(0, 5)),
        Some(Target::Hyperlink("https://x.ai/terms".to_string()))
    );
    assert_eq!(uri_at(&term, at(0, 9)), Some("https://x.ai/terms".to_string()));
    assert_eq!(uri_at(&term, at(0, 0)), None);
    assert_eq!(target_at(&term, at(0, 0)), None);
}

#[test]
fn target_at_joins_hard_wrapped_url_rows_but_not_paths() {
    let url = format!("https://example.com/{}", "a".repeat(100));
    let (url_head, url_tail) = url.split_at(80);
    let path = format!("/tmp/{}", "b".repeat(75));
    let row_filling_url = format!("https://example.com/{}", "c".repeat(60));
    let bytes = format!("{url_head}\r\n{url_tail}\r\n{path}\r\nc/file.rs\r\n{row_filling_url}\r\n/tmp/file.rs");
    let term = test_term(24, 80, bytes.as_bytes());

    assert_eq!(target_at(&term, at(0, 79)), Some(Target::Url(url.clone())));
    assert_eq!(text(target_at(&term, at(1, 3))), Some(url));
    assert_eq!(target_at(&term, at(2, 10)), Some(Target::Path(path)));
    assert_eq!(target_at(&term, at(3, 3)), Some(Target::Path("c/file.rs".to_string())));
    assert_eq!(text(target_at(&term, at(4, 30))), Some(row_filling_url));
    assert_eq!(text(target_at(&term, at(5, 3))), Some("/tmp/file.rs".to_string()));
}

#[test]
fn target_at_reads_a_line_in_the_history() {
    let term = test_term(2, 40, b"see https://example.com/history\r\n\r\n\r\nnow");

    assert_eq!(
        target_at(&term, at(-2, 8)),
        Some(Target::Url("https://example.com/history".to_string()))
    );
    assert_eq!(target_at(&term, at(-3, 0)), None);
    assert_eq!(target_at(&term, at(2, 0)), None);
    assert_eq!(target_at(&term, at(0, 40)), None);
}

#[test]
fn wrapped_url_detection_includes_continuation_rows() {
    let url = "https://example.com/very/long/path";
    let term = test_term(4, 12, url.as_bytes());

    let line = logical_line_at(&term, at(2, 4), RowJoin::SoftWraps).expect("wrapped line should be present");

    assert_eq!(find_url_at_column(&line.chars, line.column), Some(url.to_string()));
}

#[test]
fn osc8_hyperlink_is_detected_at_labeled_cells() {
    let term = test_term(4, 40, b"Read \x1b]8;;https://x.ai/terms\x07Terms\x1b]8;;\x07 and more");

    assert_eq!(uri_at(&term, at(0, 5)), Some("https://x.ai/terms".to_string()));
    assert_eq!(uri_at(&term, at(0, 9)), Some("https://x.ai/terms".to_string()));
    assert_eq!(uri_at(&term, at(0, 0)), None);
    assert_eq!(uri_at(&term, at(0, 11)), None);
}

#[test]
fn osc8_hyperlink_takes_priority_over_visible_url_text() {
    let term = test_term(4, 40, b"\x1b]8;;https://x.ai/terms\x07https://example.com\x1b]8;;\x07");

    assert_eq!(uri_at(&term, at(0, 0)), Some("https://x.ai/terms".to_string()));
    assert_eq!(uri_at(&term, at(0, 8)), Some("https://x.ai/terms".to_string()));
    assert_eq!(
        target_at(&term, at(0, 8)),
        Some(Target::Hyperlink("https://x.ai/terms".to_string()))
    );
}

#[test]
fn url_detected_at_clicked_column() {
    let line: Vec<char> = "Created: https://github.com/foo/bar/issues/123".chars().collect();
    assert_eq!(
        find_url_at_column(&line, 10),
        Some("https://github.com/foo/bar/issues/123".to_string()),
    );
}

#[test]
fn click_outside_url_returns_none() {
    let line: Vec<char> = "Created: https://github.com/foo".chars().collect();
    assert_eq!(find_url_at_column(&line, 0), None);
}

#[test]
fn trailing_punctuation_stripped_from_url() {
    let line: Vec<char> = "See https://example.com.".chars().collect();
    assert_eq!(find_url_at_column(&line, 5), Some("https://example.com".to_string()),);
}

#[test]
fn http_and_file_schemes_detected() {
    let line: Vec<char> = "open http://localhost:3000/api".chars().collect();
    assert_eq!(
        find_url_at_column(&line, 6),
        Some("http://localhost:3000/api".to_string()),
    );

    let line: Vec<char> = "file:///home/user/doc.pdf rest".chars().collect();
    assert_eq!(
        find_url_at_column(&line, 0),
        Some("file:///home/user/doc.pdf".to_string()),
    );
}

#[test]
fn markdown_link_target_strips_unmatched_closing_parenthesis() {
    let line: Vec<char> = "[YouPark.no](https://youpark.no)".chars().collect();
    assert_eq!(find_url_at_column(&line, 15), Some("https://youpark.no".to_string()),);
}

#[test]
fn balanced_parentheses_preserved_in_url() {
    let line: Vec<char> = "See https://example.com/a(b)".chars().collect();
    assert_eq!(
        find_url_at_column(&line, 10),
        Some("https://example.com/a(b)".to_string()),
    );
}

#[test]
fn absolute_file_path_detected() {
    let line: Vec<char> = "error at /home/user/project/src/main.rs rest".chars().collect();
    assert_eq!(
        find_file_path_at_column(&line, 10),
        Some("/home/user/project/src/main.rs".to_string()),
    );
}

#[test]
fn home_relative_path_detected() {
    let line: Vec<char> = "see ~/project/config.yaml for details".chars().collect();
    assert_eq!(
        find_file_path_at_column(&line, 5),
        Some("~/project/config.yaml".to_string()),
    );
}

#[test]
fn line_col_suffix_stripped_from_path() {
    let line: Vec<char> = "error: /src/lib.rs:42:15 something".chars().collect();
    assert_eq!(find_file_path_at_column(&line, 8), Some("/src/lib.rs".to_string()),);
}

#[test]
fn click_outside_path_returns_none() {
    let line: Vec<char> = "error at /home/user/file.rs".chars().collect();
    assert_eq!(find_file_path_at_column(&line, 0), None);
}

#[test]
fn bare_slash_not_detected_as_path() {
    let line: Vec<char> = "a / b".chars().collect();
    assert_eq!(find_file_path_at_column(&line, 2), None);
}

#[test]
fn url_takes_priority_over_path() {
    let line: Vec<char> = "see file:///home/user/doc.pdf".chars().collect();
    // find_url_at_column should match file:// scheme first
    assert!(find_url_at_column(&line, 5).is_some());
}

#[test]
fn sync_pairing_link_is_one_url_instead_of_a_home_file() {
    for link in [
        "horizon://pair?home=studio.example.ts.net&code=ABCD-2345",
        "HORIZON://PAIR?code=abcd2345&home=[::1]:9443",
    ] {
        let term = test_term(4, 80, format!("Link  ({link}). /tmp/photo.png").as_bytes());
        for col in 7..7 + link.len() {
            assert_eq!(
                target_at(&term, at(0, col)),
                Some(Target::Url(link.into())),
                "column {col}"
            );
            assert_eq!(crate::path_at_joining_full_rows(&term, at(0, col)), None);
        }
        assert_eq!(target_at(&term, at(0, 7 + link.len())), None);
        assert_eq!(
            text(target_at(&term, at(0, 11 + link.len()))).as_deref(),
            Some("/tmp/photo.png")
        );
    }
}

#[test]
fn sync_pairing_link_survives_terminal_and_program_wraps() {
    let link = "horizon://pair?home=studio.example.ts.net:9443&code=ABCD-2345";
    for split in [7, 37, link.len() - 4, link.len() - 1] {
        let (head, tail) = link.split_at(split);
        let term = test_term(4, split + 6, format!("Link  {head}\r\n{tail}").as_bytes());
        for point in [at(0, 6), at(1, 0)] {
            assert_eq!(target_at(&term, point), Some(Target::Url(link.into())), "split {split}");
        }
    }
    for separator in ["", "\r\n"] {
        let (head, tail) = link.split_at(40);
        let term = test_term(4, 40, format!("{head}{separator}{tail}").as_bytes());
        for point in [at(0, 2), at(0, 10), at(1, 3)] {
            assert_eq!(target_at(&term, point), Some(Target::Url(link.into())));
        }
    }
}

#[test]
fn sync_pairing_link_preserves_the_target_for_confirmation() {
    let link = "horizon://pair?home=studio&code=ABCD-2345";
    for row in [
        format!("\x1b]8;;{link}\x07Read this\x1b]8;;\x07"),
        format!("\x1b]8;;{link}\x07{link}\x1b]8;;\x07"),
        link.replace("studio", "\x1b[8mstudio\x1b[28m"),
        link.replace("studio", "studio\u{0301}"),
        link.replace("studio", "\x1b[31;41mstudio\x1b[0m"),
        format!("x{link}"),
    ] {
        let term = test_term(4, 80, row.as_bytes());
        assert_eq!(text(target_at(&term, at(0, 3))).as_deref(), Some(link));
    }
    let term = test_term(4, 80, format!("`{link}`").as_bytes());
    assert_eq!(target_at(&term, at(0, link.len() + 1)), None);
    let url = format!("https://example.org/?next={link}");
    let term = test_term(4, 80, url.as_bytes());
    assert_eq!(text(target_at(&term, at(0, 32))), Some(url));
}

#[test]
fn relative_paths_detected_and_line_col_stripped() {
    for (input, col, expected) in [
        ("see crates/x/y.rs:12 here", 6, "crates/x/y.rs"),
        ("open ./a.txt now", 7, "./a.txt"),
        ("check ../a/b!", 8, "../a/b"),
        ("edit Cargo.toml.", 6, "Cargo.toml"),
        ("at (src/main.rs:10:5)", 8, "src/main.rs"),
        ("main.c:12:5: error: no", 3, "main.c"),
        ("src/lib.rs: warning", 2, "src/lib.rs"),
    ] {
        let chars: Vec<char> = input.chars().collect();
        assert_eq!(
            find_file_path_at_column(&chars, col),
            Some(expected.to_string()),
            "input: {input}"
        );
    }
}

#[test]
fn non_path_tokens_not_detected_as_relative_paths() {
    for (input, col) in [
        ("version 1.5 ok", 9),
        ("tag v2.3.1 ok", 6),
        ("use e.g. this", 5),
        ("copy user@host:dir/x now", 7),
        ("copy user@host:dir/x now", 16),
        ("set key:value now", 6),
        ("this and that", 6),
        ("wait ... done", 6),
    ] {
        let chars: Vec<char> = input.chars().collect();
        assert_eq!(find_file_path_at_column(&chars, col), None, "input: {input}");
    }

    let term = test_term(4, 80, b"visit https://example.com/a/b.rs now");
    assert_eq!(
        target_at(&term, at(0, 12)),
        Some(Target::Url("https://example.com/a/b.rs".to_string()))
    );
}

#[test]
fn target_span_of_soft_wrapped_url_covers_both_rows() {
    let url = "https://example.com/very/long";
    let term = test_term(4, 20, url.as_bytes());

    let span = target_span_at(&term, at(0, 5)).expect("wrapped url span");
    assert_eq!(
        span,
        TargetSpan {
            target: Target::Url(url.to_string()),
            cells: vec![(Line(0), 0..=19), (Line(1), 0..=8)],
        }
    );
}

#[test]
fn target_span_of_path_excludes_line_suffix() {
    let term = test_term(4, 80, b"at crates/x/y.rs:12 done");

    let span = target_span_at(&term, at(0, 6)).expect("relative path span");
    assert_eq!(
        span,
        TargetSpan {
            target: Target::Path("crates/x/y.rs".to_string()),
            cells: vec![(Line(0), 3..=15)],
        }
    );
}

#[test]
fn target_span_of_osc8_covers_exact_linked_cells() {
    let term = test_term(4, 40, b"Read \x1b]8;;https://x.ai/terms\x07Terms\x1b]8;;\x07 now");

    let span = target_span_at(&term, at(0, 7)).expect("osc8 span");
    assert_eq!(
        span,
        TargetSpan {
            target: Target::Hyperlink("https://x.ai/terms".to_string()),
            cells: vec![(Line(0), 5..=9)],
        }
    );
}

#[test]
fn target_span_covers_wide_character_and_spacer() {
    let term = test_term(4, 40, "open /tmp/\u{4e2d}\u{6587}.txt ok".as_bytes());

    // "open " is cols 0..5, "/tmp/" is cols 5..10, '\u{4e2d}' is 10..=11, '\u{6587}' is 12..=13, ".txt" is 14..=17.
    let span_lead = target_span_at(&term, at(0, 10)).expect("wide char lead cell");
    let span_spacer = target_span_at(&term, at(0, 11)).expect("wide char spacer cell");
    let expected = TargetSpan {
        target: Target::Path("/tmp/\u{4e2d}\u{6587}.txt".to_string()),
        cells: vec![(Line(0), 5..=17)],
    };
    assert_eq!(span_lead, expected);
    assert_eq!(span_spacer, expected);
}
