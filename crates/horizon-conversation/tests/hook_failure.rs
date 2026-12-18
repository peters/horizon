//! A hook can fail before and after a successful reply (CONV-44).

use horizon_conversation::document::build;
use horizon_conversation::reader::{CellAttributes, TerminalCell, TerminalColor, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, ToolCall, build_paged_history,
    derive_why_summary, is_background_notice_failure, is_background_notice_tool_call,
};

const PERSON: &str = "\x1b[1;2m› \x1b[0mCheck the pier";
const FAILED: &str = "\x1b[1;31m•\x1b[0m Hook failed";
const ORDINARY: &str = "\x1b[2m• \x1b[0mHook failed";
const DETAIL: &str = "  └ hook exited with code 1";
const COMPOSER: &str = "────────────────────────────────────────\n›\n────────────────────────────────────────";

fn input(text: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(40, text.lines())
}

fn notices(doc: &ConversationDocument) -> Vec<&ToolCall> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls.iter()),
            _ => None,
        })
        .flatten()
        .filter(|call| is_background_notice_tool_call(call))
        .collect()
}

fn replies(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(format!("{nodes:?}")),
            _ => None,
        })
        .collect()
}

#[test]
fn two_failures_surrounding_a_literal_reply_remain_separate_notices() {
    let notice = format!("{FAILED}\n{DETAIL}");
    let text = format!("{PERSON}\n\n{notice}\n\n{ORDINARY}\n{DETAIL}\n\n{notice}\n\n{COMPOSER}");
    let lines = input(&text);
    let doc = build(AgentKind::Codex, &lines, None);
    assert_eq!(doc.validate(), Ok(()));
    let calls = notices(&doc);
    assert_eq!(calls.len(), 2, "{:?}", doc.blocks);
    for call in calls {
        assert_eq!(call.argument, "Hook");
        assert_eq!(call.preview, ["failed", "hook exited with code 1"]);
        assert!(is_background_notice_failure(call));
    }
    let ids: Vec<_> = doc.blocks.iter().map(|b| b.id.line()).collect();
    assert_eq!(ids, [40, 42, 45, 48]);
    assert!(matches!(doc.blocks[2].body, BlockBody::Agent(_)));
    let answer = replies(&doc);
    assert_eq!(answer.matches("Hook failed").count(), 1);
    assert_eq!(answer.matches("hook exited with code 1").count(), 1);
    assert!(doc.permission_prompt.is_none());
    assert_eq!(doc.queued_previews, Vec::<String>::new());
    assert!(derive_why_summary(&doc, true).asked.is_none());
    for page in [1, 2, 3, 5, 9] {
        assert_eq!(build_paged_history(AgentKind::Codex, &lines, page).blocks, doc.blocks);
    }
}

#[test]
fn only_complete_pairs_become_notices_across_redraws() {
    let head = format!("{PERSON}\n\n{FAILED}");
    let mut reader = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for (tail, expected) in [
        ("", 0),
        ("\n  └ hook exited", 0),
        ("\n  └ hook exited with code 1", 1),
        ("", 0),
    ] {
        let lines = input(&format!("{head}{tail}"));
        let doc = reader.build(&lines);
        assert_eq!(doc.blocks, build(AgentKind::Codex, &lines, None).blocks);
        assert_eq!(notices(doc).len(), expected);
        assert_eq!(replies(doc).contains("Hook failed"), expected == 0);
    }
}

#[test]
fn replies_code_quotes_and_unproved_details_keep_their_words() {
    let linked = |s: &str| format!("\x1b]8;;https://example.org\x07{s}\x1b]8;;\x07");
    for example in [
        format!("{ORDINARY}\n{DETAIL}"),
        format!("• Hook failed\n{DETAIL}"),
        format!("\x1b[31m•\x1b[0m Hook failed\n{DETAIL}"),
        format!("\x1b[1;31m• \x1b[0mHook failed\n{DETAIL}"),
        format!("\x1b[1;32m•\x1b[0m Hook failed\n{DETAIL}"),
        format!("\x1b[1;31;44m•\x1b[0m Hook failed\n{DETAIL}"),
        format!("\x1b[1;31m•\x1b[0;2m Hook failed\x1b[0m\n{DETAIL}"),
        format!("  {FAILED}\n{DETAIL}"),
        format!("{}\n{DETAIL}", linked(FAILED)),
        format!("{FAILED}\n{}", linked(DETAIL)),
        format!("{FAILED}\n\x1b[2m{DETAIL}\x1b[0m"),
        format!("{FAILED}\n{DETAIL}0"),
        format!("{FAILED}\n{DETAIL} today"),
        format!("{FAILED}\n\n{DETAIL}"),
        format!("  > {FAILED}\n  > {DETAIL}"),
        format!("  ~~~text\n{FAILED}\n{DETAIL}\n  ~~~"),
    ] {
        let lines = input(&format!("{PERSON}\n\n• An example:\n{example}\n\n{COMPOSER}"));
        let doc = build(AgentKind::Codex, &lines, None);
        assert_eq!(notices(&doc), Vec::<&ToolCall>::new(), "{example:?}");
        let answer = replies(&doc);
        assert!(answer.contains("Hook failed"), "{example:?} {answer:?}");
        assert!(answer.contains("hook exited"), "{example:?} {answer:?}");
    }
}

#[test]
fn the_two_rows_must_be_complete_and_from_the_matching_program() {
    let lines = input(&format!("{PERSON}\n\n{FAILED}\n{DETAIL}\n\n{COMPOSER}"));
    for kind in [AgentKind::Claude, AgentKind::Agy, AgentKind::Grok] {
        assert_eq!(notices(&build(kind, &lines, None)), Vec::<&ToolCall>::new());
    }
    for i in [2, 3] {
        let mut wrapped = lines.clone();
        wrapped.lines[i].append_wrapped_cells(&[TerminalCell {
            text: "0".to_owned(),
            fg: TerminalColor::DefaultForeground,
            bg: TerminalColor::DefaultBackground,
            attributes: CellAttributes::NONE,
            link_uri: None,
        }]);
        let doc = build(AgentKind::Codex, &wrapped, None);
        assert_eq!(notices(&doc), Vec::<&ToolCall>::new());
        assert!(replies(&doc).contains("Hook failed"));
    }
}
