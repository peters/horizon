use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockDelta, BlockId, CodeToken, ConversationDocument, DocumentLimits, Embed, EmbedKind,
    Inline, InlineStyle, ListItem, MAX_PROMPT_SUGGESTION_BYTES, Node, Question, QuestionFocus, QuestionOption,
    QuestionReviewAnswer, QuestionTab, StatusLine, TokenClass, ToolCall,
};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, ConversationAgentSentFiles, ConversationBlock,
    ConversationBlockKind, ConversationCodeToken, ConversationDelta, ConversationEmbed, ConversationFallback,
    ConversationFallbackReason, ConversationFull, ConversationFullReassembler, ConversationInline,
    ConversationListItem, ConversationNode, ConversationNodeKind, ConversationQuestion, ConversationQuestionOption,
    ConversationQuestionReviewAnswer, ConversationQuestionTab, ConversationResync, ConversationRunNumbers,
    ConversationStatusLine, ConversationSubscribe, ConversationTableCell, ConversationTableRow, ConversationTail,
    ConversationTokenClass, ConversationToolCall, ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello,
    MAX_CONVERSATION_FULL_BYTES, MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES, MAX_FRAME_BYTES,
    PROTOCOL_VERSION, ProtocolValidationError, SyncEnvelope, Welcome, WireCodecError, conversation_block_from_model,
    conversation_block_to_model, conversation_delta_from_diff, conversation_delta_with_prompt_suggestion,
    conversation_full_chunks_from_document, conversation_full_chunks_with_prompt_suggestion,
    conversation_usable_on_connection, decode_and_sanitize_envelope, decode_envelope, encode_envelope,
    has_conversation_epoch_capabilities,
};
use prost::Message as _;

fn no_runs() -> ConversationRunNumbers {
    ConversationRunNumbers::new()
}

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
            active_tab: Some(0),
            review: vec![QuestionReviewAnswer {
                question: "Target?".to_owned(),
                answer: "tide-pool".to_owned(),
            }],
            allow_free_text: true,
            focus: QuestionFocus::OwnAnswer,
            cursor: Some(1),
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
        ..ConversationDocument::default()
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
        stream_epoch: 7,
        agent_sent_files: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
        queued_previews: Vec::new(),
        prompt_suggestion: String::new(),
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
fn pending_previews_validate_before_display_on_full_and_delta() {
    let mut early = base_full();
    early.chunk_count = 2;
    early.queued_previews.push("early".into());
    assert_invalid(EnvelopePayload::ConversationFull(early), "queue before final chunk");
    let base = ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        ..ConversationDocument::default()
    };
    let next = ConversationDocument {
        revision: 2,
        queued_previews: vec!["one".into(), "two".into()],
        ..base.clone()
    };
    let delta = conversation_delta_from_diff("n", "p", 0, 7, &base, &next, &BlockDelta::default())
        .expect("valid")
        .expect("fits");
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationDelta(delta.clone())),
    })
    .expect("encode");
    assert_eq!(
        decode_and_sanitize_envelope(&bytes).expect("valid").payload,
        Some(EnvelopePayload::ConversationDelta(delta.clone()))
    );
    for items in [
        vec!["ab\ncd".into()],
        vec!["a\u{202e}".into()],
        vec![" ".into()],
        vec!["x".repeat(DocumentLimits::MAX_STATUS_BYTES + 1)],
        vec!["same".into(); DocumentLimits::MAX_QUEUED_PREVIEWS + 1],
    ] {
        let mut bad = next.clone();
        bad.queued_previews.clone_from(&items);
        assert!(conversation_full_chunks_from_document("n", "p", 0, 7, &bad).is_err());
        assert!(conversation_delta_from_diff("n", "p", 0, 7, &base, &bad, &BlockDelta::default()).is_err());
        assert_invalid(
            EnvelopePayload::ConversationFull(ConversationFull {
                queued_previews: items.clone(),
                ..base_full()
            }),
            "bad full queue",
        );
        assert_invalid(
            EnvelopePayload::ConversationDelta(ConversationDelta {
                queued_previews: items,
                ..delta.clone()
            }),
            "bad delta queue",
        );
    }
}

#[test]
fn conversation_messages_roundtrip_and_convert_losslessly() {
    let sub = ConversationSubscribe {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        last_revision: 4,
        subscriber_id: 9,
        stream_epoch: 42,
        tail: None,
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
        stream_epoch: 42,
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
            stream_epoch: 42,
            approval_open: false,
            start_page: false,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFallback(fb.clone())).payload,
            Some(EnvelopePayload::ConversationFallback(fb))
        );
    }

    let doc = rich_document();
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 0, 42, &doc).expect("full chunks");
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
    let base_doc = ConversationDocument {
        revision: 6,
        ..doc.clone()
    };
    let wire_delta = conversation_delta_from_diff("node-home", "panel-1", 0, 42, &base_doc, &doc, &delta)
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

fn golden_full_payload() -> EnvelopePayload {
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
            divider: false,
            waiting_questions: 0,
            run: 0,
        }],
        status: Some(ConversationStatusLine { text: "ok".into() }),
        stream_epoch: 7,
        agent_sent_files: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
        queued_previews: Vec::new(),
        prompt_suggestion: String::new(),
    })
}

/// An older peer skips the request for only the end of a conversation (SYNC-244), and the rest of the
/// message stays the same.
#[test]
fn sync_subscribe_with_a_tail_only_adds_a_field_at_the_end() {
    let complete = ConversationSubscribe {
        node_id: "n1".into(),
        panel_id: "p1".into(),
        last_revision: 5,
        subscriber_id: 2,
        stream_epoch: 7,
        tail: None,
    };
    let with_tail = ConversationSubscribe {
        tail: Some(ConversationTail {
            max_bytes: 16_384,
            first_line: 3,
        }),
        ..complete.clone()
    };
    assert_eq!(
        roundtrip(EnvelopePayload::ConversationSubscribe(with_tail.clone())).payload,
        Some(EnvelopePayload::ConversationSubscribe(with_tail.clone()))
    );
    let (old, new) = (complete.encode_to_vec(), with_tail.encode_to_vec());
    let field = new.strip_prefix(old.as_slice()).expect("the older fields come first");
    assert_eq!(field, [0x32, 0x06, 0x08, 0x80, 0x80, 0x01, 0x10, 0x03]);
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
            stream_epoch: 7,
            tail: None,
        }),
        &[
            0xd2, 0x05, 0x0e, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x18, 0x05, 0x20, 0x02, 0x28, 0x07,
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
            stream_epoch: 7,
        }),
        &[
            0xe2, 0x05, 0x0e, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x18, 0x03, 0x20, 0x02, 0x28, 0x07,
        ],
    );
    assert_golden(
        "full",
        golden_full_payload(),
        &[
            0xea, 0x05, 0x28, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x30, 0x01, 0x38, 0x01, 0x42,
            0x10, 0x08, 0x01, 0x10, 0x02, 0x1a, 0x0a, 0x08, 0x01, 0x12, 0x06, 0x0a, 0x02, 0x68, 0x69, 0x10, 0x01, 0x4a,
            0x04, 0x0a, 0x02, 0x6f, 0x6b, 0x50, 0x07,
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
            stream_epoch: 7,
            agent_sent_files: None,
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
            queued_previews: Vec::new(),
            prompt_suggestion: String::new(),
        }),
        &[
            0xf2, 0x05, 0x11, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x28, 0x02, 0x32, 0x01, 0x01,
            0x48, 0x07,
        ],
    );
    assert_golden(
        "fallback",
        EnvelopePayload::ConversationFallback(ConversationFallback {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::AlternateScreen as i32,
            stream_epoch: 7,
            approval_open: false,
            start_page: false,
        }),
        &[
            0xfa, 0x05, 0x0c, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x02, 0x28, 0x07,
        ],
    );
}

