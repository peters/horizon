use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockDelta, BlockId, CodeToken, ConversationDocument, DocumentLimits, Embed, EmbedKind,
    Inline, InlineStyle, ListItem, Node, Question, QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine,
    TokenClass, ToolCall,
};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_V1, ConversationBlock, ConversationBlockKind, ConversationCodeToken, ConversationDelta,
    ConversationEmbed, ConversationFallback, ConversationFallbackReason, ConversationFull, ConversationFullReassembler,
    ConversationInline, ConversationListItem, ConversationNode, ConversationNodeKind, ConversationQuestion,
    ConversationQuestionOption, ConversationQuestionReviewAnswer, ConversationQuestionTab, ConversationResync,
    ConversationStatusLine, ConversationSubscribe, ConversationTableCell, ConversationTableRow, ConversationTokenClass,
    ConversationToolCall, ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello, MAX_CONVERSATION_FULL_BYTES,
    MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES, MAX_FRAME_BYTES, PROTOCOL_VERSION,
    ProtocolValidationError, SyncEnvelope, Welcome, WireCodecError, conversation_block_from_model,
    conversation_block_to_model, conversation_delta_from_diff, conversation_full_chunks_from_document,
    decode_and_sanitize_envelope, decode_envelope, encode_envelope,
};
use prost::Message as _;

fn roundtrip(payload: EnvelopePayload) -> SyncEnvelope {
    let env = SyncEnvelope { payload: Some(payload) };
    let bytes = encode_envelope(&env).expect("encode should succeed");
    decode_and_sanitize_envelope(&bytes).expect("decode and sanitize should succeed")
}

fn plain_inline(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn sample_agent_block() -> Block {
    Block {
        id: BlockId::new(20),
        body: BlockBody::Agent(vec![
            Node::Heading {
                level: 2,
                text: vec![plain_inline("Summary")],
            },
            Node::List {
                ordered: true,
                start: 1,
                items: vec![ListItem {
                    task: Some(true),
                    nodes: vec![Node::Paragraph(vec![Inline {
                        text: "Done".to_owned(),
                        style: InlineStyle::CODE,
                        link: None,
                    }])],
                }],
            },
            Node::Quote(vec![Node::Paragraph(vec![Inline {
                text: "Quoted".to_owned(),
                style: InlineStyle::STRIKETHROUGH,
                link: None,
            }])]),
            Node::Code {
                language: Some("rust".to_owned()),
                text: "fn f() { let x = \"a\"; }".to_owned(),
                tokens: vec![
                    CodeToken {
                        range: 0..2,
                        class: TokenClass::Keyword,
                    },
                    CodeToken {
                        range: 3..4,
                        class: TokenClass::Function,
                    },
                    CodeToken {
                        range: 17..20,
                        class: TokenClass::String,
                    },
                ],
            },
            Node::Table {
                head: vec![vec![plain_inline("Col")]],
                rows: vec![vec![vec![plain_inline("Val")]]],
            },
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("out/chart.png"),
                width: 640,
                height: 360,
                fallback: "chart.png".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Other("diagram".to_owned()),
                asset: AssetRef::new("out/flow.svg"),
                width: 0,
                height: 0,
                fallback: "flow.svg".to_owned(),
            }),
        ]),
    }
}

fn sample_question_block() -> Block {
    Block {
        id: BlockId::new(50),
        body: BlockBody::Question(Question {
            title: "Proceed?".to_owned(),
            prompt: Some("Select one".to_owned()),
            options: vec![
                QuestionOption {
                    label: "Yes".to_owned(),
                    description: Some("Continue".to_owned()),
                    selected: true,
                },
                QuestionOption {
                    label: "No".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: vec![QuestionTab {
                title: "Step 1".to_owned(),
                answered: true,
            }],
            review: vec![QuestionReviewAnswer {
                question: "Target?".to_owned(),
                answer: "tide-pool".to_owned(),
            }],
            allow_free_text: true,
        }),
    }
}

fn rich_document() -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        revision: 7,
        status: Some(StatusLine {
            text: "Running cargo test".to_owned(),
        }),
        blocks: vec![
            Block {
                id: BlockId::new(10),
                body: BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                    text: "Check the docs".to_owned(),
                    style: InlineStyle::BOLD | InlineStyle::ITALIC,
                    link: Some("https://example.com/guide".to_owned()),
                }])]),
            },
            sample_agent_block(),
            Block {
                id: BlockId::new(40),
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: "Read".to_owned(),
                    argument: "src/lib.rs".to_owned(),
                    preview: vec!["line 1".to_owned(), "line 2".to_owned()],
                }]),
            },
            sample_question_block(),
        ],
        agent_sent_files: Vec::new(),
    }
}

