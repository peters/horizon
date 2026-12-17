use super::{
    AgentKind, ConversationDocument, ConversationScrollTracker, IncrementalDocumentBuilder, READERS, document,
    extract_terminal_lines, feed_lines, make_mirror_terminal, only_command, wrapped_command,
};

fn printed_command(reader: (AgentKind, &str, &str), parts: &[&str], result: &str) -> ConversationDocument {
    let (kind, prompt, answer) = reader;
    let (header, row, end, marker) = if kind == AgentKind::Claude {
        ("⏺ Bash(", "     ", ")", "  ⎿  ")
    } else {
        ("• Ran ", "  │ ", "", "  └  ")
    };
    let command = format!("{header}{}{end}", parts.join(&format!("\r\n{row}")));
    let terminal = make_mirror_terminal(42, 120, 16_384);
    feed_lines(
        &terminal,
        &[
            &format!("{prompt}Read."),
            "",
            &command,
            &format!("{marker}{result}"),
            "",
            &format!("{answer}Done."),
        ],
    );
    let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
    let full = document::build(kind, &input, None);
    assert_eq!(IncrementalDocumentBuilder::new(kind).build(&input), &full);
    assert_eq!(
        horizon_conversation::build_paged_history(kind, &input, 4).blocks,
        full.blocks
    );
    full
}

#[test]
fn wrapped_command_restores_each_part_of_a_multiline_argument() {
    let code = format!(
        "let values = [{}]; let end = values.last().copied();",
        "Some(314), ".repeat(512)
    );
    let more = format!("{} return result;", "if ok { store.push(item); } ".repeat(204));
    for reader in READERS {
        let join = if reader.0 == AgentKind::Claude { " " } else { "\n" };
        for parts in [
            vec!["read", &code],
            vec![&code, "finish"],
            vec!["read", &code, "finish"],
            vec![&code, &more],
        ] {
            let doc = printed_command(reader, &parts, "Tide");
            let call = only_command(&doc);
            let expected = parts.join(join);
            assert_eq!(call.argument.len(), expected.len(), "{:?}", reader.0);
            assert_eq!(call.argument, expected);
            assert_eq!(call.preview, ["Tide"]);
        }
    }
}

#[test]
fn wrapped_command_keeps_literals_when_the_closing_parenthesis_has_its_own_row() {
    let code = format!("{}process(values.last())", "values.push(381); ".repeat(235));
    for first in ["", "read"] {
        let doc = printed_command(READERS[0], &[first, &code, ""], "Tide");
        let expected = format!("{first} {code}");
        assert_eq!(only_command(&doc).argument, expected.trim_start());
    }
    let doc = printed_command(READERS[0], &[&code, ""], "Tide");
    assert_eq!(only_command(&doc).argument, code);
}

#[test]
fn wrapped_command_keeps_a_literal_key_hint_inside_the_line() {
    let line = |prefix: usize| {
        let hint = " (ctrl+o to expand)";
        format!(
            "{}{hint} show /tmp/map.png • Ran next",
            "x".repeat(4096 - prefix - hint.len())
        )
    };
    for reader in READERS {
        let argument = line(if reader.0 == AgentKind::Claude { 7 } else { 6 });
        let result = line(5);
        let doc = printed_command(reader, &[&argument], &result);
        let call = only_command(&doc);
        assert_eq!(call.preview[0].len(), result.len(), "{:?}", reader.0);
        assert_eq!(call.preview, [result]);
        assert_eq!(call.argument.len(), argument.len(), "{:?}", reader.0);
        assert_eq!(call.argument, argument);

        let input = wrapped_command(reader, "inspect (ctrl+o to expand)", "Tide (ctrl+o to expand)");
        let doc = document::build(reader.0, &input, None);
        let call = only_command(&doc);
        assert_eq!(call.argument, "inspect");
        assert_eq!(call.preview, ["Tide"]);
    }
}
