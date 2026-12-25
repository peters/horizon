//! The report of a finished agent is an event on the wire and agent text in a document (`CONV-195`).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AGENT_REPORT_TOOL_NAME, AgentKind, Block, BlockBody, BlockId, Node, ToolCall};
use horizon_sync_protocol::{
    ConversationBlockKind, conversation_block_from_model, conversation_block_into_model, conversation_block_to_model,
};

fn blocks(bullet: &str) -> Vec<Block> {
    let header = |name: &str| {
        format!("\x1b[38;2;{bullet}m●\x1b[39m Teammate \x1b[1m\x1b[38;2;87;105;247m{name}\x1b[0m finished")
    };
    let rows = [
        "\x1b[38;2;168;168;168m\x1b[48;2;50;50;50m❯ \x1b[38;2;255;255;255mCheck the harbour.\x1b[39m\x1b[49m"
            .to_owned(),
        String::new(),
        header("@buoy-reader"),
        "  \x1b[38;2;168;168;168mAll **buoys** answer.\x1b[39m".to_owned(),
        String::new(),
        header("@tide-clock"),
    ];
    build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, rows), None).blocks
}

#[test]
fn a_report_is_an_event_on_the_wire_and_comes_back_as_the_same_text() {
    let home = blocks("78;186;101");
    let wire: Vec<_> = home.iter().map(conversation_block_from_model).collect();
    let events: Vec<_> = wire
        .iter()
        .filter(|block| block.kind == ConversationBlockKind::ToolRun as i32)
        .collect();
    assert_eq!(events.len(), 2, "{wire:#?}");
    let call = &events[0].tool_calls[0];
    assert_eq!(call.name, AGENT_REPORT_TOOL_NAME);
    assert_eq!(call.argument, "@buoy-reader");
    assert_eq!(call.preview, ["All **buoys** answer."]);
    assert!(events[1].tool_calls[0].preview.is_empty());
    assert!(events.iter().all(|block| block.nodes.is_empty()));

    for (pb, block) in wire.iter().zip(&home) {
        assert_eq!(&conversation_block_to_model(pb).expect("model"), block);
        assert_eq!(&conversation_block_into_model(pb.clone()).expect("model"), block);
    }
}

/// The paint of the second renderer of Claude Code: the space is in the bold name.
#[test]
fn the_name_on_the_wire_has_no_space_when_the_program_paints_one() {
    let rows = [
        "\x1b[38;2;78;186;101m● \x1b[mTeammate \x1b[38;2;106;155;204;1m@buoy-reader \x1b[mfinished",
        "  \x1b[38;2;168;168;168mAll buoys answer.\x1b[m",
    ];
    let mut lines = vec!["❯ Check the harbour.", ""];
    lines.extend(rows);
    let home = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None).blocks;
    let wire = conversation_block_from_model(home.last().expect("a report"));
    assert_eq!(wire.kind, ConversationBlockKind::ToolRun as i32, "{wire:#?}");
    assert_eq!(wire.tool_calls[0].argument, "@buoy-reader");
    assert_eq!(wire.tool_calls[0].preview, ["All buoys answer."]);

    let away = conversation_block_into_model(wire).expect("model");
    let BlockBody::Agent(nodes) = away.body else {
        panic!("not agent text: {:#?}", away.body);
    };
    let [Node::Paragraph(runs)] = &nodes[..] else {
        panic!("not one paragraph: {nodes:#?}");
    };
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    assert_eq!(text, "Teammate @buoy-reader finished All buoys answer.");
}

#[test]
fn a_reply_with_the_same_words_is_text_on_the_wire() {
    let wire: Vec<_> = blocks("255;255;255")
        .iter()
        .map(conversation_block_from_model)
        .collect();
    assert_eq!(wire.len(), 3);
    assert!(wire.iter().all(|block| block.tool_calls.is_empty()), "{wire:#?}");
}

#[test]
fn another_tool_call_with_the_name_stays_a_tool_run() {
    let block = Block {
        id: BlockId::new(4),
        body: BlockBody::ToolRun(vec![ToolCall {
            name: AGENT_REPORT_TOOL_NAME.to_owned(),
            argument: "docs/plan.md".to_owned(),
            preview: vec!["Written.".to_owned()],
        }]),
    };
    let wire = conversation_block_from_model(&block);
    assert_eq!(conversation_block_into_model(wire).expect("model"), block);
}