fn base_full() -> ConversationFull {
    ConversationFull {
        node_id: "n1".into(),
        panel_id: "p1".into(),
        subscriber_id: 0,
        revision: 1,
        chunk_index: 0,
        chunk_count: 1,
        has_conversation_form: true,
        blocks: Vec::new(),
        status: None,
    }
}

fn assert_invalid(payload: EnvelopePayload, label: &str) {
    let env = SyncEnvelope { payload: Some(payload) };
    let bytes = encode_envelope(&env).expect("encode invalid test case");
    assert!(
        decode_and_sanitize_envelope(&bytes).is_err(),
        "{label} must fail validation"
    );
}

#[test]
fn conversation_messages_roundtrip_and_convert_losslessly() {
    let sub = ConversationSubscribe {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        last_revision: 4,
        subscriber_id: 9,
    };
    assert_eq!(
        roundtrip(EnvelopePayload::ConversationSubscribe(sub.clone())).payload,
        Some(EnvelopePayload::ConversationSubscribe(sub))
    );

    let unsub = ConversationUnsubscribe {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 9,
    };
    assert_eq!(
        roundtrip(EnvelopePayload::ConversationUnsubscribe(unsub.clone())).payload,
        Some(EnvelopePayload::ConversationUnsubscribe(unsub))
    );

    let resync = ConversationResync {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        last_revision: 3,
        subscriber_id: 9,
    };
    assert_eq!(
        roundtrip(EnvelopePayload::ConversationResync(resync.clone())).payload,
        Some(EnvelopePayload::ConversationResync(resync))
    );

    for reason in [
        ConversationFallbackReason::NotAnAgent,
        ConversationFallbackReason::AlternateScreen,
        ConversationFallbackReason::NoConversationForm,
        ConversationFallbackReason::PanelClosed,
        ConversationFallbackReason::AgentExited,
        ConversationFallbackReason::Unavailable,
    ] {
        let fb = ConversationFallback {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            reason: reason as i32,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFallback(fb.clone())).payload,
            Some(EnvelopePayload::ConversationFallback(fb))
        );
    }

    let doc = rich_document();
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 0, &doc).expect("full chunks");
    assert_eq!(chunks.len(), 1);
    let rt_full = match roundtrip(EnvelopePayload::ConversationFull(chunks[0].clone())).payload {
        Some(EnvelopePayload::ConversationFull(f)) => f,
        other => panic!("unexpected payload: {other:?}"),
    };
    let rebuilt_blocks: Vec<Block> = rt_full
        .blocks
        .iter()
        .map(conversation_block_to_model)
        .collect::<Result<_, _>>()
        .expect("blocks convert back");
    assert_eq!(rebuilt_blocks, doc.blocks);
    assert_eq!(
        rt_full.status.as_ref().map(|s| s.text.as_str()),
        Some("Running cargo test")
    );

    let delta = BlockDelta {
        upsert: vec![doc.blocks[0].clone()],
        remove: vec![BlockId::new(99)],
    };
    let wire_delta = conversation_delta_from_diff("node-home", "panel-1", 0, 6, &doc, &delta)
        .expect("delta valid")
        .expect("delta fits");
    assert_eq!(
        roundtrip(EnvelopePayload::ConversationDelta(wire_delta.clone())).payload,
        Some(EnvelopePayload::ConversationDelta(wire_delta))
    );
}

fn assert_golden(name: &str, payload: EnvelopePayload, expected: &[u8]) {
    let env = SyncEnvelope { payload: Some(payload) };
    let encoded = encode_envelope(&env).expect("encode golden");
    assert_eq!(encoded.as_slice(), expected, "golden bytes drifted for {name}");
    let decoded = decode_and_sanitize_envelope(expected).expect("decode golden");
    assert_eq!(decoded, env, "decoded golden mismatch for {name}");
}

