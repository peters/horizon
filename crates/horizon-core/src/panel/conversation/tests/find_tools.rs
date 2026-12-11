use horizon_conversation::{
    BACKGROUND_NOTICE_TOOL_NAME, Block, BlockBody, BlockId, ConversationDocument, ToolCall,
    is_background_notice_tool_call,
};
use horizon_terminal::MAX_MATCHES;

use super::super::{BlockHits, BlockLines, FindQuery, FindRole, block_lines, count_matches};

#[test]
fn tool_run_lines_follow_call_order_with_tool_role() {
    let block = Block {
        id: BlockId::new(10),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "Read".to_owned(),
                argument: "src/hash.rs".to_owned(),
                preview: vec!["line 1".to_owned(), "line 2".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test".to_owned(),
                preview: vec!["ok".to_owned()],
            },
        ]),
    };

    let mut out = BlockLines::default();
    block_lines(&block, true, &mut out);

    assert_eq!(
        out.lines,
        vec!["Read", "src/hash.rs", "line 1", "line 2", "Bash", "cargo test", "ok"]
    );
    assert_eq!(out.roles, vec![FindRole::Tool; 7]);
    assert_eq!(FindRole::Tool.index(), 3);
}

#[test]
fn tool_run_empty_argument_adds_no_line_and_newline_splits_preview() {
    let block = Block {
        id: BlockId::new(11),
        body: BlockBody::ToolRun(vec![ToolCall {
            name: "Grep".to_owned(),
            argument: String::new(),
            preview: vec!["first line\nsecond line".to_owned()],
        }]),
    };

    let mut out = BlockLines::default();
    block_lines(&block, true, &mut out);

    assert_eq!(out.lines, vec!["Grep", "first line", "second line"]);
    assert_eq!(out.roles, vec![FindRole::Tool; 3]);
}

#[test]
fn background_notice_tool_run_follows_same_line_rule() {
    let call = ToolCall {
        name: BACKGROUND_NOTICE_TOOL_NAME.to_owned(),
        argument: "cargo build --release".to_owned(),
        preview: vec!["hash mismatch in tide-pool".to_owned()],
    };
    assert!(
        is_background_notice_tool_call(&call),
        "test call must be recognized as a background notice"
    );

    let block = Block {
        id: BlockId::new(12),
        body: BlockBody::ToolRun(vec![call]),
    };
    let mut out = BlockLines::default();
    block_lines(&block, true, &mut out);

    assert_eq!(
        out.lines,
        vec![
            BACKGROUND_NOTICE_TOOL_NAME,
            "cargo build --release",
            "hash mismatch in tide-pool"
        ]
    );
    assert_eq!(out.roles, vec![FindRole::Tool; 3]);

    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 2,
        blocks: vec![block],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };
    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.by_role, [0, 0, 0, 1]);
    assert_eq!(
        counts.blocks,
        vec![BlockHits {
            block_id: BlockId::new(12),
            by_role: [0, 0, 0, 1],
        }]
    );
}

#[test]
fn large_tool_run_caps_matches_at_max_matches_and_counts_in_tool_role_only() {
    let calls: Vec<ToolCall> = (0..256)
        .map(|call_idx| ToolCall {
            name: format!("Tool{call_idx}"),
            argument: format!("arg_{call_idx}"),
            preview: (0..64)
                .map(|line_idx| format!("hash line {call_idx}:{line_idx}"))
                .collect(),
        })
        .collect();
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 5,
        blocks: vec![Block {
            id: BlockId::new(50),
            body: BlockBody::ToolRun(calls),
        }],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    let max_u16 = u16::try_from(MAX_MATCHES).expect("MAX_MATCHES fits u16");
    let max_u32 = u32::try_from(MAX_MATCHES).expect("MAX_MATCHES fits u32");

    assert_eq!(counts.by_role, [0, 0, 0, max_u32]);
    assert_eq!(
        counts.blocks,
        vec![BlockHits {
            block_id: BlockId::new(50),
            by_role: [0, 0, 0, max_u16],
        }]
    );
}

#[test]
fn closed_row_summary_text_is_not_searched() {
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 3,
        blocks: vec![Block {
            id: BlockId::new(60),
            body: BlockBody::ToolRun(vec![
                ToolCall {
                    name: "Read".to_owned(),
                    argument: "a.rs".to_owned(),
                    preview: vec!["ok".to_owned()],
                },
                ToolCall {
                    name: "Read".to_owned(),
                    argument: "b.rs".to_owned(),
                    preview: vec!["ok".to_owned()],
                },
            ]),
        }],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    for closed_only in ["tool calls", "×2"] {
        let query = FindQuery::new(closed_only, false).expect("valid query");
        let counts = count_matches(&doc, &query, true);
        assert!(counts.blocks.is_empty(), "{closed_only:?} must not match");
        assert_eq!(counts.by_role, [0, 0, 0, 0]);
    }
}