#[test]
fn conversation_agent_sent_files_match_golden_bytes() {
    let EnvelopePayload::ConversationFull(mut full) = golden_full_payload() else {
        unreachable!()
    };
    full.agent_sent_files = vec!["out/a.png".into()];
    assert_golden(
        "full_with_agent_sent_files",
        EnvelopePayload::ConversationFull(full),
        &[
            0xea, 0x05, 0x33, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x30, 0x01, 0x38, 0x01, 0x42,
            0x10, 0x08, 0x01, 0x10, 0x02, 0x1a, 0x0a, 0x08, 0x01, 0x12, 0x06, 0x0a, 0x02, 0x68, 0x69, 0x10, 0x01, 0x4a,
            0x04, 0x0a, 0x02, 0x6f, 0x6b, 0x50, 0x07, 0x5a, 0x09, 0x6f, 0x75, 0x74, 0x2f, 0x61, 0x2e, 0x70, 0x6e, 0x67,
        ],
    );
    assert_golden(
        "delta_with_agent_sent_files",
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: vec![1],
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 7,
            agent_sent_files: Some(ConversationAgentSentFiles {
                files: vec!["out/a.png".into()],
            }),
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
            queued_previews: Vec::new(),
            prompt_suggestion: String::new(),
        }),
        &[
            0xf2, 0x05, 0x1e, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x28, 0x02, 0x32, 0x01, 0x01,
            0x48, 0x07, 0x52, 0x0b, 0x0a, 0x09, 0x6f, 0x75, 0x74, 0x2f, 0x61, 0x2e, 0x70, 0x6e, 0x67,
        ],
    );
    assert_golden(
        "delta_clear_agent_sent_files",
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: vec![1],
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 7,
            agent_sent_files: Some(ConversationAgentSentFiles { files: Vec::new() }),
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
            queued_previews: Vec::new(),
            prompt_suggestion: String::new(),
        }),
        &[
            0xf2, 0x05, 0x13, 0x0a, 0x02, 0x6e, 0x31, 0x12, 0x02, 0x70, 0x31, 0x20, 0x01, 0x28, 0x02, 0x32, 0x01, 0x01,
            0x48, 0x07, 0x52, 0x00,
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
        ..ConversationDocument::default()
    };

    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 4, 42, &doc).expect("chunked full");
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
    let base_doc = ConversationDocument {
        revision: 2,
        ..doc.clone()
    };
    let delta_opt = conversation_delta_from_diff("node-home", "panel-1", 4, 42, &base_doc, &doc, &big_delta)
        .expect("should not error");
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
    let mut m = base_full();
    m.stream_epoch = 0;
    assert_invalid(EnvelopePayload::ConversationFull(m), "full stream_epoch 0");

    let mk_delta = |base_revision, revision, stream_epoch, removed_block_ids| {
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            base_revision,
            revision,
            removed_block_ids,
            stream_epoch,
            ..ConversationDelta::default()
        })
    };
    assert_invalid(mk_delta(1, 2, 0, Vec::new()), "delta stream_epoch 0");
    assert_invalid(mk_delta(0, 1, 7, Vec::new()), "delta base_revision 0");
    assert_invalid(mk_delta(5, 5, 7, Vec::new()), "delta revision <= base_revision");
    assert_invalid(mk_delta(1, 2, 7, vec![7, 7]), "delta duplicate removed_block_ids");
    assert_invalid(
        EnvelopePayload::ConversationFallback(ConversationFallback {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::Unspecified as i32,
            stream_epoch: 0,
            approval_open: false,
            start_page: false,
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
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 0, 42, &doc).expect("chunks");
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
        capabilities: vec![
            CAPABILITY_CONVERSATION_V1.into(),
            CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        ],
        known_store_id: String::new(),
        ..Default::default()
    };
    assert_eq!(
        roundtrip(EnvelopePayload::Hello(hello.clone())).payload,
        Some(EnvelopePayload::Hello(hello))
    );

    let welcome = Welcome {
        protocol_version: PROTOCOL_VERSION,
        store_id: "store-1".into(),
        role: DeviceRole::Full as i32,
        capabilities: vec![
            CAPABILITY_CONVERSATION_V1.into(),
            CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        ],
        server_time_ms: 1_000,
        acked_input_seq: 0,
    };
    assert_eq!(
        roundtrip(EnvelopePayload::Welcome(welcome.clone())).payload,
        Some(EnvelopePayload::Welcome(welcome))
    );

    // Single decision function requires local enablement AND both hub tokens.
    let none: &[&str] = &["line_log_v2"];
    let v1_only: &[&str] = &[CAPABILITY_CONVERSATION_V1];
    let epoch_only: &[&str] = &[CAPABILITY_CONVERSATION_EPOCH_V1];
    let both: &[&str] = &[CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1];
    assert!(!has_conversation_epoch_capabilities(none));
    assert!(!has_conversation_epoch_capabilities(v1_only));
    assert!(!has_conversation_epoch_capabilities(epoch_only));
    assert!(has_conversation_epoch_capabilities(both));
    for caps in [none, v1_only, epoch_only, both] {
        assert!(!conversation_usable_on_connection(false, caps));
    }
    assert!(!conversation_usable_on_connection(true, none));
    assert!(!conversation_usable_on_connection(true, v1_only));
    assert!(!conversation_usable_on_connection(true, epoch_only));
    assert!(conversation_usable_on_connection(true, both));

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
        ..ConversationDocument::default()
    }
}

fn best_interleaved_pack_durations(
    small_doc: &ConversationDocument,
    small_repeats: usize,
    full_doc: &ConversationDocument,
    full_repeats: usize,
    samples: usize,
) -> (Duration, Duration, Vec<ConversationFull>) {
    // Warm up allocator and caches before sampling.
    let _ = conversation_full_chunks_from_document("node-home", "panel-1", 7, 42, small_doc).expect("warm small");
    let mut last_chunks =
        conversation_full_chunks_from_document("node-home", "panel-1", 7, 42, full_doc).expect("warm full");

    // Time equal-work windows large enough (~15ms+ CPU time) that a single OS scheduler
    // preemption quantum cannot dominate either measurement.
    let mut small_batch_best = Duration::MAX;
    let mut full_batch_best = Duration::MAX;
    for _ in 0..samples {
        let s_start = Instant::now();
        for _ in 0..(small_repeats * full_repeats) {
            let _ =
                conversation_full_chunks_from_document("node-home", "panel-1", 7, 42, small_doc).expect("pack small");
        }
        small_batch_best = small_batch_best.min(s_start.elapsed());

        let f_start = Instant::now();
        for _ in 0..full_repeats {
            last_chunks =
                conversation_full_chunks_from_document("node-home", "panel-1", 7, 42, full_doc).expect("pack full");
        }
        full_batch_best = full_batch_best.min(f_start.elapsed());
    }
    (small_batch_best, full_batch_best, last_chunks)
}