#[test]
fn conversation_messages_match_golden_bytes() {
    assert_golden(
        "subscribe",
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            last_revision: 5,
            subscriber_id: 2,
        }),
        &[
            0xd2, 0x05, 0x0c, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x18, 0x05, 0x20, 0x02,
        ],
    );
    assert_golden(
        "unsubscribe",
        EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 2,
        }),
        &[
            0xda, 0x05, 0x0a, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x18, 0x02,
        ],
    );
    assert_golden(
        "resync",
        EnvelopePayload::ConversationResync(ConversationResync {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            last_revision: 3,
            subscriber_id: 2,
        }),
        &[
            0xe2, 0x05, 0x0c, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x18, 0x03, 0x20, 0x02,
        ],
    );
    assert_golden(
        "full",
        EnvelopePayload::ConversationFull(ConversationFull {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            revision: 1,
            chunk_index: 0,
            chunk_count: 1,
            has_conversation_form: true,
            blocks: vec![ConversationBlock {
                id: 1,
                kind: ConversationBlockKind::Agent as i32,
                nodes: vec![ConversationNode {
                    kind: ConversationNodeKind::Paragraph as i32,
                    inlines: vec![ConversationInline {
                        text: "hi".into(),
                        style_bits: 1,
                        link: None,
                    }],
                    ..Default::default()
                }],
                tool_calls: Vec::new(),
                question: None,
            }],
            status: Some(ConversationStatusLine { text: "ok".into() }),
        }),
        &[
            0xea, 0x05, 0x26, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x30, 0x01, 0x38, 0x01, 0x42,
            0x10, 0x08, 0x01, 0x10, 0x02, 0x1a, 0x0a, 0x08, 0x01, 0x12, 0x06, 0x0a, 0x02, 0x68, 0x69, 0x10, 0x01, 0x4a,
            0x04, 0x0a, 0x02, 0x6f, 0x6b,
        ],
    );
    assert_golden(
        "delta",
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: vec![1],
            upsert_blocks: Vec::new(),
            status: None,
        }),
        &[
            0xf2, 0x05, 0x0f, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x28, 0x02, 0x32, 0x01, 0x01,
        ],
    );
    assert_golden(
        "fallback",
        EnvelopePayload::ConversationFallback(ConversationFallback {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::AlternateScreen as i32,
        }),
        &[
            0xfa, 0x05, 0x0a, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x02,
        ],
    );
}

#[test]
fn conversation_full_splits_across_chunks_and_oversized_delta_falls_back() {
    let chunk_text = "x".repeat(120_000);
    let blocks: Vec<Block> = (1..=8u64)
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&chunk_text)])]),
        })
        .collect();
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: blocks.clone(),
        status: Some(StatusLine {
            text: "Streaming".into(),
        }),
        revision: 3,
        agent_sent_files: Vec::new(),
    };

    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 4, &doc).expect("chunked full");
    assert!(chunks.len() >= 2, "expected multiple chunks, got {}", chunks.len());
    let mut reassembled = Vec::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.chunk_index, u32::try_from(idx).expect("idx"));
        assert_eq!(chunk.chunk_count, u32::try_from(chunks.len()).expect("len"));
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationFull(chunk.clone())),
        };
        let bytes = encode_envelope(&env).expect("chunk encodes");
        assert!(bytes.len() <= MAX_CONVERSATION_MESSAGE_BYTES + 16);
        let decoded = decode_and_sanitize_envelope(&bytes).expect("chunk validates");
        let Some(EnvelopePayload::ConversationFull(rt)) = decoded.payload else {
            panic!("expected ConversationFull");
        };
        if idx + 1 == chunks.len() {
            assert_eq!(rt.status.as_ref().map(|s| s.text.as_str()), Some("Streaming"));
        } else {
            assert!(rt.status.is_none());
        }
        for b in &rt.blocks {
            reassembled.push(conversation_block_to_model(b).expect("block converts"));
        }
    }
    assert_eq!(reassembled, blocks);

    let big_delta = BlockDelta {
        upsert: blocks,
        remove: Vec::new(),
    };
    let delta_opt =
        conversation_delta_from_diff("node-home", "panel-1", 4, 2, &doc, &big_delta).expect("should not error");
    assert!(delta_opt.is_none(), "oversized delta must return None to trigger full");
}

#[test]
fn conversation_limits_header_blocks_text_and_links() {
    let mut m = base_full();
    m.revision = 0;
    assert_invalid(EnvelopePayload::ConversationFull(m), "revision 0");

    let mut m = base_full();
    m.chunk_count = 0;
    assert_invalid(EnvelopePayload::ConversationFull(m), "chunk_count 0");

    let mut m = base_full();
    m.chunk_count = MAX_CONVERSATION_FULL_CHUNKS + 1;
    assert_invalid(EnvelopePayload::ConversationFull(m), "chunk_count over max");

    let mut m = base_full();
    m.chunk_index = 1;
    assert_invalid(EnvelopePayload::ConversationFull(m), "chunk_index >= chunk_count");

    let mut m = base_full();
    m.status = Some(ConversationStatusLine {
        text: "s".repeat(DocumentLimits::MAX_STATUS_BYTES + 1),
    });
    assert_invalid(EnvelopePayload::ConversationFull(m), "status too long");

    let mut m = base_full();
    m.blocks = (0..=DocumentLimits::MAX_BLOCKS as u64)
        .map(|id| ConversationBlock {
            id,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        })
        .collect();
    assert_invalid(EnvelopePayload::ConversationFull(m), "too many blocks");

    let mut m = base_full();
    m.blocks = vec![
        ConversationBlock {
            id: 5,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        },
        ConversationBlock {
            id: 5,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        },
    ];
    assert_invalid(EnvelopePayload::ConversationFull(m), "duplicate block id");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            inlines: vec![ConversationInline {
                text: "a".repeat(DocumentLimits::MAX_TEXT_BYTES + 1),
                style_bits: 0,
                link: None,
            }],
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "inline text too long");

    for bad_link in ["http://example.com", "file:///etc/passwd", "javascript:alert(1)"] {
        let mut m = base_full();
        m.blocks = vec![ConversationBlock {
            id: 1,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: "click".into(),
                    style_bits: 0,
                    link: Some(bad_link.into()),
                }],
                ..Default::default()
            }],
            ..Default::default()
        }];
        assert_invalid(EnvelopePayload::ConversationFull(m), bad_link);
    }
}

