use super::*;
use crate::model::{Inline, InlineStyle};

fn para(text: &str) -> Node {
    Node::Paragraph(vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }])
}

#[test]
fn parses_all_five_kinds_and_optional_fields() {
    let film = parse_show_line(
        "[show demo-1] Login walkthrough | film: artifacts/demo.mp4 | says: Opens in one tap. | step: 2 | pr: #42 | unknown: ignored",
    )
    .expect("film");
    assert_eq!(film.slug, "demo-1");
    assert_eq!(film.title, "Login walkthrough");
    assert_eq!(film.kind, ShowKind::Film("artifacts/demo.mp4".to_owned()));
    assert_eq!(film.says.as_deref(), Some("Opens in one tap."));
    assert_eq!(film.sentence(), Some("Opens in one tap."));
    assert_eq!(film.step, Some(2));
    assert_eq!(
        film.pr,
        Some(ShowPrRef {
            repository: None,
            number: 42
        })
    );
    assert_eq!(film.row_text(), "Shows Login walkthrough film");

    let number =
        parse_show_line("[show demo-1] Faster search | number: 140 -> 28 ms | pr: example/board#19").expect("number");
    assert_eq!(
        number.kind,
        ShowKind::Number(ShowNumber {
            before: "140".to_owned(),
            after: "28".to_owned(),
            unit: "ms".to_owned(),
        })
    );
    assert_eq!(
        number.pr,
        Some(ShowPrRef {
            repository: Some("example/board".to_owned()),
            number: 19
        })
    );
    assert_eq!(number.row_text(), "Shows Faster search number");

    let number_no_unit = parse_show_line("[show demo-1] Fewer calls | number: 12 -> 3").expect("number without unit");
    assert_eq!(
        number_no_unit.kind,
        ShowKind::Number(ShowNumber {
            before: "12".to_owned(),
            after: "3".to_owned(),
            unit: String::new(),
        })
    );

    let try_line = parse_show_line(
        "[show demo-1] Preview server | try: https://[::1]:5173/board?tab=2 | says: Try the new filter.",
    )
    .expect("try");
    assert_eq!(
        try_line.kind,
        ShowKind::Try("https://[::1]:5173/board?tab=2".to_owned())
    );
    assert_eq!(try_line.row_text(), "Shows Preview server try");

    let question =
        parse_show_line("[show demo-1] Export format | question: Should CSV keep empty columns?").expect("question");
    assert_eq!(
        question.kind,
        ShowKind::Question("Should CSV keep empty columns?".to_owned())
    );
    assert_eq!(question.sentence(), Some("Should CSV keep empty columns?"));
    assert_eq!(question.row_text(), "Shows Export format question");

    let pictures =
        parse_show_line("[show demo-1] Updated cards | pictures | says: Light and dark theme.").expect("pictures");
    assert_eq!(pictures.kind, ShowKind::Pictures);
    assert_eq!(pictures.says.as_deref(), Some("Light and dark theme."));
    assert_eq!(pictures.row_text(), "Shows Updated cards pictures");
}

#[test]
fn rejects_missing_kind_two_kinds_bad_slug_empty_title_and_oversized_line() {
    assert_eq!(parse_show_line("[show demo] Just a title | says: no kind"), None);
    assert_eq!(
        parse_show_line("[show demo] Two kinds | film: demo.mp4 | pictures"),
        None
    );
    assert_eq!(
        parse_show_line("[show demo] Duplicate kind | film: a.mp4 | film: b.mp4"),
        None
    );
    assert_eq!(
        parse_show_line("[show demo] Pictures with value | pictures: a.png"),
        None
    );
    assert_eq!(parse_show_line("[show bad slug] Title | pictures"), None);
    assert_eq!(parse_show_line("[show ] Title | pictures"), None);
    assert_eq!(
        parse_show_line(&format!(
            "[show {}] Title | pictures",
            "a".repeat(LANE_SLUG_MAX_CHARS + 1)
        )),
        None
    );
    assert_eq!(parse_show_line("[show demo]  | pictures"), None);
    assert_eq!(parse_show_line("[show demo] Title | film: "), None);
    assert_eq!(parse_show_line("[show demo] Title | number: 10 -> "), None);
    assert_eq!(parse_show_line("[show demo] Title | number: -> 5 ms"), None);
    assert_eq!(parse_show_line("[show demo] Title | number: 10"), None);
    assert_eq!(parse_show_line("[show demo] Title | question:   "), None);

    let over = format!(
        "[show demo] Title | pictures | says: {}",
        "a".repeat(SHOW_LINE_MAX_BYTES)
    );
    assert_eq!(parse_show_line(&over), None);
}