#[test]
fn conversation_full_packs_max_blocks_in_linear_time() {
    let scale = 32usize;
    let full_repeats = 16usize;
    let small_count = DocumentLimits::MAX_BLOCKS / scale;
    let full_count = DocumentLimits::MAX_BLOCKS;
    let small_doc = small_paragraph_doc(small_count);
    let full_doc = small_paragraph_doc(full_count);

    let (small_batch_best, full_batch_best, full_chunks) =
        best_interleaved_pack_durations(&small_doc, scale, &full_doc, full_repeats, 5);

    assert!(full_chunks.iter().all(|chunk| chunk.encoded_len() <= SMALL_CHUNK_BYTES));

    let mut reassembler = ConversationFullReassembler::new();
    let mut rebuilt = None;
    for chunk in full_chunks {
        rebuilt = reassembler.push(chunk).expect("reassemble MAX_BLOCKS");
    }
    assert_eq!(rebuilt, Some(full_doc));
    assert!(reassembler.is_empty());

    // Equal total blocks: (16 * 32) x pack(128) vs 16 x pack(4096).
    // O(n) gives ~1x; O(n^2) gives ~32x. A 10x ceiling gives 10x headroom over linear while
    // catching quadratic blow-ups with >3x margin even under heavy CPU contention.
    let small_batch_ns = small_batch_best.as_nanos().max(1);
    let full_ns = full_batch_best.as_nanos();
    assert!(
        full_ns < small_batch_ns * 10,
        "expected linear packing ratio < 10x for {full_repeats}x{full_count} vs {}x{small_count}, got batch={small_batch_best:?}, full={full_batch_best:?}",
        full_repeats * scale
    );
}

/// The size of a chunk when the document does not need more than the permitted number of them.
const SMALL_CHUNK_BYTES: usize = 32 * 1024;

fn paragraph_doc(block_lens: impl IntoIterator<Item = usize>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks: block_lens
            .into_iter()
            .zip(1u64..)
            .map(|(len, id)| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&"d".repeat(len))])]),
            })
            .collect(),
        status: Some(StatusLine { text: "Ready".into() }),
        revision: 3,
        ..ConversationDocument::default()
    }
}

#[test]
fn conversation_full_uses_small_chunks_until_the_chunk_limit() {
    let max_chunks = MAX_CONVERSATION_FULL_CHUNKS as usize;
    // Bytes in each block, the number of blocks, and the largest chunk that is permitted.
    for (block_len, blocks, largest) in [
        (1_000, 10, SMALL_CHUNK_BYTES),
        (1_000, 400, SMALL_CHUNK_BYTES),
        (1_000, 2_000, 2_100_000 / max_chunks * 5 / 4),
        (20_000, 150, 3_100_000 / max_chunks * 5 / 4),
        (260_000, 31, MAX_CONVERSATION_MESSAGE_BYTES),
    ] {
        let doc = paragraph_doc(std::iter::repeat_n(block_len, blocks));
        let chunks = conversation_full_chunks_from_document("n1", "p1", 1, 7, &doc).expect("fits");
        assert!(
            chunks.len() <= max_chunks,
            "{blocks} blocks of {block_len}: {} chunks",
            chunks.len()
        );
        let longest = chunks.iter().map(prost::Message::encoded_len).max().expect("a chunk");
        assert!(
            longest <= largest,
            "{blocks} blocks of {block_len}: a chunk of {longest} bytes"
        );

        let mut reassembler = ConversationFullReassembler::new();
        let mut rebuilt = None;
        for chunk in chunks {
            assert!(rebuilt.is_none());
            rebuilt = reassembler.push(chunk).expect("in order");
        }
        assert_eq!(rebuilt, Some(doc));
    }
}

#[test]
fn conversation_full_gives_a_large_block_a_chunk_of_its_own() {
    let doc = paragraph_doc([1_000, 100_000, 1_000, 1_000]);
    let chunks = conversation_full_chunks_from_document("n1", "p1", 1, 7, &doc).expect("fits");
    let blocks: Vec<usize> = chunks.iter().map(|chunk| chunk.blocks.len()).collect();
    assert_eq!(blocks, [1, 1, 2]);
}

fn assert_queue_spills_to_tail(mut pending: ConversationDocument) {
    pending.queued_previews = vec!["same".to_owned(), "same".to_owned()];
    let chunks = conversation_full_chunks_from_document("n1", "p1", 1, 7, &pending).expect("queue spill");
    assert_eq!(chunks.len(), 2);
    assert!(chunks[0].queued_previews.is_empty());
    assert!(chunks[1].blocks.is_empty());
    assert_eq!(chunks[1].queued_previews, pending.queued_previews);
    assert!(
        chunks
            .iter()
            .all(|chunk| chunk.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES)
    );
    let mut reassembler = ConversationFullReassembler::new();
    assert!(reassembler.push(chunks[0].clone()).expect("content").is_none());
    assert_eq!(reassembler.push(chunks[1].clone()).expect("tail"), Some(pending));
}