#[test]
fn conversation_limits_nodes_nesting_code_and_tables() {
    for bad_level in [0u32, 7u32] {
        let mut m = base_full();
        m.blocks = vec![ConversationBlock {
            id: 1,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Heading as i32,
                heading_level: bad_level,
                ..Default::default()
            }],
            ..Default::default()
        }];
        assert_invalid(EnvelopePayload::ConversationFull(m), "bad heading level");
    }

    let make_nested_list = |depth: usize| {
        let mut node = ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            inlines: vec![ConversationInline {
                text: "leaf".into(),
                style_bits: 0,
                link: None,
            }],
            ..Default::default()
        };
        for _ in 0..depth {
            node = ConversationNode {
                kind: ConversationNodeKind::List as i32,
                list_items: vec![ConversationListItem {
                    task: None,
                    nodes: vec![node],
                }],
                ..Default::default()
            };
        }
        node
    };
    let mut ok_depth = base_full();
    ok_depth.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![make_nested_list(DocumentLimits::MAX_NESTING_DEPTH)],
        ..Default::default()
    }];
    let _ = roundtrip(EnvelopePayload::ConversationFull(ok_depth));

    let mut deep = base_full();
    deep.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![make_nested_list(DocumentLimits::MAX_NESTING_DEPTH + 1)],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(deep), "nesting depth > 32");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Code as i32,
            code_text: "\u{e9}".into(),
            code_tokens: vec![ConversationCodeToken {
                start: 0,
                end: 1,
                token_class: ConversationTokenClass::String as i32,
            }],
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "code token mid-char");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Table as i32,
            table_head: vec![ConversationTableCell::default(); DocumentLimits::MAX_TABLE_COLUMNS + 1],
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "table columns > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Table as i32,
            table_rows: vec![ConversationTableRow::default(); DocumentLimits::MAX_TABLE_ROWS + 1],
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "table rows > max");
}

#[test]
fn conversation_limits_tools_and_questions() {
    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::ToolRun as i32,
        tool_calls: vec![ConversationToolCall::default(); DocumentLimits::MAX_TOOL_CALLS_PER_RUN + 1],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "tool calls > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::ToolRun as i32,
        tool_calls: vec![ConversationToolCall {
            name: "Bash".into(),
            argument: "ls".into(),
            preview: vec!["x".into(); DocumentLimits::MAX_TOOL_PREVIEW_LINES + 1],
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "preview lines > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Question as i32,
        question: Some(ConversationQuestion {
            title: "Q".into(),
            options: vec![ConversationQuestionOption::default(); DocumentLimits::MAX_QUESTION_OPTIONS + 1],
            ..Default::default()
        }),
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "question options > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Question as i32,
        question: Some(ConversationQuestion {
            title: "Q".into(),
            tabs: vec![ConversationQuestionTab::default(); DocumentLimits::MAX_QUESTION_TABS + 1],
            ..Default::default()
        }),
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "question tabs > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Question as i32,
        question: Some(ConversationQuestion {
            title: "Q".into(),
            review: vec![ConversationQuestionReviewAnswer::default(); DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS + 1],
            ..Default::default()
        }),
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "question review > max");
}

#[test]
fn conversation_limits_embeds_and_unused_fields() {
    let embed_node = || ConversationNode {
        kind: ConversationNodeKind::Embed as i32,
        embed: Some(ConversationEmbed {
            is_image: true,
            other_kind: String::new(),
            asset: "a.png".into(),
            width: 10,
            height: 10,
            fallback: "a".into(),
        }),
        ..Default::default()
    };
    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: (0..=DocumentLimits::MAX_EMBEDS_PER_BLOCK)
            .map(|_| embed_node())
            .collect(),
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "embeds per block > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Embed as i32,
            embed: Some(ConversationEmbed {
                is_image: true,
                other_kind: String::new(),
                asset: "a".repeat(DocumentLimits::MAX_ASSET_REF_BYTES + 1),
                width: 10,
                height: 10,
                fallback: "a".into(),
            }),
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "embed asset > max");

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::ToolRun as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert_invalid(EnvelopePayload::ConversationFull(m), "unused fields on block");
}

