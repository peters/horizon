use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockDelta, BlockId, CodeToken, ConversationDocument, DocumentLimits, Embed, EmbedKind,
    Inline, InlineStyle, ListItem, Node, Question, QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine,
    TokenClass, ToolCall,
};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_V1, ConversationBlock, ConversationBlockKind, ConversationCodeToken, ConversationDelta,
    ConversationEmbed, ConversationFallback, ConversationFallbackReason, ConversationFull, ConversationInline,
    ConversationListItem, ConversationNode, ConversationNodeKind, ConversationQuestion, ConversationQuestionOption,
    ConversationQuestionReviewAnswer, ConversationQuestionTab, ConversationResync, ConversationStatusLine,
    ConversationSubscribe, ConversationTableCell, ConversationTableRow, ConversationTokenClass, ConversationToolCall,
    ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello, MAX_CONVERSATION_FULL_CHUNKS,
    MAX_CONVERSATION_MESSAGE_BYTES, MAX_FRAME_BYTES, PROTOCOL_VERSION, ProtocolValidationError, SyncEnvelope, Welcome,
    WireCodecError, conversation_block_from_model, conversation_block_to_model, conversation_delta_from_diff,
    conversation_full_chunks_from_document, decode_and_sanitize_envelope, decode_envelope, encode_envelope,
};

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