#[test]
fn conversation_full_chunk_boundaries_exact_at_size_limit() {
    // 1) One block that lands on the exact MAX_CONVERSATION_MESSAGE_BYTES boundary together with
    // the status. Keep every inline text <= DocumentLimits::MAX_TEXT_BYTES (262_144).
    let make_status_doc = |last_len: usize| ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![plain_inline(&"a".repeat(200_000))]),
                Node::Paragraph(vec![plain_inline(&"c".repeat(120_000))]),
                Node::Paragraph(vec![plain_inline(&"b".repeat(last_len))]),
            ]),
        }],
        status: Some(StatusLine {
            text: "Boundary".into(),
        }),
        revision: 5,
        ..ConversationDocument::default()
    };

    // Base length >= 16_384 keeps protobuf length varints at a fixed 3 bytes when adjusting.
    let probe_len = 150_000usize;
    let probe_doc = make_status_doc(probe_len);
    let probe_chunks = conversation_full_chunks_from_document("n1", "p1", 1, 7, &probe_doc).expect("probe fits");
    assert_eq!(probe_chunks.len(), 1);
    let slack = MAX_CONVERSATION_MESSAGE_BYTES - probe_chunks[0].encoded_len();
    let exact_len = probe_len + slack;

    let exact_doc = make_status_doc(exact_len);
    let exact_chunks = conversation_full_chunks_from_document("n1", "p1", 1, 7, &exact_doc).expect("exact fit");
    assert_eq!(exact_chunks.len(), 1, "exact-fit document must stay in 1 chunk");
    assert_eq!(exact_chunks[0].encoded_len(), MAX_CONVERSATION_MESSAGE_BYTES);

    assert_queue_spills_to_tail(exact_doc);

    // 2) Single block that exactly fits vs 1 byte larger than a chunk.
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
        revision: 6,
        ..ConversationDocument::default()
    };
    let solo_probe =
        conversation_full_chunks_from_document("n1", "p1", 1, 7, &make_solo_block_doc(100_000)).expect("solo probe");
    assert_eq!(solo_probe.len(), 1);
    let solo_exact_len = 100_000 + (MAX_CONVERSATION_MESSAGE_BYTES - solo_probe[0].encoded_len());
    let solo_exact = conversation_full_chunks_from_document("n1", "p1", 1, 7, &make_solo_block_doc(solo_exact_len))
        .expect("solo exact fit");
    assert_eq!(solo_exact.len(), 1);
    assert_eq!(solo_exact[0].encoded_len(), MAX_CONVERSATION_MESSAGE_BYTES);

    let solo_too_big =
        conversation_full_chunks_from_document("n1", "p1", 1, 7, &make_solo_block_doc(solo_exact_len + 1));
    assert_eq!(
        solo_too_big,
        Err(ProtocolValidationError::FieldTooLong(
            "conversation_full",
            MAX_CONVERSATION_MESSAGE_BYTES
        ))
    );

    // 3) Document needing MAX_CONVERSATION_FULL_CHUNKS + 1 chunks is rejected.
    let large_blocks: Vec<Block> = (1..=(u64::from(MAX_CONVERSATION_FULL_CHUNKS) * 2 + 1))
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&"m".repeat(260_000))])]),
        })
        .collect();
    let too_many_chunks_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: large_blocks,
        revision: 7,
        ..ConversationDocument::default()
    };
    assert!(matches!(
        conversation_full_chunks_from_document("n1", "p1", 1, 7, &too_many_chunks_doc),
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

    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 42, 7, &doc).expect("pack");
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
        blocks: (1..=3u64)
            .map(|id| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&pad)])]),
            })
            .collect(),
        status: Some(StatusLine { text: "Done".into() }),
        revision: 9,
        ..ConversationDocument::default()
    };
    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 3, 7, &doc).expect("pack");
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

    // Mismatched stream_epoch refused without growing memory.
    let mut bad_epoch = chunks[1].clone();
    bad_epoch.stream_epoch += 1;
    assert_eq!(
        r.push(bad_epoch),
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
        stream_epoch: 7,
        agent_sent_files: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
        queued_previews: Vec::new(),
        prompt_suggestion: String::new(),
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
        stream_epoch: 7,
        agent_sent_files: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
        queued_previews: Vec::new(),
        prompt_suggestion: String::new(),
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

#[test]
fn conversation_agent_sent_files_roundtrip_and_chunk_spill() {
    // Multi-chunk full document carries agent_sent_files on the final chunk and reassembles identically.
    let chunk_text = "x".repeat(120_000);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (1..=6u64)
            .map(|id| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&chunk_text)])]),
            })
            .collect(),
        status: Some(StatusLine { text: "Done".into() }),
        revision: 4,
        agent_sent_files: vec![
            AssetRef::new("/home/demo/out/chart.png"),
            AssetRef::new("~/work/out/report.webp"),
        ],
        ..ConversationDocument::default()
    };
    let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 9, &doc).expect("pack");
    assert!(chunks.len() >= 2);
    for (idx, chunk) in chunks.iter().enumerate() {
        if idx + 1 == chunks.len() {
            assert_eq!(chunk.agent_sent_files.len(), 2);
        } else {
            assert!(chunk.agent_sent_files.is_empty());
        }
    }
    let mut reassembler = ConversationFullReassembler::new();
    let mut completed = None;
    for chunk in chunks {
        completed = reassembler.push(chunk).expect("push");
    }
    assert_eq!(completed.as_ref(), Some(&doc));

    // Full document where agent_sent_files does not fit alongside the last block chunk spills to a trailing chunk.
    let max_sent: Vec<AssetRef> = (0..DocumentLimits::MAX_EMBEDS_PER_DOCUMENT)
        .map(|i| AssetRef::new(format!("/home/demo/out/{:04}-{}.png", i, "p".repeat(480))))
        .collect();
    let big_block_text = "b".repeat(250_000);
    let spill_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&big_block_text)])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&big_block_text)])]),
            },
        ],
        status: Some(StatusLine { text: "Ready".into() }),
        revision: 8,
        agent_sent_files: max_sent,
        ..ConversationDocument::default()
    };
    let spill_chunks = conversation_full_chunks_from_document("n1", "p1", 0, 9, &spill_doc).expect("spill pack");
    assert!(spill_chunks.len() >= 2);
    let mut spill_reassembler = ConversationFullReassembler::new();
    let mut spill_done = None;
    for chunk in spill_chunks {
        spill_done = spill_reassembler.push(chunk).expect("spill push");
    }
    assert_eq!(spill_done.as_ref(), Some(&spill_doc));
}

#[test]
fn conversation_agent_sent_files_limits_and_sanitization() {
    let delta_with_files = |files: Vec<String>| {
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 7,
            agent_sent_files: Some(ConversationAgentSentFiles { files }),
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
            queued_previews: Vec::new(),
            prompt_suggestion: String::new(),
        })
    };

    // 1. Non-final chunk carrying agent_sent_files is rejected.
    let mut non_final = base_full();
    non_final.chunk_count = 2;
    non_final.chunk_index = 0;
    non_final.agent_sent_files = vec!["out/a.png".into()];
    assert_invalid(
        EnvelopePayload::ConversationFull(non_final),
        "non-final full chunk with agent_sent_files",
    );

    // 2. Count limit (MAX_EMBEDS_PER_DOCUMENT + 1) rejected on both full and delta.
    let too_many: Vec<String> = (0..=DocumentLimits::MAX_EMBEDS_PER_DOCUMENT)
        .map(|i| format!("out/f-{i}.png"))
        .collect();
    let mut over_full = base_full();
    over_full.agent_sent_files = too_many.clone();
    assert_invalid(
        EnvelopePayload::ConversationFull(over_full),
        "full agent_sent_files over max count",
    );
    assert_invalid(delta_with_files(too_many), "delta agent_sent_files over max count");

    // 3. Length limit (MAX_ASSET_REF_BYTES + 1) rejected on both full and delta.
    let too_long = "a".repeat(DocumentLimits::MAX_ASSET_REF_BYTES + 1);
    let mut long_full = base_full();
    long_full.agent_sent_files = vec![too_long.clone()];
    assert_invalid(
        EnvelopePayload::ConversationFull(long_full),
        "full agent_sent_file over max bytes",
    );
    assert_invalid(delta_with_files(vec![too_long]), "delta agent_sent_file over max bytes");

    // 4. Empty, control, bidi, line-separator, invisible, URL, and UNC entries rejected on both full and delta.
    for bad in [
        "",
        "out/a\0.png",
        "out/a\n.png",
        "out/a\u{202E}gnp.exe",
        "out/a\u{2028}.png",
        "out/a\u{200B}.png",
        "out/a\u{FEFF}.png",
        "https://example.com/a.png",
        "file:///etc/passwd",
        "//server/share/a.png",
    ] {
        let mut bad_full = base_full();
        bad_full.agent_sent_files = vec![bad.into()];
        assert_invalid(
            EnvelopePayload::ConversationFull(bad_full),
            &format!("full bad agent_sent_file {bad:?}"),
        );
        assert_invalid(
            delta_with_files(vec![bad.into()]),
            &format!("delta bad agent_sent_file {bad:?}"),
        );
    }
}