#[test]
fn conversation_limits_deltas_fallback_and_styles() {
    assert_invalid(
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 0,
            revision: 1,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
        }),
        "delta base_revision 0",
    );
    assert_invalid(
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 5,
            revision: 5,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
        }),
        "delta revision <= base_revision",
    );
    assert_invalid(
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: vec![7, 7],
            upsert_blocks: Vec::new(),
            status: None,
        }),
        "delta duplicate removed_block_ids",
    );
    assert_invalid(
        EnvelopePayload::ConversationFallback(ConversationFallback {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::Unspecified as i32,
        }),
        "fallback unspecified reason",
    );

    let mut m = base_full();
    m.blocks = vec![ConversationBlock {
        id: 1,
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            inlines: vec![ConversationInline {
                text: "ok".into(),
                style_bits: 0xFF,
                link: None,
            }],
            ..Default::default()
        }],
        ..Default::default()
    }];
    let Some(EnvelopePayload::ConversationFull(sanitized)) = roundtrip(EnvelopePayload::ConversationFull(m)).payload
    else {
        panic!("expected ConversationFull");
    };
    assert_eq!(
        sanitized.blocks[0].nodes[0].inlines[0].style_bits,
        u32::from(InlineStyle::from_bits_truncate(0xFF).bits())
    );
}

#[test]
fn fuzz_truncated_oversized_and_random_payloads_never_panic() {
    let doc = rich_document();
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 0, &doc).expect("chunks");
    let valid_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationFull(chunks[0].clone())),
    })
    .expect("encode");

    for len in 0..valid_bytes.len() {
        let _ = decode_and_sanitize_envelope(&valid_bytes[..len]);
    }

    let oversized = vec![0x0A; MAX_FRAME_BYTES + 1];
    assert_eq!(
        decode_and_sanitize_envelope(&oversized),
        Err(WireCodecError::FrameTooLarge(MAX_FRAME_BYTES + 1, MAX_FRAME_BYTES))
    );

    let mut big_full = base_full();
    for id in 1..=4u64 {
        big_full.blocks.push(conversation_block_from_model(&Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&"z".repeat(200_000))])]),
        }));
    }
    let big_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationFull(big_full)),
    })
    .expect("fits MAX_FRAME_BYTES");
    assert_eq!(
        decode_and_sanitize_envelope(&big_bytes),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(
            "conversation_full",
            MAX_CONVERSATION_MESSAGE_BYTES
        )))
    );

    let mut seed: u64 = 0x5EED_C0DE_1234_5678;
    let mut next_byte = || -> u8 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 56) as u8
    };
    for case in 0..256usize {
        let len = (case % 96) + 1;
        let mut buf = Vec::with_capacity(len + 3);
        let tag_offset = u8::try_from(case % 6).expect("mod 6 fits u8");
        buf.push(0xd2u8.wrapping_add(tag_offset * 8));
        buf.push(0x05);
        for _ in 0..len {
            buf.push(next_byte());
        }
        let _ = decode_and_sanitize_envelope(&buf);
    }
}

#[test]
fn capability_negotiation_and_old_peer_unknown_field_behavior() {
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-away".into(),
        node_id: String::new(),
        display_name: "Away".into(),
        color_idx: 0,
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_CONVERSATION_V1.into()],
        known_store_id: String::new(),
    };
    assert_eq!(
        roundtrip(EnvelopePayload::Hello(hello.clone())).payload,
        Some(EnvelopePayload::Hello(hello))
    );

    let welcome = Welcome {
        protocol_version: PROTOCOL_VERSION,
        store_id: "store-1".into(),
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_CONVERSATION_V1.into()],
        server_time_ms: 1_000,
        acked_input_seq: 0,
    };
    assert_eq!(
        roundtrip(EnvelopePayload::Welcome(welcome.clone())).payload,
        Some(EnvelopePayload::Welcome(welcome))
    );

    // Unknown SyncEnvelope field number (simulating an old peer that does not know a newer field)
    // decodes to EmptyEnvelope rather than panicking or silently succeeding.
    let unknown_field_199 = [0xba, 0x0c, 0x02, 0x08, 0x01];
    assert_eq!(decode_envelope(&unknown_field_199), Err(WireCodecError::EmptyEnvelope));
}

fn small_paragraph_doc(block_count: usize) -> ConversationDocument {
    let text = "a".repeat(80);
    let blocks = (1..=block_count as u64)
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&text)])]),
        })
        .collect();
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: Some(StatusLine { text: "Ready".into() }),
        revision: 11,
        agent_sent_files: Vec::new(),
    }
}

