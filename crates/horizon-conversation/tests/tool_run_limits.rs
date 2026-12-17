//! Keep each command with its own output when a tool group fills up.

use horizon_conversation::document::build;
use horizon_conversation::reader::{RawBlockContent, TerminalLines, read};
use horizon_conversation::{
    AgentKind, AssetRef, BlockBody, DocumentLimits, IncrementalDocumentBuilder, Node, build_paged_history,
};

const LIMIT: usize = DocumentLimits::MAX_TOOL_CALLS_PER_RUN;

fn check_run(kind: AgentKind, count: usize) {
    let (prompt, header, close, result, reply) = match kind {
        AgentKind::Claude => ("❯ Inspect", "● Bash(", ")", "  ⎿ ", "● Done."),
        AgentKind::Codex => ("› Inspect", "• Ran ", "", "  └ ", "• Done."),
        _ => unreachable!(),
    };
    let mut rows = vec![prompt.to_owned()];
    for n in 1..=count {
        rows.push(format!("{header}probe-{n:03}{close}"));
        rows.push(format!("{result}output-{n:03}"));
    }
    rows.push(reply.to_owned());
    let lines = TerminalLines::from_raw_lines(200, &rows);
    let raw = read(kind, &lines);
    let tools = raw
        .blocks
        .iter()
        .filter(|b| matches!(b.content, RawBlockContent::Tool { .. }))
        .count();
    let results = raw
        .blocks
        .iter()
        .filter(|b| matches!(b.content, RawBlockContent::Result { .. }))
        .count();
    assert_eq!((tools, results), (count, count));
    let doc = build(kind, &lines, None);
    assert_eq!(doc.validate(), Ok(()));
    let mut seen = 0;
    for block in &doc.blocks {
        if let BlockBody::ToolRun(calls) = &block.body {
            assert_eq!(block.id.line(), 201 + 2 * seen as u64);
            assert_eq!(calls.len(), LIMIT.min(count - seen));
            for call in calls {
                seen += 1;
                assert_eq!(call.argument, format!("probe-{seen:03}"));
                assert_eq!(call.preview, [format!("output-{seen:03}")], "{kind:?} call {seen}");
            }
        }
    }
    assert_eq!(seen, count);
    assert_eq!(doc.blocks.len(), 2 + count.div_ceil(LIMIT));
    assert!(doc.blocks.windows(2).all(|pair| pair[0].id < pair[1].id));
    if count > LIMIT {
        let pages = build_paged_history(kind, &lines, 512);
        assert!(pages.blocks == doc.blocks, "history changed the tool run");
        let mut live = IncrementalDocumentBuilder::new(kind);
        live.build(&TerminalLines::from_raw_lines(200, &rows[..=2 * LIMIT]));
        assert!(
            live.build(&lines).blocks == doc.blocks,
            "live update changed the tool run"
        );
    }
    assert!(matches!(doc.blocks.last().map(|b| &b.body), Some(BlockBody::Agent(_))));
}

#[test]
fn claude_limit() {
    for count in [LIMIT - 1, LIMIT, LIMIT + 1] {
        check_run(AgentKind::Claude, count);
    }
}

#[test]
fn codex_limit() {
    for count in [LIMIT - 1, LIMIT, LIMIT + 1] {
        check_run(AgentKind::Codex, count);
    }
}

#[test]
fn claude_two_full_groups() {
    check_run(AgentKind::Claude, 2 * LIMIT + 1);
}

#[test]
fn codex_two_full_groups() {
    check_run(AgentKind::Codex, 2 * LIMIT + 1);
}

// A group boundary cannot append later output or create a new opportunity to load pictures.
#[test]
fn no_result_before_split_and_no_new_picture_scan() {
    let mut rows = vec!["❯ Inspect".to_owned(), "● Bash(show out/first.png)".to_owned()];
    rows.extend((2..=LIMIT).map(|n| format!("● Bash(probe-{n:03})")));
    rows.extend([
        "● Bash(show out/continuation.png)".to_owned(),
        "  ⎿ Wrote out/continuation-result.png".to_owned(),
        "● Next group.".to_owned(),
        "● Bash(show out/next.png)".to_owned(),
        "  ⎿ Saved out/next.png".to_owned(),
        "● Finished.".to_owned(),
    ]);
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, rows), None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(doc.agent_sent_files, Vec::<AssetRef>::new());
    assert!(doc.blocks.windows(2).all(|pair| pair[0].id < pair[1].id));
    let groups: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls),
            _ => None,
        })
        .collect();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].len(), LIMIT);
    assert_eq!(groups[0][LIMIT - 1].preview, Vec::<String>::new());
    assert_eq!(groups[1][0].argument, "show out/continuation.png");
    assert_eq!(groups[1][0].preview, ["Wrote out/continuation-result.png"]);
    let mut assets = Vec::new();
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Embed(embed) = node {
                    assets.push(embed.asset.as_str());
                }
            }
        }
    }
    assert_eq!(assets, ["out/first.png", "out/next.png"]);
}

// With 2,055 rows the live window starts at command 28. The older page
// sees that command as its lookahead row. The next page owns the call.
#[test]
fn older_page_cannot_add_its_lookahead_command_to_a_partial_run() {
    for (kind, prompt, header, close, result, reply) in [
        (AgentKind::Claude, "❯ Inspect", "● Bash(", ")", "  ⎿ ", "● Done."),
        (
            AgentKind::Codex,
            "› Inspect",
            "\x1b[32m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[34m",
            "\x1b[0m",
            "  └ ",
            "• Done.",
        ),
    ] {
        let mut rows = vec![prompt.to_owned()];
        let mut expected = Vec::new();
        for group in 1..=2 {
            for index in 1..=2 * LIMIT + 1 {
                // Both pages contain this command. Preserve equal calls at different lines.
                let label = if index == 28 { 27 } else { index };
                let argument = format!("probe-{group}-{label:03}");
                let output = format!("output-{group}-{index:03}");
                rows.push(format!("{header}{argument}{close}"));
                rows.push(format!("{result}{output}"));
                expected.push((argument, output));
            }
            rows.push(format!("{reply} {group}"));
        }
        let input = TerminalLines::from_raw_lines(200, &rows);
        for size in [256, 512, 1_000] {
            let doc = build_paged_history(kind, &input, size);
            assert_eq!(doc.validate(), Ok(()));
            let calls = doc
                .blocks
                .iter()
                .filter_map(|block| match &block.body {
                    BlockBody::ToolRun(calls) => Some(calls),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), expected.len(), "{kind:?} page {size}");
            for (call, (argument, output)) in calls.iter().zip(&expected) {
                assert_eq!(&call.argument, argument);
                assert_eq!(call.preview, [output.as_str()]);
            }
        }
    }
}