#[test]
fn conversation_wire_refuses_document_with_active_permission_prompt() {
    use horizon_conversation::{PermissionPrompt, PermissionPromptKind, PermissionPromptOption, changed_blocks};

    let prompt = PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Do you want to proceed?".into(),
        target: Some("Bash command".into()),
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: vec![PermissionPromptOption {
            key: "1".into(),
            label: "Yes".into(),
            send_bytes: b"1".to_vec(),
            is_default: true,
        }],
        default_option: Some(0),
    };

    let clean_doc = rich_document();
    let mut prompt_doc = clean_doc.clone();
    prompt_doc.revision = clean_doc.revision + 1;
    prompt_doc.permission_prompt = Some(prompt);

    assert_eq!(
        conversation_full_chunks_from_document("node-home", "panel-1", 0, 42, &prompt_doc),
        Err(ProtocolValidationError::InvalidPayload(
            "conversation_full.permission_prompt"
        ))
    );

    let diff = changed_blocks(&clean_doc, &prompt_doc);
    assert_eq!(
        conversation_delta_from_diff("node-home", "panel-1", 0, 42, &clean_doc, &prompt_doc, &diff),
        Err(ProtocolValidationError::InvalidPayload(
            "conversation_delta.permission_prompt"
        ))
    );

    let mut resumed_doc = clean_doc;
    resumed_doc.revision = prompt_doc.revision + 1;
    let close_diff = changed_blocks(&prompt_doc, &resumed_doc);
    assert_eq!(
        conversation_delta_from_diff("node-home", "panel-1", 0, 42, &prompt_doc, &resumed_doc, &close_diff),
        Err(ProtocolValidationError::InvalidPayload(
            "conversation_delta.permission_prompt"
        ))
    );
}

#[test]
fn older_away_client_decodes_conversation_full_and_delta_with_history_extent_fields() {
    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyConversationFull {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(uint64, tag = "3")]
        subscriber_id: u64,
        #[prost(uint64, tag = "4")]
        revision: u64,
        #[prost(uint32, tag = "5")]
        chunk_index: u32,
        #[prost(uint32, tag = "6")]
        chunk_count: u32,
        #[prost(bool, tag = "7")]
        has_conversation_form: bool,
        #[prost(message, repeated, tag = "8")]
        blocks: Vec<ConversationBlock>,
        #[prost(message, optional, tag = "9")]
        status: Option<ConversationStatusLine>,
        #[prost(uint64, tag = "10")]
        stream_epoch: u64,
        #[prost(string, repeated, tag = "11")]
        agent_sent_files: Vec<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyConversationDelta {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(uint64, tag = "3")]
        subscriber_id: u64,
        #[prost(uint64, tag = "4")]
        base_revision: u64,
        #[prost(uint64, tag = "5")]
        revision: u64,
        #[prost(uint64, repeated, tag = "6")]
        removed_block_ids: Vec<u64>,
        #[prost(message, repeated, tag = "7")]
        upsert_blocks: Vec<ConversationBlock>,
        #[prost(message, optional, tag = "8")]
        status: Option<ConversationStatusLine>,
        #[prost(uint64, tag = "9")]
        stream_epoch: u64,
        #[prost(message, optional, tag = "10")]
        agent_sent_files: Option<horizon_sync_protocol::ConversationAgentSentFiles>,
    }

    let mut full = base_full();
    full.has_more_above = true;
    full.unloaded_older_rows = 2_400;
    full.loaded_history_rows = 512;
    full.queued_previews = vec!["keep this short".into()];
    full.prompt_suggestion = "Check the afternoon tide log".into();
    let full_bytes = full.encode_to_vec();
    let legacy_full = LegacyConversationFull::decode(full_bytes.as_slice()).expect("legacy full decode");
    assert_eq!(legacy_full.node_id, full.node_id);
    assert_eq!(legacy_full.panel_id, full.panel_id);
    assert_eq!(legacy_full.revision, full.revision);
    assert_eq!(legacy_full.stream_epoch, full.stream_epoch);
    assert_eq!(legacy_full.blocks.len(), full.blocks.len());

    let delta = ConversationDelta {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 0,
        base_revision: 1,
        revision: 2,
        removed_block_ids: vec![1],
        upsert_blocks: vec![],
        status: Some(ConversationStatusLine { text: "Working".into() }),
        stream_epoch: 42,
        agent_sent_files: None,
        has_more_above: true,
        unloaded_older_rows: 1_888,
        loaded_history_rows: 512,
        queued_previews: vec!["keep this short".into()],
        prompt_suggestion: "Check the afternoon tide log".into(),
    };
    let delta_bytes = delta.encode_to_vec();
    let legacy_delta = LegacyConversationDelta::decode(delta_bytes.as_slice()).expect("legacy delta decode");
    assert_eq!(legacy_delta.node_id, delta.node_id);
    assert_eq!(legacy_delta.panel_id, delta.panel_id);
    assert_eq!(legacy_delta.base_revision, delta.base_revision);
    assert_eq!(legacy_delta.revision, delta.revision);
    assert_eq!(legacy_delta.removed_block_ids, delta.removed_block_ids);
    assert_eq!(legacy_delta.stream_epoch, delta.stream_epoch);
    assert_eq!(legacy_delta.status, delta.status);

    // Absent fields 16/15 from an older home decode to empty prompt_suggestion on a newer peer.
    let decoded_legacy_full = ConversationFull::decode(legacy_full.encode_to_vec().as_slice()).expect("decode legacy");
    assert!(decoded_legacy_full.prompt_suggestion.is_empty());
    let decoded_legacy_delta =
        ConversationDelta::decode(legacy_delta.encode_to_vec().as_slice()).expect("decode legacy delta");
    assert!(decoded_legacy_delta.prompt_suggestion.is_empty());
}

