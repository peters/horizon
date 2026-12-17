use horizon_conversation::document::build;
use horizon_conversation::reader::{RawBlockContent, TerminalLines, read};
use horizon_conversation::{AgentKind, IncrementalDocumentBuilder};

const WIDTH: usize = 90;

fn viewport(routes: &[&str]) -> Vec<String> {
    let mut frame = vec![
        format!("\x1b[48;2;55;55;55m{:<WIDTH$}\x1b[0m", "❯ Check the harbor."),
        String::new(),
        "● Latest observations.".to_owned(),
        String::new(),
    ];
    frame.extend(routes.iter().map(|s| format!("  {s}")));
    frame.extend([
        "─".repeat(WIDTH),
        "❯\u{a0}\x1b[7m \x1b[0m".to_owned(),
        "─".repeat(WIDTH),
        "  ? for shortcuts".to_owned(),
    ]);
    frame
}

fn read_rows(rows: &[String]) -> horizon_conversation::reader::RawDocument {
    read(AgentKind::Claude, &TerminalLines::from_raw_lines(71, rows))
}

fn prompts(rows: &[String]) -> Vec<u64> {
    read_rows(rows)
        .blocks
        .into_iter()
        .filter_map(|b| matches!(b.content, RawBlockContent::Person { .. }).then_some(b.id))
        .collect()
}

#[test]
fn growing_reply_keeps_latest_ids_and_full_text_at_each_complete_redraw() {
    let routes = [
        "Route 018, pier 30.",
        "Route 019, pier 20.",
        "Route 019, pier 20.",
        "Route 099, pier 20.",
    ];
    let mut frames = Vec::new();
    for n in 0..=routes.len() {
        let start = 71 + frames.len() as u64;
        let frame = viewport(&routes[..n]);
        frames.extend(frame.iter().cloned());
        let current = read_rows(&frames);
        assert_eq!(current.blocks.len(), 2);
        assert_eq!(current.blocks[0].id, start);
        assert_eq!(current.blocks[1].id, start + 2);
        assert_eq!(
            current,
            read(AgentKind::Claude, &TerminalLines::from_raw_lines(start, frame))
        );
    }
}

#[test]
fn equal_answers_and_changed_numbers_or_styles_are_distinct() {
    let before = viewport(&["Route 018, pier 30."]);
    for rows in [
        vec!["Route 018, pier 30."],
        vec!["Route 018, pier 30. More details."],
        vec!["Route 018, pier 300.", "Route 019."],
        vec!["Route 019, pier 30.", "Route 019."],
        vec!["Route 018, pier \x1b[1m30.\x1b[0m", "Route 019."],
    ] {
        let pair = [before.clone(), viewport(&rows)].concat();
        assert_eq!(prompts(&pair), [71, 71 + before.len() as u64]);
    }
}

#[test]
fn incomplete_or_nonempty_composers_never_prove_a_repeat() {
    let before = viewport(&["Route 018."]);
    let after = viewport(&["Route 018.", "Route 019."]);
    for (row, replacement) in [
        (0, "❯ Check the harbor."),
        (5, "─"),
        (6, "❯\u{a0} "),
        (6, "❯\u{a0}draft\x1b[7m \x1b[0m"),
        (7, "─"),
        (8, "  ? for shortcuts in this manual"),
    ] {
        let mut a = before.clone();
        a[row] = replacement.to_owned();
        let mut b = after.clone();
        b[if row == 0 { 0 } else { row + 1 }] = replacement.to_owned();
        assert_eq!(prompts(&[a, b].concat()).len(), 2, "{replacement:?}");
    }
}

#[test]
fn partial_draws_and_following_turns_match_fresh_reads() {
    let mut rows = vec![
        "❯ Earlier question.".to_owned(),
        "● Earlier answer.".to_owned(),
        String::new(),
    ];
    let routes: Vec<_> = (0..15).map(|i| format!("Route {i:04}.")).collect();
    let routes: Vec<_> = routes.iter().map(String::as_str).collect();
    for i in 0..=routes.len() {
        rows.extend(viewport(&routes[..i]));
    }
    rows.extend(["❯ Next question.".to_owned(), "● A new reply.".to_owned()]);
    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut prev = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(11, &rows[..end]);
        let full = build(AgentKind::Claude, &input, prev.as_ref());
        assert_eq!(inc.build(&input), &full, "prefix {end}");
        prev = Some(full);
    }
}

