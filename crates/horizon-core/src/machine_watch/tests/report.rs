use crate::machine_watch::{
    MAX_COMMAND_LINES, MAX_LINE_BYTES, MAX_PANES, MAX_REPORT_BYTES, MAX_REPORT_LINES, MAX_ROWS, MAX_SESSIONS,
    MachineNote, ReportError, WATCH_FORMAT_VERSION, WatchedAgentState, parse_report,
};

fn lines(items: &[&str]) -> Vec<Vec<u8>> {
    items.iter().map(|line| line.as_bytes().to_vec()).collect()
}

#[test]
fn parses_valid_report_with_sessions_panes_args_and_rows() {
    let parsed = parse_report(&lines(&[
        &format!("HZ\t{WATCH_FORMAT_VERSION}"),
        "S\tbuild",
        "S\thz-a1b2c3d4-1",
        "P\t%0\tbuild\tcargo\t/workspace/horizon\tbuild\t",
        "P\t%1\thz-a1b2c3d4-1\tnode\t/workspace/app\t\u{280b} app\tworking",
        "A\t%1\tnode /usr/local/bin/codex --no-alt-screen",
        "R\t%1\t\u{280b} Working... (esc to interrupt)",
        "Z",
    ]))
    .expect("valid report");

    assert_eq!(parsed.note, None);
    assert_eq!(parsed.sessions, vec!["build", "hz-a1b2c3d4-1"]);
    assert_eq!(parsed.panes.len(), 2);
    assert_eq!(parsed.panes[0].pane, "%0");
    assert_eq!(parsed.panes[0].claim, None);
    assert_eq!(parsed.panes[1].claim, Some(WatchedAgentState::Working));
    assert_eq!(parsed.panes[1].command_lines.len(), 1);
    assert_eq!(parsed.panes[1].rows.len(), 1);
}

#[test]
fn parses_machine_notes_and_ignores_unknown_claims() {
    let no_tmux = parse_report(&lines(&["HZ\t1", "X\tno-tmux", "Z"])).expect("no-tmux");
    assert_eq!(no_tmux.note, Some(MachineNote::NoTmux));

    let no_server = parse_report(&lines(&["HZ\t1", "X\tno-server", "Z"])).expect("no-server");
    assert_eq!(no_server.note, Some(MachineNote::NoServer));

    let unknown_claim =
        parse_report(&lines(&["HZ\t1", "P\t%0\tdev\tbash\t/tmp\ttitle\tWORKING", "Z"])).expect("unknown claim");
    assert_eq!(unknown_claim.panes[0].claim, None);
}

#[test]
fn rejects_version_shape_and_utf8() {
    assert!(matches!(
        parse_report(&lines(&[])),
        Err(ReportError::Shape { line: 1, .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t2", "Z"])),
        Err(ReportError::Version { expected: 1, .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "S\tbuild"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "P\tbad\tbuild\tbash\t/tmp\tt\t", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "P\t%0\tbuild\tbash\t/tmp", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "A\t%9\tnode codex", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "R\t%9\trow", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "S\ta\tb", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "X\tunknown", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "X\tno-tmux", "X\tno-server", "Z"])),
        Err(ReportError::Shape { .. })
    ));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", "Q\tfoo", "Z"])),
        Err(ReportError::Shape { .. })
    ));

    let bad_utf8 = vec![b"HZ\t1".to_vec(), vec![0xFF, 0xFE], b"Z".to_vec()];
    assert!(matches!(parse_report(&bad_utf8), Err(ReportError::NotUtf8 { line: 2 })));
}

#[test]
fn rejects_all_wire_bounds() {
    // Line byte bound
    let long_line = format!("S\t{}", "a".repeat(MAX_LINE_BYTES));
    assert!(matches!(
        parse_report(&lines(&["HZ\t1", &long_line, "Z"])),
        Err(ReportError::Bound {
            limit: MAX_LINE_BYTES,
            ..
        })
    ));

    // Report line count bound
    let mut too_many_lines = vec![b"HZ\t1".to_vec()];
    for i in 0..MAX_REPORT_LINES {
        too_many_lines.push(format!("S\ts{i}").into_bytes());
    }
    too_many_lines.push(b"Z".to_vec());
    assert!(matches!(
        parse_report(&too_many_lines),
        Err(ReportError::Bound {
            limit: MAX_REPORT_LINES,
            ..
        })
    ));

    // Report total byte bound
    let mut too_many_bytes = vec![b"HZ\t1".to_vec()];
    let chunk = format!("S\t{}", "a".repeat(4000));
    while too_many_bytes.iter().map(Vec::len).sum::<usize>() <= MAX_REPORT_BYTES {
        too_many_bytes.push(chunk.as_bytes().to_vec());
    }
    too_many_bytes.push(b"Z".to_vec());
    assert!(matches!(
        parse_report(&too_many_bytes),
        Err(ReportError::Bound {
            limit: MAX_REPORT_BYTES,
            ..
        })
    ));

    // Session bound
    let mut too_many_sessions = vec!["HZ\t1".to_owned()];
    for i in 0..=MAX_SESSIONS {
        too_many_sessions.push(format!("S\ts{i}"));
    }
    too_many_sessions.push("Z".to_owned());
    let refs: Vec<&str> = too_many_sessions.iter().map(String::as_str).collect();
    assert!(matches!(
        parse_report(&lines(&refs)),
        Err(ReportError::Bound {
            limit: MAX_SESSIONS,
            ..
        })
    ));

    // Pane bound
    let mut too_many_panes = vec!["HZ\t1".to_owned()];
    for i in 0..=MAX_PANES {
        too_many_panes.push(format!("P\t%{i}\ts0\tbash\t/tmp\tt\t"));
    }
    too_many_panes.push("Z".to_owned());
    let refs: Vec<&str> = too_many_panes.iter().map(String::as_str).collect();
    assert!(matches!(
        parse_report(&lines(&refs)),
        Err(ReportError::Bound { limit: MAX_PANES, .. })
    ));

    // Command lines per pane bound
    let mut too_many_args = vec!["HZ\t1".to_owned(), "P\t%0\ts0\tnode\t/tmp\tt\t".to_owned()];
    for i in 0..=MAX_COMMAND_LINES {
        too_many_args.push(format!("A\t%0\tcmd-{i}"));
    }
    too_many_args.push("Z".to_owned());
    let refs: Vec<&str> = too_many_args.iter().map(String::as_str).collect();
    assert!(matches!(
        parse_report(&lines(&refs)),
        Err(ReportError::Bound {
            limit: MAX_COMMAND_LINES,
            ..
        })
    ));

    // Screen rows per pane bound
    let mut too_many_rows = vec!["HZ\t1".to_owned(), "P\t%0\ts0\tnode\t/tmp\tt\t".to_owned()];
    for i in 0..=MAX_ROWS {
        too_many_rows.push(format!("R\t%0\trow-{i}"));
    }
    too_many_rows.push("Z".to_owned());
    let refs: Vec<&str> = too_many_rows.iter().map(String::as_str).collect();
    assert!(matches!(
        parse_report(&lines(&refs)),
        Err(ReportError::Bound { limit: MAX_ROWS, .. })
    ));
}