#[test]
fn prompt_suggestion_validates_chunks_deltas_limits_and_backward_compatibility() {
    // 1. Multi-chunk full carries prompt_suggestion on the final chunk only.
    let chunk_text = "x".repeat(120_000);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (1..=6u64)
            .map(|id| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&chunk_text)])]),
            })
            .collect(),
        status: None,
        revision: 3,
        ..ConversationDocument::default()
    };
    let suggestion = "Check the afternoon tide log";
    let chunks = conversation_full_chunks_with_prompt_suggestion("n1", "p1", 0, 7, &doc, &no_runs(), Some(suggestion))
        .expect("pack");
    assert!(chunks.len() >= 2);
    for (idx, chunk) in chunks.iter().enumerate() {
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationFull(chunk.clone())),
        };
        let decoded = decode_and_sanitize_envelope(&encode_envelope(&env).expect("encode")).expect("valid chunk");
        assert_eq!(decoded, env);
        if idx + 1 == chunks.len() {
            assert_eq!(chunk.prompt_suggestion, suggestion);
        } else {
            assert!(chunk.prompt_suggestion.is_empty());
        }
    }

    // 2. Non-final full chunk carrying a non-empty prompt_suggestion is rejected.
    let mut non_final = base_full();
    non_final.chunk_count = 2;
    non_final.chunk_index = 0;
    non_final.prompt_suggestion = suggestion.into();
    assert_invalid(
        EnvelopePayload::ConversationFull(non_final),
        "non-final full chunk with prompt_suggestion",
    );

    // 3. Delta set, replace, and clear roundtrip cleanly.
    let base = ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        ..ConversationDocument::default()
    };
    let next = ConversationDocument {
        revision: 2,
        ..base.clone()
    };
    for text in [Some(suggestion), Some("Inspect harbour logs"), None] {
        let delta = conversation_delta_with_prompt_suggestion(
            "n1",
            "p1",
            0,
            7,
            &base,
            &next,
            &BlockDelta::default(),
            &no_runs(),
            text,
        )
        .expect("valid delta")
        .expect("fits");
        assert_eq!(delta.prompt_suggestion, text.unwrap_or(""));
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationDelta(delta.clone())),
        };
        assert_eq!(
            decode_and_sanitize_envelope(&encode_envelope(&env).expect("encode")).expect("decode"),
            env
        );
    }

    // 4. Exact byte limit (MAX_PROMPT_SUGGESTION_BYTES) is accepted.
    let at_limit = "a".repeat(MAX_PROMPT_SUGGESTION_BYTES);
    let ok_full = conversation_full_chunks_with_prompt_suggestion("n1", "p1", 0, 7, &base, &no_runs(), Some(&at_limit))
        .expect("at-limit full");
    assert_eq!(ok_full[0].prompt_suggestion, at_limit);
    let ok_delta = conversation_delta_with_prompt_suggestion(
        "n1",
        "p1",
        0,
        7,
        &base,
        &next,
        &BlockDelta::default(),
        &no_runs(),
        Some(&at_limit),
    )
    .expect("at-limit delta")
    .expect("fits");
    assert_eq!(ok_delta.prompt_suggestion, at_limit);

    // 5. Oversized, whitespace-only, C0/DEL/C1 control, and deceptive display chars are rejected.
    assert_invalid_prompt_suggestions(&base, &next, &ok_delta);
}

fn assert_invalid_prompt_suggestions(
    base: &ConversationDocument,
    next: &ConversationDocument,
    ok_delta: &ConversationDelta,
) {
    let over_limit = "a".repeat(MAX_PROMPT_SUGGESTION_BYTES + 1);
    for bad in [
        over_limit.as_str(),
        "   ",
        "line1\nline2",
        "tab\there",
        "cr\rhere",
        "nul\0here",
        "esc\x1b[31mred",
        "del\x7fchar",
        "c1\u{0085}nel",
        "c1\u{009b}csi",
        "bidi\u{202e}spoof",
        "zwsp\u{200b}hidden",
        "bom\u{feff}hidden",
    ] {
        assert!(
            conversation_full_chunks_with_prompt_suggestion("n1", "p1", 0, 7, base, &no_runs(), Some(bad)).is_err(),
            "full encoder must reject {bad:?}"
        );
        assert!(
            conversation_delta_with_prompt_suggestion(
                "n1",
                "p1",
                0,
                7,
                base,
                next,
                &BlockDelta::default(),
                &no_runs(),
                Some(bad)
            )
            .is_err(),
            "delta encoder must reject {bad:?}"
        );
        assert_invalid(
            EnvelopePayload::ConversationFull(ConversationFull {
                prompt_suggestion: bad.to_owned(),
                ..base_full()
            }),
            "invalid full prompt_suggestion",
        );
        assert_invalid(
            EnvelopePayload::ConversationDelta(ConversationDelta {
                prompt_suggestion: bad.to_owned(),
                ..ok_delta.clone()
            }),
            "invalid delta prompt_suggestion",
        );
    }
}

#[test]
fn conversation_history_envelope_roundtrip_and_rejects_malformed_or_out_of_order_chunks() {
    use horizon_sync_protocol::{
        CONVERSATION_HISTORY_MAX_ROWS, ConversationHistoryOutcome, ConversationHistoryPageReassembler,
        ConversationHistoryRequest, SyncEnvelope, conversation_history_error_page,
        conversation_history_page_chunks_from_blocks,
    };

    let req = ConversationHistoryRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 9,
        request_id: 7,
        stream_epoch: 42,
        before_line: 3_000,
    };
    let req_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationHistoryRequest(req.clone())),
    })
    .expect("encode request");
    let decoded_req = decode_and_sanitize_envelope(&req_bytes).expect("request roundtrip");
    assert_eq!(
        decoded_req.payload,
        Some(EnvelopePayload::ConversationHistoryRequest(req))
    );

    let blocks = vec![
        Block {
            id: BlockId::new(100),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: "Older line 100".into(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        },
        Block {
            id: BlockId::new(120),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: "Older line 120".into(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        },
    ];
    let chunks = conversation_history_page_chunks_from_blocks(
        "node-1",
        "panel-1",
        9,
        7,
        42,
        3_000,
        &blocks,
        true,
        CONVERSATION_HISTORY_MAX_ROWS + 50,
        512,
    )
    .expect("chunks");
    assert_eq!(chunks.len(), 1);
    let page_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationHistoryPage(chunks[0].clone())),
    })
    .expect("encode page");
    let decoded_page = decode_and_sanitize_envelope(&page_bytes).expect("page roundtrip");
    let Some(EnvelopePayload::ConversationHistoryPage(page)) = decoded_page.payload else {
        panic!("expected ConversationHistoryPage");
    };
    assert_eq!(page.unloaded_older_rows, CONVERSATION_HISTORY_MAX_ROWS);

    let mut reassembler = ConversationHistoryPageReassembler::new();
    let mut bad_before = page.clone();
    bad_before.before_line = 120;
    assert!(reassembler.push(bad_before).is_err());

    let mut out_of_order = page.clone();
    out_of_order.chunk_count = 2;
    out_of_order.chunk_index = 1;
    assert!(reassembler.push(out_of_order).is_err());

    let mut err_with_blocks = conversation_history_error_page(
        "node-1",
        "panel-1",
        9,
        8,
        42,
        100,
        ConversationHistoryOutcome::NoMoreHistory,
    );
    err_with_blocks.blocks = page.blocks.clone();
    assert!(reassembler.push(err_with_blocks).is_err());

    let ok = reassembler.push(page).expect("valid after errors").expect("complete");
    assert_eq!(ok.blocks, blocks);
    assert_eq!(ok.outcome, ConversationHistoryOutcome::Ok);
}