fn best_pack_duration(doc: &ConversationDocument, samples: usize) -> (Duration, Vec<ConversationFull>) {
    let mut best = Duration::MAX;
    let mut last_chunks = Vec::new();
    for _ in 0..samples {
        let start = Instant::now();
        let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 7, doc).expect("pack");
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
        last_chunks = chunks;
    }
    (best, last_chunks)
}

#[test]
fn conversation_full_packs_max_blocks_in_linear_time() {
    let quarter_count = DocumentLimits::MAX_BLOCKS / 4;
    let full_count = DocumentLimits::MAX_BLOCKS;
    let quarter_doc = small_paragraph_doc(quarter_count);
    let full_doc = small_paragraph_doc(full_count);

    let (quarter_best, _) = best_pack_duration(&quarter_doc, 5);
    let (full_best, full_chunks) = best_pack_duration(&full_doc, 5);

    assert_eq!(full_chunks.len(), 1, "4096 small blocks fit in one 512 KiB chunk");
    assert!(full_chunks[0].encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);

    let mut reassembler = ConversationFullReassembler::new();
    let mut rebuilt = None;
    for chunk in full_chunks {
        rebuilt = reassembler.push(chunk).expect("reassemble MAX_BLOCKS");
    }
    assert_eq!(rebuilt, Some(full_doc));
    assert!(reassembler.is_empty());

    // O(n) gives ~4x for 4n vs n; O(n^2) gives ~16x (and takes seconds at MAX_BLOCKS).
    let quarter_ns = quarter_best.as_nanos().max(1);
    let full_ns = full_best.as_nanos();
    assert!(
        full_ns < quarter_ns * 9,
        "expected linear packing ratio < 9x for 4n/n ({full_count}/{quarter_count}), got quarter={quarter_best:?}, full={full_best:?}"
    );
}

#[test]
fn conversation_full_chunk_boundaries_exact_at_size_limit() {
    // 1) Two blocks where block 2 lands on the exact MAX_CONVERSATION_MESSAGE_BYTES boundary.
    // Keep every inline text <= DocumentLimits::MAX_TEXT_BYTES (262_144) by using two paragraphs in block 1.
    let block1 = Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![plain_inline(&"a".repeat(200_000))]),
            Node::Paragraph(vec![plain_inline(&"c".repeat(120_000))]),
        ]),
    };
    let make_two_block_doc = |b2_len: usize| ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            block1.clone(),
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&"b".repeat(b2_len))])]),
            },
        ],
        status: Some(StatusLine {
            text: "Boundary".into(),
        }),
        revision: 5,
        agent_sent_files: Vec::new(),
    };

    // Base length >= 16_384 keeps protobuf length varints at a fixed 3 bytes when adjusting.
    let probe_len = 150_000usize;
    let probe_doc = make_two_block_doc(probe_len);
    let probe_chunks = conversation_full_chunks_from_document("n1", "p1", 1, &probe_doc).expect("probe fits");
    assert_eq!(probe_chunks.len(), 1);
    let slack = MAX_CONVERSATION_MESSAGE_BYTES - probe_chunks[0].encoded_len();
    let exact_len = probe_len + slack;

    let exact_doc = make_two_block_doc(exact_len);
    let exact_chunks = conversation_full_chunks_from_document("n1", "p1", 1, &exact_doc).expect("exact fit");
    assert_eq!(exact_chunks.len(), 1, "exact-fit document must stay in 1 chunk");
    assert_eq!(exact_chunks[0].encoded_len(), MAX_CONVERSATION_MESSAGE_BYTES);

    // 2) One byte over splits cleanly into 2 chunks and round-trips to the same document.
    let over_doc = make_two_block_doc(exact_len + 1);
    let over_chunks = conversation_full_chunks_from_document("n1", "p1", 1, &over_doc).expect("one byte over splits");
    assert_eq!(over_chunks.len(), 2, "one byte over must split into 2 chunks");
    assert_eq!(over_chunks[0].blocks.len(), 1);
    assert_eq!(over_chunks[1].blocks.len(), 1);
    for chunk in &over_chunks {
        assert!(chunk.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);
    }
    let mut reassembler = ConversationFullReassembler::new();
    assert!(reassembler.push(over_chunks[0].clone()).expect("chunk 0").is_none());
    let rebuilt = reassembler.push(over_chunks[1].clone()).expect("chunk 1");
    assert_eq!(rebuilt, Some(over_doc));

    // 3) Single block that exactly fits vs 1 byte larger than a chunk.
    let make_solo_block_doc = |p3_len: usize| ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![plain_inline(&"x".repeat(200_000))]),
                Node::Paragraph(vec![plain_inline(&"z".repeat(200_000))]),
                Node::Paragraph(vec![plain_inline(&"y".repeat(p3_len))]),
            ]),
        }],
        status: None,
        revision: 6,
        agent_sent_files: Vec::new(),
    };
    let solo_probe =
        conversation_full_chunks_from_document("n1", "p1", 1, &make_solo_block_doc(100_000)).expect("solo probe");
    assert_eq!(solo_probe.len(), 1);
    let solo_exact_len = 100_000 + (MAX_CONVERSATION_MESSAGE_BYTES - solo_probe[0].encoded_len());
    let solo_exact = conversation_full_chunks_from_document("n1", "p1", 1, &make_solo_block_doc(solo_exact_len))
        .expect("solo exact fit");
    assert_eq!(solo_exact.len(), 1);
    assert_eq!(solo_exact[0].encoded_len(), MAX_CONVERSATION_MESSAGE_BYTES);

    let solo_too_big = conversation_full_chunks_from_document("n1", "p1", 1, &make_solo_block_doc(solo_exact_len + 1));
    assert_eq!(
        solo_too_big,
        Err(ProtocolValidationError::FieldTooLong(
            "conversation_full",
            MAX_CONVERSATION_MESSAGE_BYTES
        ))
    );

    // 4) Document needing MAX_CONVERSATION_FULL_CHUNKS + 1 chunks is rejected.
    let large_blocks: Vec<Block> = (1..=(u64::from(MAX_CONVERSATION_FULL_CHUNKS) * 2 + 1))
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&"m".repeat(260_000))])]),
        })
        .collect();
    let too_many_chunks_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: large_blocks,
        status: None,
        revision: 7,
        agent_sent_files: Vec::new(),
    };
    assert!(matches!(
        conversation_full_chunks_from_document("n1", "p1", 1, &too_many_chunks_doc),
        Err(ProtocolValidationError::CountExceeded("conversation_full.chunks", _, max))
            if max == MAX_CONVERSATION_FULL_CHUNKS as usize
    ));
}