#[test]
fn validates_try_addresses_strictly() {
    for good in [
        "http://localhost:3000",
        "https://localhost:8443/app/view?tab=1&ok=true",
        "http://127.0.0.1:8080/",
        "https://127.0.0.1:443?k=v",
        "http://[::1]:5173/demo?x=1",
        "https://[::1]:65535",
    ] {
        assert_eq!(parse_try_address(good).as_deref(), Some(good), "expected valid: {good}");
        let line = parse_show_line(&format!("[show demo] App | try: {good}")).expect("try line");
        assert_eq!(line.kind, ShowKind::Try(good.to_owned()));
    }

    let over_512 = format!("http://localhost:3000/{}", "a".repeat(SHOW_TRY_ADDRESS_MAX_BYTES));
    for bad in [
        "",
        "http://example.com:3000",
        "https://192.168.1.10:8080",
        "http://127.0.0.2:8080",
        "http://localhost",
        "http://localhost:0",
        "http://localhost:080",
        "http://localhost:65536",
        "http://user@localhost:3000",
        "http://user:pass@127.0.0.1:3000",
        "http://localhost:3000@example.com",
        "http://localhost:3000\\@example.com",
        "ftp://localhost:21",
        "javascript:alert(1)",
        "file:///tmp/demo.html",
        "http://localhost:3000/a b",
        "http://localhost:3000/a\x07b",
        "http://localhost:3000/a\u{202e}b",
        "http://localhost:3000/#frag",
        over_512.as_str(),
    ] {
        assert_eq!(parse_try_address(bad), None, "expected rejected: {bad}");
        assert_eq!(
            parse_show_line(&format!("[show demo] App | try: {bad}")),
            None,
            "show line must reject bad try address: {bad}"
        );
    }
}

#[test]
fn bounds_and_sanitizes_untrusted_show_fields() {
    let long_title = format!("Title\u{202e}{}", "t".repeat(SHOW_TITLE_MAX_CHARS + 30));
    let long_before = "1".repeat(SHOW_NUMBER_PART_MAX_CHARS + 20);
    let long_after = "2".repeat(SHOW_NUMBER_PART_MAX_CHARS + 20);
    let long_unit = "u".repeat(SHOW_NUMBER_PART_MAX_CHARS + 20);
    let long_says = format!("Note\x07\u{2066}{}", "s".repeat(SHOW_SENTENCE_MAX_CHARS + 40));

    let raw =
        format!("[show demo] {long_title} | number: {long_before} -> {long_after} {long_unit} | says: {long_says}");
    let parsed = parse_show_line(&raw).expect("bounded show line");
    assert!(parsed.title.chars().count() <= SHOW_TITLE_MAX_CHARS);
    assert!(!parsed.title.chars().any(is_deceptive_display_char));
    let ShowKind::Number(num) = &parsed.kind else {
        panic!("expected number");
    };
    assert!(num.before.chars().count() <= SHOW_NUMBER_PART_MAX_CHARS);
    assert!(num.after.chars().count() <= SHOW_NUMBER_PART_MAX_CHARS);
    assert!(num.unit.chars().count() <= SHOW_NUMBER_PART_MAX_CHARS);
    let says = parsed.says.as_deref().expect("says");
    assert!(says.chars().count() <= SHOW_SENTENCE_MAX_CHARS);
    assert!(!says.chars().any(|c| c.is_control() || is_deceptive_display_char(c)));

    // Film path rejects control/deceptive chars and over-1024-byte paths.
    let over_path = "a".repeat(SHOW_PATH_MAX_BYTES + 1);
    assert_eq!(parse_show_line(&format!("[show demo] Clip | film: {over_path}")), None);
    assert_eq!(parse_show_line("[show demo] Clip | film: clip\u{202e}.mp4"), None);
}