fn wire_embed_block(id: u64, embed_count: usize) -> ConversationBlock {
    ConversationBlock {
        id,
        kind: ConversationBlockKind::Agent as i32,
        nodes: (0..embed_count)
            .map(|_| ConversationNode {
                kind: ConversationNodeKind::Embed as i32,
                embed: Some(ConversationEmbed {
                    is_image: true,
                    other_kind: String::new(),
                    asset: "out/a.png".into(),
                    width: 10,
                    height: 10,
                    fallback: "a".into(),
                }),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn model_embed_block(id: u64, embed_count: usize) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(
            (0..embed_count)
                .map(|_| {
                    Node::Embed(Embed {
                        kind: EmbedKind::Image,
                        asset: AssetRef::new("out/a.png"),
                        width: 10,
                        height: 10,
                        fallback: "a".into(),
                    })
                })
                .collect(),
        ),
    }
}

fn history_ok_chunk(
    chunk_index: u32,
    chunk_count: u32,
    before_line: u64,
    blocks: Vec<ConversationBlock>,
) -> horizon_sync_protocol::ConversationHistoryPage {
    horizon_sync_protocol::ConversationHistoryPage {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 9,
        request_id: 7,
        stream_epoch: 42,
        before_line,
        outcome: horizon_sync_protocol::ConversationHistoryOutcome::Ok as i32,
        chunk_index,
        chunk_count,
        blocks,
        has_more_above: true,
        unloaded_older_rows: 100,
        page_rows: 50,
    }
}

fn assert_history_reassembler_clean(reassembler: &horizon_sync_protocol::ConversationHistoryPageReassembler) {
    assert!(reassembler.is_empty());
    assert_eq!(reassembler.buffered_chunks(), 0);
    assert_eq!(reassembler.buffered_bytes(), 0);
    assert_eq!(reassembler.buffered_blocks(), 0);
    assert_eq!(reassembler.buffered_embeds(), 0);
}

#[test]
fn conversation_history_page_reassembler_rejects_multi_chunk_embed_overflow_and_clears_state() {
    use horizon_sync_protocol::{ConversationHistoryPageReassembler, conversation_history_page_chunks_from_blocks};

    // 32 blocks x 16 embeds = 512 embeds in chunk 0 (at per-chunk limit),
    // plus 1 block x 1 embed in chunk 1 = 513 embeds across the whole page.
    let blocks_per_full_embed_chunk = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT / DocumentLimits::MAX_EMBEDS_PER_BLOCK;
    assert_eq!(
        blocks_per_full_embed_chunk * DocumentLimits::MAX_EMBEDS_PER_BLOCK,
        DocumentLimits::MAX_EMBEDS_PER_DOCUMENT
    );
    let c0_blocks: Vec<ConversationBlock> = (1..=blocks_per_full_embed_chunk as u64)
        .map(|id| wire_embed_block(id, DocumentLimits::MAX_EMBEDS_PER_BLOCK))
        .collect();
    let c1_blocks = vec![wire_embed_block(blocks_per_full_embed_chunk as u64 + 1, 1)];
    let before_line = blocks_per_full_embed_chunk as u64 + 100;

    let c0 = history_ok_chunk(0, 2, before_line, c0_blocks);
    let c1 = history_ok_chunk(1, 2, before_line, c1_blocks);

    let mut reassembler = ConversationHistoryPageReassembler::new();
    assert!(reassembler.push(c0).expect("chunk 0 fits per-chunk limit").is_none());
    assert!(!reassembler.is_empty());
    assert_eq!(reassembler.buffered_chunks(), 1);
    assert_eq!(reassembler.buffered_embeds(), DocumentLimits::MAX_EMBEDS_PER_DOCUMENT);

    assert_eq!(
        reassembler.push(c1),
        Err(ProtocolValidationError::CountExceeded(
            "conversation_history_page.embeds",
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT + 1,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        ))
    );
    assert_history_reassembler_clean(&reassembler);

    // Encoder also refuses a whole page that exceeds MAX_EMBEDS_PER_DOCUMENT.
    let mut over_embed_model_blocks: Vec<Block> = (1..=blocks_per_full_embed_chunk as u64)
        .map(|id| model_embed_block(id, DocumentLimits::MAX_EMBEDS_PER_BLOCK))
        .collect();
    over_embed_model_blocks.push(model_embed_block(blocks_per_full_embed_chunk as u64 + 1, 1));
    assert_eq!(
        conversation_history_page_chunks_from_blocks(
            "node-1",
            "panel-1",
            9,
            7,
            42,
            before_line,
            &over_embed_model_blocks,
            true,
            100,
            50,
        ),
        Err(ProtocolValidationError::CountExceeded(
            "conversation_history_page.embeds",
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT + 1,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        ))
    );

    // Same shared budget rejects multi-chunk embed overflow in ConversationFullReassembler too.
    let mut full_reassembler = ConversationFullReassembler::new();
    let mut f0 = base_full();
    f0.chunk_count = 2;
    f0.chunk_index = 0;
    f0.blocks = (1..=blocks_per_full_embed_chunk as u64)
        .map(|id| wire_embed_block(id, DocumentLimits::MAX_EMBEDS_PER_BLOCK))
        .collect();
    let mut f1 = base_full();
    f1.chunk_count = 2;
    f1.chunk_index = 1;
    f1.blocks = vec![wire_embed_block(blocks_per_full_embed_chunk as u64 + 1, 1)];
    assert!(full_reassembler.push(f0).expect("full chunk 0").is_none());
    assert_eq!(
        full_reassembler.buffered_embeds(),
        DocumentLimits::MAX_EMBEDS_PER_DOCUMENT
    );
    assert_eq!(
        full_reassembler.push(f1),
        Err(ProtocolValidationError::CountExceeded(
            "conversation.embeds_per_document",
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT + 1,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        ))
    );
    assert_eq!(
        full_reassembler.buffered_embeds(),
        DocumentLimits::MAX_EMBEDS_PER_DOCUMENT
    );

    // Reassembler accepts a fresh valid page after clearing on error.
    let valid = history_ok_chunk(0, 1, 100, vec![wire_embed_block(1, 1)]);
    let assembled = reassembler
        .push(valid)
        .expect("fresh page after error")
        .expect("complete");
    assert_eq!(assembled.blocks.len(), 1);
    assert_history_reassembler_clean(&reassembler);
}

#[test]
fn conversation_history_page_reassembler_rejects_multi_chunk_block_overflow_and_clears_state() {
    use horizon_sync_protocol::{ConversationHistoryPageReassembler, conversation_history_page_chunks_from_blocks};

    let c0_blocks: Vec<ConversationBlock> = (1..=DocumentLimits::MAX_BLOCKS as u64)
        .map(|id| ConversationBlock {
            id,
            kind: ConversationBlockKind::Agent as i32,
            ..Default::default()
        })
        .collect();
    let c1_blocks = vec![ConversationBlock {
        id: DocumentLimits::MAX_BLOCKS as u64 + 1,
        kind: ConversationBlockKind::Agent as i32,
        ..Default::default()
    }];
    let before_line = DocumentLimits::MAX_BLOCKS as u64 + 10;

    let mut reassembler = ConversationHistoryPageReassembler::new();
    assert!(
        reassembler
            .push(history_ok_chunk(0, 2, before_line, c0_blocks))
            .expect("chunk 0 fits per-chunk block limit")
            .is_none()
    );
    assert_eq!(reassembler.buffered_blocks(), DocumentLimits::MAX_BLOCKS);

    assert_eq!(
        reassembler.push(history_ok_chunk(1, 2, before_line, c1_blocks)),
        Err(ProtocolValidationError::CountExceeded(
            "conversation_history_page.blocks",
            DocumentLimits::MAX_BLOCKS + 1,
            DocumentLimits::MAX_BLOCKS,
        ))
    );
    assert_history_reassembler_clean(&reassembler);

    let too_many_model_blocks: Vec<Block> = (1..=(DocumentLimits::MAX_BLOCKS as u64 + 1))
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(Vec::new()),
        })
        .collect();
    assert_eq!(
        conversation_history_page_chunks_from_blocks(
            "node-1",
            "panel-1",
            9,
            7,
            42,
            before_line,
            &too_many_model_blocks,
            true,
            100,
            50,
        ),
        Err(ProtocolValidationError::CountExceeded(
            "conversation_history_page.blocks",
            DocumentLimits::MAX_BLOCKS + 1,
            DocumentLimits::MAX_BLOCKS,
        ))
    );
}