#[test]
fn conversation_full_chunked_roundtrip_via_reassembler() {
    let mut doc = rich_document();
    let pad = "p".repeat(180_000);
    for id in 100..108u64 {
        doc.blocks.push(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&pad)])]),
        });
    }

    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 42, &doc).expect("pack");
    assert!(chunks.len() >= 3, "expected at least 3 chunks, got {}", chunks.len());

    let mut reassembler = ConversationFullReassembler::new();
    let mut result = None;
    for (idx, chunk) in chunks.iter().enumerate() {
        let wire = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationFull(chunk.clone())),
        })
        .expect("encode chunk");
        let decoded = decode_and_sanitize_envelope(&wire).expect("decode chunk");
        let Some(EnvelopePayload::ConversationFull(rt_chunk)) = decoded.payload else {
            panic!("expected ConversationFull");
        };
        result = reassembler.push(rt_chunk).expect("push chunk");
        if idx + 1 < chunks.len() {
            assert!(result.is_none());
            assert_eq!(reassembler.buffered_chunks(), u32::try_from(idx + 1).expect("idx"));
            assert!(reassembler.buffered_bytes() > 0);
        }
    }
    assert_eq!(result, Some(doc));
    assert!(reassembler.is_empty());
    assert_eq!(reassembler.buffered_bytes(), 0);
    assert_eq!(reassembler.buffered_blocks(), 0);
}

fn three_chunk_doc_and_chunks() -> (ConversationDocument, Vec<ConversationFull>) {
    let pad = "q".repeat(180_000);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (1..=6u64)
            .map(|id| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&pad)])]),
            })
            .collect(),
        status: Some(StatusLine { text: "Done".into() }),
        revision: 9,
        agent_sent_files: Vec::new(),
    };
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 3, &doc).expect("pack");
    assert_eq!(chunks.len(), 3);
    (doc, chunks)
}