#[test]
fn unchanged_text_does_not_hide_two_commands_or_a_fenced_example() {
    for marker in ["● Read(report.txt)", "● ```text", "● ~~~text"] {
        let reply = |extra: bool| {
            let mut rows = viewport(&["Route 018."]);
            rows[2] = marker.to_owned();
            if marker == "● Read(report.txt)" {
                rows[3] = "  ⎿  One result.".to_owned();
            } else {
                rows.insert(5, format!("  {}", &marker["● ".len()..][..3]));
            }
            if extra {
                rows.insert(rows.len() - 4, "  Another result.".to_owned());
            }
            rows
        };
        let rows = [reply(false), reply(true)].concat();
        assert_eq!(prompts(&rows).len(), 2, "{marker}");
        if marker == "● Read(report.txt)" {
            assert_eq!(
                read_rows(&rows)
                    .blocks
                    .iter()
                    .filter(|b| matches!(b.content, RawBlockContent::Tool { .. }))
                    .count(),
                2
            );
        }
    }
}

#[test]
fn a_reply_can_quote_the_shortcut_tip_and_repeat_a_number() {
    let rows = [
        viewport(&["? for shortcuts", "Route 018."]),
        viewport(&["? for shortcuts", "Route 018.", "Route 018."]),
    ]
    .concat();
    let doc = read_rows(&rows);
    let Some(RawBlockContent::Agent { paragraphs, .. }) = doc.blocks.last().map(|b| &b.content) else {
        panic!("missing reply")
    };
    let text = paragraphs.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(" ");
    assert_eq!(text.matches("? for shortcuts").count(), 1);
    assert_eq!(text.matches("Route 018.").count(), 2);
}

#[test]
fn incomplete_redraws_and_intervening_content_cannot_erase_the_last_reply() {
    let a = viewport(&["Route 018."]);
    let b = viewport(&["Route 018.", "Route 019."]);
    for end in 3..b.len() {
        let rows = [a.clone(), b[..end].to_vec()].concat();
        assert_eq!(prompts(&rows).first(), Some(&71), "cut after row {end}");
    }
    for line in ["", "  An actual note.", "✻ Worked for 1s · done 10:11:12"] {
        let rows = [a.clone(), vec![line.to_owned()], b.clone()].concat();
        assert_eq!(prompts(&rows).len(), 2, "{line:?}");
    }
}

#[test]
fn a_link_target_or_a_rule_label_is_evidence_to_keep_both() {
    for label in [
        "\x1b]8;;https://example.com/stop\x1b\\Route 018.\x1b]8;;\x1b\\",
        "Route 018.",
    ] {
        let mut a = viewport(&[label]);
        let mut b = viewport(&[label, "Route 019."]);
        if label == "Route 018." {
            for rows in [&mut a, &mut b] {
                let upper = rows.len() - 4;
                rows[upper] = "───────── Route 600 ─────────".to_owned();
                rows[upper + 2] = rows[upper].clone();
            }
        }
        assert_eq!(prompts(&[a, b].concat()).len(), 2);
    }
}

#[test]
fn a_long_draw_cannot_reuse_a_cached_prefix_of_the_old_reply() {
    let labels: Vec<_> = (0..133).map(|i| format!("Destination {i:04}.")).collect();
    let lines: Vec<_> = labels.iter().map(String::as_str).collect();
    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut rows = vec!["❯ Before.".to_owned(), "● A prior answer.".to_owned(), String::new()];
    rows.extend(viewport(&lines[..132]));
    let next = viewport(&lines);
    let end = rows.len() + next.len();
    let mut prev = None;
    for len in [0, 5, 80, 132, next.len() - 1, next.len()] {
        let input = TerminalLines::from_raw_lines(4, rows.iter().chain(&next[..len]));
        let full = build(AgentKind::Claude, &input, prev.as_ref());
        assert_eq!(inc.build(&input), &full, "prefix {len}");
        if len == next.len() {
            assert_eq!(full.blocks.len(), 4);
            assert_eq!(full.blocks[2].id.line(), 4 + (end - next.len()) as u64);
        }
        prev = Some(full);
    }
    let mut updated = next;
    updated[8] = "  Destination 0077.".to_owned();
    rows.extend(updated);
    let input = TerminalLines::from_raw_lines(4, &rows);
    let full = build(AgentKind::Claude, &input, prev.as_ref());
    assert_eq!(full.blocks.len(), 6);
    assert_eq!(inc.build(&input), &full);
}

#[test]
fn deleting_the_last_number_or_replacing_a_control_restores_both_turns() {
    let mut rows = viewport(&["Pier 017."]);
    let second = rows.len();
    rows.extend(viewport(&["Pier 017.", "Pier 018."]));
    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut prev = None;
    for (row, replacement, count) in [
        (second + 4, "  Pier 017.", 2),
        (second + 4, "  Pier 01.", 4),
        (second + 4, "  Pier 017.", 2),
        (second - 1, "  ? for shortcuts in the manual", 4),
        (second - 1, "  ? for shortcuts", 2),
        (second + 5, "", 4),
    ] {
        rows[row] = replacement.to_owned();
        let input = TerminalLines::from_raw_lines(7, &rows);
        let full = build(AgentKind::Claude, &input, prev.as_ref());
        assert_eq!(full.blocks.len(), count, "{replacement:?}");
        assert_eq!(inc.build(&input), &full);
        prev = Some(full);
    }
}