#[test]
fn conversation_history_page_reassembler_rejects_multi_chunk_total_bytes_and_chunk_count_and_clears_state() {
    use horizon_sync_protocol::{ConversationHistoryPageReassembler, conversation_history_page_chunks_from_blocks};

    let pad = "h".repeat(180_000);
    let blocks: Vec<Block> = (1..=6u64)
        .map(|id| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain_inline(&pad)])]),
        })
        .collect();
    let chunks =
        conversation_history_page_chunks_from_blocks("node-1", "panel-1", 9, 7, 42, 100, &blocks, true, 500, 128)
            .expect("pack 3-chunk history page");
    assert_eq!(chunks.len(), 3);

    // Chunk-count cap enforced before accepting chunk 0.
    let mut tight_chunks = ConversationHistoryPageReassembler::with_limits(2, MAX_CONVERSATION_FULL_BYTES);
    assert_eq!(
        tight_chunks.push(chunks[0].clone()),
        Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_page.chunk_count"
        ))
    );
    assert_history_reassembler_clean(&tight_chunks);

    // Cumulative byte cap enforced across chunks and state cleared on refusal.
    let tight_cap = chunks[0].encoded_len() + 10;
    let mut tight_bytes = ConversationHistoryPageReassembler::with_limits(MAX_CONVERSATION_FULL_CHUNKS, tight_cap);
    assert!(tight_bytes.push(chunks[0].clone()).expect("chunk 0 fits cap").is_none());
    assert_eq!(tight_bytes.buffered_bytes(), chunks[0].encoded_len());
    assert_eq!(
        tight_bytes.push(chunks[1].clone()),
        Err(ProtocolValidationError::FieldTooLong(
            "conversation_history_page.total_bytes",
            tight_cap,
        ))
    );
    assert_history_reassembler_clean(&tight_bytes);

    // Full multi-chunk roundtrip succeeds and leaves reassembler clean.
    let mut full = ConversationHistoryPageReassembler::new();
    assert!(full.push(chunks[0].clone()).expect("chunk 0").is_none());
    assert!(full.push(chunks[1].clone()).expect("chunk 1").is_none());
    let done = full.push(chunks[2].clone()).expect("chunk 2").expect("complete");
    assert_eq!(done.blocks, blocks);
    assert_history_reassembler_clean(&full);
}

#[test]
fn conversation_history_page_reassembler_rejects_cross_chunk_header_order_and_block_id_violations_and_clears_state() {
    use horizon_sync_protocol::{
        CONVERSATION_HISTORY_MAX_ROWS, ConversationHistoryPage, ConversationHistoryPageReassembler,
    };

    let chunk_with_id = |idx: u32, id: u64| {
        history_ok_chunk(
            idx,
            3,
            100,
            vec![ConversationBlock {
                id,
                kind: ConversationBlockKind::Agent as i32,
                ..Default::default()
            }],
        )
    };
    let c0 = chunk_with_id(0, 10);
    let c1 = chunk_with_id(1, 20);
    let mut c2 = chunk_with_id(2, 30);
    c2.unloaded_older_rows = CONVERSATION_HISTORY_MAX_ROWS + 99;
    c2.page_rows = CONVERSATION_HISTORY_MAX_ROWS + 42;

    // 1. Header mismatches on node_id, panel_id, request_id, stream_epoch, before_line, chunk_count.
    let header_mutations: [fn(&mut ConversationHistoryPage); 6] = [
        |m| m.node_id = "node-other".into(),
        |m| m.panel_id = "panel-other".into(),
        |m| m.request_id += 1,
        |m| m.stream_epoch += 1,
        |m| m.before_line += 1,
        |m| m.chunk_count = 2,
    ];
    for mutate in header_mutations {
        let mut r = ConversationHistoryPageReassembler::new();
        assert!(r.push(c0.clone()).expect("chunk 0").is_none());
        let mut bad = c1.clone();
        mutate(&mut bad);
        assert_eq!(
            r.push(bad),
            Err(ProtocolValidationError::IdentityConflict(
                "conversation_history_page.chunk_header"
            ))
        );
        assert_history_reassembler_clean(&r);
    }

    // 2. Duplicate chunk 0 of same request and skipped chunk 2 are rejected and clear state.
    for bad in [c0.clone(), c2.clone()] {
        let mut r = ConversationHistoryPageReassembler::new();
        assert!(r.push(c0.clone()).expect("chunk 0").is_none());
        assert_eq!(
            r.push(bad),
            Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.chunk_order"
            ))
        );
        assert_history_reassembler_clean(&r);
    }

    // 3. Cross-chunk duplicate or descending block ID is rejected and clears state.
    for bad_id in [10u64, 5u64] {
        let mut r = ConversationHistoryPageReassembler::new();
        assert!(r.push(c0.clone()).expect("chunk 0").is_none());
        let mut bad = c1.clone();
        bad.blocks[0].id = bad_id;
        assert_eq!(
            r.push(bad),
            Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.blocks"
            ))
        );
        assert_history_reassembler_clean(&r);
    }

    // 4. Per-chunk DocumentLimits failure on chunk 1 clears buffered chunk 0 state.
    let mut r = ConversationHistoryPageReassembler::new();
    assert!(r.push(c0.clone()).expect("chunk 0").is_none());
    let mut bad_text = c1.clone();
    bad_text.blocks[0].nodes = vec![ConversationNode {
        kind: ConversationNodeKind::Paragraph as i32,
        inlines: vec![ConversationInline {
            text: "x".repeat(DocumentLimits::MAX_TEXT_BYTES + 1),
            style_bits: 0,
            link: None,
        }],
        ..Default::default()
    }];
    assert!(r.push(bad_text).is_err());
    assert_history_reassembler_clean(&r);

    // 5. Valid 3-chunk page completes with row counts clamped to CONVERSATION_HISTORY_MAX_ROWS.
    assert!(r.push(c0).expect("chunk 0").is_none());
    assert!(r.push(c1).expect("chunk 1").is_none());
    let done = r.push(c2).expect("chunk 2").expect("complete");
    assert_eq!(done.blocks.len(), 3);
    assert_eq!(done.unloaded_older_rows, CONVERSATION_HISTORY_MAX_ROWS);
    assert_eq!(done.page_rows, CONVERSATION_HISTORY_MAX_ROWS);
    assert_history_reassembler_clean(&r);
}