#[test]
fn quiet_row_at_handles_show_before_lane_and_rejects_styled_or_inline_show() {
    let nodes = vec![
        para("Finished the check."),
        para("[show demo] Faster search | number: 140 -> 28 ms"),
        para("[lane demo] working | 1 done"),
    ];
    assert!(!is_quiet_row_candidate(&nodes, 0));
    assert!(is_quiet_row_candidate(&nodes, 1));
    assert!(is_quiet_row_candidate(&nodes, 2));

    let show = quiet_row_at(&nodes, 1).expect("show row");
    assert_eq!(show.row_text(), "Shows Faster search number");
    let lane = quiet_row_at(&nodes, 2).expect("lane row");
    assert_eq!(lane.row_text(), "Working demo");

    let styled = vec![Node::Paragraph(vec![Inline {
        text: "[show demo] Styled | pictures".to_owned(),
        style: InlineStyle::BOLD,
        link: None,
    }])];
    assert!(!is_quiet_row_candidate(&styled, 0));
    assert_eq!(quiet_row_at(&styled, 0), None);

    let same_para = vec![para("Done.\n[show demo] Inline | pictures")];
    assert!(!is_quiet_row_candidate(&same_para, 0));
    assert_eq!(quiet_row_at(&same_para, 0), None);
}

#[test]
fn split_adjacent_lines_gives_each_valid_line_its_own_paragraph() {
    let show = "[show demo] Faster search | number: 140 -> 28 ms";
    let other = "[show demo] Export format | question: Should CSV keep empty columns?";
    let lane = "[lane demo] working | 1 done";
    for between in [" ", "\n"] {
        let mut nodes = vec![para("Finished."), para(&[show, other, lane].join(between))];
        split_adjacent_lines(&mut nodes);
        assert_eq!(nodes, vec![para("Finished."), para(show), para(other), para(lane)]);
    }

    // A styled value stays with its line.
    let code = Inline {
        text: "a.mp4".to_owned(),
        style: InlineStyle::CODE,
        link: None,
    };
    let plain = |text: &str| Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    };
    let mut styled = vec![Node::Paragraph(vec![
        plain("[show demo] Clip | film: "),
        code.clone(),
        plain(" | step: 1 [lane demo] working"),
    ])];
    split_adjacent_lines(&mut styled);
    assert_eq!(
        styled,
        vec![
            Node::Paragraph(vec![plain("[show demo] Clip | film: "), code, plain(" | step: 1")]),
            para("[lane demo] working"),
        ]
    );
}

#[test]
fn split_adjacent_lines_leaves_other_paragraphs_as_they_are() {
    let nine = ["[show demo] Clip | pictures"; LANE_ROW_MAX_TRAILING_PARAGRAPHS + 1].join("\n");
    for text in [
        "[show demo] Clip | pictures",
        "[show demo] Clip | pictures\n[lane demo] unknown",
        "[show demo] Clip\n[lane demo] working",
        "[show demo] Clip | question: Is [lane demo] right?",
        "Text first [show demo] Clip | pictures [lane demo] working",
        "[lane demo] working | next: write [show demo] Clip | pictures",
        nine.as_str(),
    ] {
        let mut nodes = vec![para(text)];
        split_adjacent_lines(&mut nodes);
        assert_eq!(nodes, vec![para(text)], "{text}");
    }
    let mut quote = vec![Node::Quote(vec![para(
        "[show demo] Clip | pictures [lane demo] working",
    )])];
    let before = quote.clone();
    split_adjacent_lines(&mut quote);
    assert_eq!(quote, before);
}