#[test]
fn conversation_full_reassembler_rejects_bad_order_and_headers_without_growing_memory() {
    let (doc, chunks) = three_chunk_doc_and_chunks();

    // Out-of-order first chunk is refused without allocating state.
    let mut r = ConversationFullReassembler::new();
    assert_eq!(
        r.push(chunks[1].clone()),
        Err(ProtocolValidationError::InvalidPayload("conversation_full.chunk_order"))
    );
    assert!(r.is_empty());
    assert_eq!(r.buffered_bytes(), 0);

    // Accept chunk 0, snapshot buffered metrics.
    assert!(r.push(chunks[0].clone()).expect("chunk 0").is_none());
    let snap = (r.buffered_chunks(), r.buffered_bytes(), r.buffered_blocks());
    assert_eq!(snap.0, 1);
    assert!(snap.1 > 0);

    // Duplicate chunk 0 and skipped chunk 2 refused without growing memory.
    for bad in [chunks[0].clone(), chunks[2].clone()] {
        assert_eq!(
            r.push(bad),
            Err(ProtocolValidationError::InvalidPayload("conversation_full.chunk_order"))
        );
        assert_eq!((r.buffered_chunks(), r.buffered_bytes(), r.buffered_blocks()), snap);
    }

    // Mismatched revision refused without growing memory.
    let mut bad_rev = chunks[1].clone();
    bad_rev.revision += 1;
    assert_eq!(
        r.push(bad_rev),
        Err(ProtocolValidationError::IdentityConflict(
            "conversation_full.chunk_header"
        ))
    );
    assert_eq!((r.buffered_chunks(), r.buffered_bytes(), r.buffered_blocks()), snap);

    // Status on a non-final chunk refused without growing memory.
    let mut bad_status = chunks[1].clone();
    bad_status.status = Some(ConversationStatusLine { text: "early".into() });
    assert_eq!(
        r.push(bad_status),
        Err(ProtocolValidationError::InvalidPayload("conversation_full.status"))
    );
    assert_eq!((r.buffered_chunks(), r.buffered_bytes(), r.buffered_blocks()), snap);

    // Cross-chunk duplicate block ID refused without growing memory.
    let mut dup_block = chunks[1].clone();
    dup_block.blocks[0].id = chunks[0].blocks[0].id;
    assert_eq!(
        r.push(dup_block),
        Err(ProtocolValidationError::IdentityConflict("conversation_full.blocks"))
    );
    assert_eq!((r.buffered_chunks(), r.buffered_bytes(), r.buffered_blocks()), snap);

    // Valid remaining chunks still succeed cleanly after all rejections.
    assert!(r.push(chunks[1].clone()).expect("chunk 1").is_none());
    assert_eq!(r.push(chunks[2].clone()).expect("chunk 2"), Some(doc));
    assert!(r.is_empty());
}

#[test]
fn conversation_full_reassembler_enforces_chunk_byte_and_block_limits() {
    let (_, chunks) = three_chunk_doc_and_chunks();

    // Chunk-count cap enforced before accepting chunk 0.
    let mut tight_chunks = ConversationFullReassembler::with_limits(2, MAX_CONVERSATION_FULL_BYTES);
    assert_eq!(
        tight_chunks.push(chunks[0].clone()),
        Err(ProtocolValidationError::InvalidPayload("conversation_full.chunk_count"))
    );
    assert!(tight_chunks.is_empty());

    // Cumulative byte cap enforced without growing memory.
    let tight_cap = chunks[0].encoded_len() + 10;
    let mut tight_bytes = ConversationFullReassembler::with_limits(MAX_CONVERSATION_FULL_CHUNKS, tight_cap);
    assert!(tight_bytes.push(chunks[0].clone()).expect("chunk 0 fits cap").is_none());
    let before = tight_bytes.buffered_bytes();
    assert_eq!(
        tight_bytes.push(chunks[1].clone()),
        Err(ProtocolValidationError::FieldTooLong(
            "conversation_full.total_bytes",
            tight_cap
        ))
    );
    assert_eq!(tight_bytes.buffered_bytes(), before);
    assert_eq!(tight_bytes.buffered_chunks(), 1);

    // Cross-chunk cumulative block count > DocumentLimits::MAX_BLOCKS refused without growing memory.
    let mut block_limit = ConversationFullReassembler::new();
    let c0_blocks: Vec<ConversationBlock> = (1..=DocumentLimits::MAX_BLOCKS as u64)
        .map(|id| ConversationBlock {
            id,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        })
        .collect();
    let c0 = ConversationFull {
        node_id: "n1".into(),
        panel_id: "p1".into(),
        subscriber_id: 0,
        revision: 1,
        chunk_index: 0,
        chunk_count: 2,
        has_conversation_form: true,
        blocks: c0_blocks,
        status: None,
    };
    let c1 = ConversationFull {
        node_id: "n1".into(),
        panel_id: "p1".into(),
        subscriber_id: 0,
        revision: 1,
        chunk_index: 1,
        chunk_count: 2,
        has_conversation_form: true,
        blocks: vec![ConversationBlock {
            id: DocumentLimits::MAX_BLOCKS as u64 + 1,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        }],
        status: None,
    };
    assert!(block_limit.push(c0).expect("chunk 0").is_none());
    let blocks_before = block_limit.buffered_blocks();
    assert_eq!(
        block_limit.push(c1),
        Err(ProtocolValidationError::CountExceeded(
            "conversation_full.blocks",
            DocumentLimits::MAX_BLOCKS + 1,
            DocumentLimits::MAX_BLOCKS,
        ))
    );
    assert_eq!(block_limit.buffered_blocks(), blocks_before);
}
