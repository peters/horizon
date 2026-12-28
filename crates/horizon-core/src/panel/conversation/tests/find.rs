use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Embed, EmbedKind, Inline, InlineStyle,
    ListItem, Node, Question, QuestionFocus, QuestionOption, StatusLine, ToolCall,
};
use horizon_terminal::{MAX_MATCHES, SearchOptions, search_lines};

use super::super::{
    BlockHits, BlockLines, FIND_QUERY_MAX_CHARS, FindCounts, FindQuery, FindQueryError, FindRole, block_lines,
    count_matches, text_matches,
};

fn inline(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn bold(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::BOLD,
        link: None,
    }
}

fn sample_embed() -> Embed {
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("tide-pool/diagram.png"),
        width: 320,
        height: 200,
        fallback: "hash fallback".to_owned(),
    }
}

#[test]
fn query_validation_rules() {
    assert_eq!(FindQuery::new("", false), Err(FindQueryError::Empty));
    assert_eq!(FindQuery::new("", true), Err(FindQueryError::Empty));

    assert_eq!(FindQuery::new("a\nb", false), Err(FindQueryError::LineBreak));
    assert_eq!(FindQuery::new("a\rb", false), Err(FindQueryError::LineBreak));
    assert_eq!(FindQuery::new("\n", true), Err(FindQueryError::LineBreak));

    let max_ascii = "a".repeat(FIND_QUERY_MAX_CHARS);
    let q = FindQuery::new(&max_ascii, true).expect("256 ASCII chars accepted");
    assert_eq!(q.text(), max_ascii);
    assert!(q.match_case());

    let max_unicode = "å".repeat(FIND_QUERY_MAX_CHARS);
    let q_uni = FindQuery::new(&max_unicode, false).expect("256 Unicode chars accepted");
    assert_eq!(q_uni.text(), max_unicode);
    assert!(!q_uni.match_case());

    let too_long_ascii = "a".repeat(FIND_QUERY_MAX_CHARS + 1);
    assert_eq!(FindQuery::new(&too_long_ascii, false), Err(FindQueryError::TooLong));

    let too_long_unicode = "å".repeat(FIND_QUERY_MAX_CHARS + 1);
    assert_eq!(FindQuery::new(&too_long_unicode, false), Err(FindQueryError::TooLong));
}

fn all_node_kinds_fixture() -> Vec<Node> {
    vec![
        Node::Paragraph(vec![inline("first "), bold("para\nsecond line")]),
        Node::Heading {
            level: 2,
            text: vec![inline("head "), bold("title")],
        },
        Node::List {
            ordered: false,
            start: 1,
            items: vec![ListItem {
                task: Some(false),
                nodes: vec![
                    Node::Paragraph(vec![inline("list item")]),
                    Node::Code {
                        language: Some("rust".to_owned()),
                        text: "let x = 1;\nlet y = 2;".to_owned(),
                        tokens: Vec::new(),
                    },
                ],
            }],
        },
        Node::Quote(vec![
            Node::Paragraph(vec![inline("quoted prose")]),
            Node::Code {
                language: None,
                text: "quoted_code()".to_owned(),
                tokens: Vec::new(),
            },
        ]),
        Node::Code {
            language: Some("sh".to_owned()),
            text: "echo tide-pool".to_owned(),
            tokens: Vec::new(),
        },
        Node::Table {
            head: vec![vec![inline("col A")], vec![inline("col "), bold("B")]],
            rows: vec![vec![vec![inline("cell 1")], vec![inline("cell\n2")]]],
        },
        Node::Embed(sample_embed()),
    ]
}

#[test]
fn block_lines_assigns_roles_for_every_node_kind() {
    let nodes = all_node_kinds_fixture();
    let expected_lines = vec![
        "first para",
        "second line",
        "head title",
        "list item",
        "let x = 1;",
        "let y = 2;",
        "quoted prose",
        "quoted_code()",
        "echo tide-pool",
        "col A",
        "col B",
        "cell 1",
        "cell",
        "2",
    ];
    let expected_roles = |text_role: FindRole| {
        vec![
            text_role,
            text_role,
            text_role,
            text_role,
            FindRole::Code,
            FindRole::Code,
            text_role,
            FindRole::Code,
            FindRole::Code,
            text_role,
            text_role,
            text_role,
            text_role,
            text_role,
        ]
    };

    let mut out = BlockLines::default();
    let person_block = Block {
        id: BlockId::new(1),
        body: BlockBody::Person(nodes.clone()),
    };
    block_lines(&person_block, true, &mut out);
    assert_eq!(out.lines, expected_lines);
    assert_eq!(out.roles, expected_roles(FindRole::Person));
    assert_eq!(out.lines.len(), out.roles.len());

    // Reusing `out` clears previous block data before populating the next block.
    let agent_block = Block {
        id: BlockId::new(2),
        body: BlockBody::Agent(nodes),
    };
    block_lines(&agent_block, true, &mut out);
    assert_eq!(out.lines, expected_lines);
    assert_eq!(out.roles, expected_roles(FindRole::Agent));
}

#[test]
fn block_lines_skips_questions() {
    let question = Block {
        id: BlockId::new(4),
        body: BlockBody::Question(Question {
            title: "hash question".to_owned(),
            prompt: Some("hash prompt".to_owned()),
            options: vec![QuestionOption {
                label: "hash option".to_owned(),
                description: None,
                selected: false,
            }],
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        }),
    };

    let mut out = BlockLines {
        lines: vec!["stale".to_owned()],
        roles: vec![FindRole::Agent],
    };
    block_lines(&question, true, &mut out);
    assert_eq!(out, BlockLines::default());
}

#[test]
fn divider_label_is_searchable_text_of_the_agent() {
    let divider = Block {
        id: BlockId::new(5),
        body: BlockBody::Divider("Conversation interrupted".to_owned()),
    };
    let mut out = BlockLines::default();
    block_lines(&divider, true, &mut out);
    assert_eq!(out.lines, ["Conversation interrupted"]);
    assert_eq!(out.roles, [FindRole::Agent]);

    let doc = ConversationDocument {
        blocks: vec![divider],
        ..ConversationDocument::default()
    };
    let query = FindQuery::new("interrupted", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.blocks.len(), 1);
    assert_eq!(counts.blocks[0].block_id, BlockId::new(5));
    assert_eq!(counts.by_role, [0, 1, 0, 0]);
    assert_eq!(counts.blocks[0].by_role, [0, 1, 0, 0]);
}

#[test]
fn divider_matches_are_literal_and_limited_per_block() {
    let label = format!("Code review started: {}", "[x]".repeat(MAX_MATCHES + 1));
    let doc = ConversationDocument {
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Divider(label.clone()),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Divider("Code review started: x [x]".to_owned()),
            },
        ],
        ..ConversationDocument::default()
    };
    let query = FindQuery::new("[x]", true).expect("valid query");
    let counts = count_matches(&doc, &query, false);
    assert_eq!(counts.blocks.len(), 2);
    assert_eq!(
        usize::from(counts.blocks[0].by_role[FindRole::Agent.index()]),
        MAX_MATCHES
    );
    assert_eq!(text_matches(&label, &query).len(), MAX_MATCHES);
    assert_eq!(counts.blocks[1].by_role, [0, 1, 0, 0]);
}

#[test]
fn block_lines_bounds_nesting_depth_for_untrusted_documents() {
    let mut node = Node::Paragraph(vec![inline("too deep")]);
    for _ in 0..=(DocumentLimits::MAX_NESTING_DEPTH + 4) {
        node = Node::Quote(vec![node]);
    }
    let block = Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![node]),
    };
    let mut out = BlockLines::default();
    block_lines(&block, true, &mut out);
    assert!(out.lines.is_empty());
    assert!(out.roles.is_empty());
}

#[test]
fn match_never_crosses_line_break() {
    let query = FindQuery::new("ab", false).expect("valid query");
    assert!(text_matches("a\nb", &query).is_empty());
    assert!(text_matches("a\r\nb", &query).is_empty());

    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 4,
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![inline("a\nb")])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Code {
                    language: None,
                    text: "a\nb".to_owned(),
                    tokens: Vec::new(),
                }]),
            },
        ],
        ..ConversationDocument::default()
    };
    let counts = count_matches(&doc, &query, true);
    assert!(counts.blocks.is_empty());
    assert_eq!(counts.by_role, [0, 0, 0, 0]);
}

#[test]
fn case_folding_matches_search_lines_behavior() {
    let text = "STRASSE and straße and ÅÄÖ and åäö";
    for (needle, match_case) in [
        ("straße", false),
        ("STRASSE", false),
        ("straße", true),
        ("STRASSE", true),
        ("åäö", false),
        ("ÅÄÖ", true),
    ] {
        let query = FindQuery::new(needle, match_case).expect("valid query");
        let ranges = text_matches(text, &query);
        let direct = search_lines(
            &[text.to_owned()],
            needle,
            &SearchOptions {
                case_sensitive: match_case,
                regex: false,
            },
        );
        let expected: Vec<_> = direct
            .iter()
            .map(|hit| hit.byte_offset..(hit.byte_offset + hit.byte_len))
            .collect();
        assert_eq!(
            ranges, expected,
            "mismatch for needle={needle:?} match_case={match_case}"
        );

        for range in &ranges {
            assert!(text.is_char_boundary(range.start));
            assert!(text.is_char_boundary(range.end));
            let slice = &text[range.clone()];
            if match_case {
                assert_eq!(slice, needle);
            } else {
                assert_eq!(slice.to_lowercase(), needle.to_lowercase());
            }
        }
    }
}

#[test]
fn text_matches_char_boundaries_and_case_rule_across_multiline_unicode() {
    let text = "Åpple\nCafé hash\n日本語 HASH\nÉclair hash";
    for (needle, match_case) in [("hash", false), ("HASH", true), ("café", false), ("日本語", false)] {
        let query = FindQuery::new(needle, match_case).expect("valid query");
        let ranges = text_matches(text, &query);
        assert!(!ranges.is_empty(), "expected match for {needle:?}");
        for range in &ranges {
            assert!(text.is_char_boundary(range.start));
            assert!(text.is_char_boundary(range.end));
            let slice = &text[range.clone()];
            assert!(!slice.contains('\n'));
            if match_case {
                assert_eq!(slice, needle);
            } else {
                assert_eq!(slice.to_lowercase(), needle.to_lowercase());
            }
        }
    }

    // Literal matching: regex metacharacters match literally, not as patterns.
    let regex_chars = FindQuery::new("a.*b[0]+", false).expect("valid literal query");
    let literal_text = "prefix a.*b[0]+ suffix aXXXb000";
    let ranges = text_matches(literal_text, &regex_chars);
    assert_eq!(ranges.len(), 1);
    assert_eq!(&literal_text[ranges[0].clone()], "a.*b[0]+");
}

#[test]
fn per_block_limit_caps_at_max_matches() {
    let repeated = "x ".repeat(MAX_MATCHES + 50);
    let query = FindQuery::new("x", false).expect("valid query");

    let direct_ranges = text_matches(&repeated, &query);
    assert_eq!(direct_ranges.len(), MAX_MATCHES);

    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 9,
        blocks: vec![
            Block {
                id: BlockId::new(10),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![inline(&repeated)])]),
            },
            Block {
                id: BlockId::new(20),
                body: BlockBody::Person(vec![Node::Paragraph(vec![inline("x x x")])]),
            },
        ],
        ..ConversationDocument::default()
    };

    let counts = count_matches(&doc, &query, true);
    let max_u16 = u16::try_from(MAX_MATCHES).expect("MAX_MATCHES fits u16");
    let max_u32 = u32::try_from(MAX_MATCHES).expect("MAX_MATCHES fits u32");
    assert_eq!(counts.revision, 9);
    assert_eq!(
        counts.blocks,
        vec![
            BlockHits {
                block_id: BlockId::new(10),
                by_role: [0, max_u16, 0, 0],
            },
            BlockHits {
                block_id: BlockId::new(20),
                by_role: [3, 0, 0, 0],
            },
        ]
    );
    assert_eq!(counts.by_role, [3, max_u32, 0, 0]);
}

#[test]
fn empty_document_returns_zero_counts_with_revision() {
    let doc = ConversationDocument {
        revision: 42,
        ..ConversationDocument::default()
    };
    let query = FindQuery::new("hash", false).expect("valid query");
    assert_eq!(
        count_matches(&doc, &query, true),
        FindCounts {
            revision: 42,
            blocks: Vec::new(),
            by_role: [0, 0, 0, 0],
        }
    );
}

#[test]
fn count_matches_preserves_order_sums_roles_skips_misses_and_ignores_status() {
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 17,
        blocks: vec![
            Block {
                id: BlockId::new(100),
                body: BlockBody::Person(vec![
                    Node::Paragraph(vec![inline("hash once"), inline(" and hash twice")]),
                    Node::Code {
                        language: Some("rust".to_owned()),
                        text: "fn hash() {}".to_owned(),
                        tokens: Vec::new(),
                    },
                ]),
            },
            Block {
                id: BlockId::new(200),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![inline("no match here")])]),
            },
            Block {
                id: BlockId::new(300),
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: "hash".to_owned(),
                    argument: "hash".to_owned(),
                    preview: vec!["hash".to_owned()],
                }]),
            },
            Block {
                id: BlockId::new(400),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![inline("Agent HASH")]),
                    Node::Code {
                        language: None,
                        text: "hash\nhash".to_owned(),
                        tokens: Vec::new(),
                    },
                ]),
            },
        ],
        status: Some(StatusLine {
            text: "Working on hash".to_owned(),
        }),
        ..ConversationDocument::default()
    };

    let query = FindQuery::new("hash", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);

    assert_eq!(counts.revision, 17);
    assert_eq!(
        counts.blocks,
        vec![
            BlockHits {
                block_id: BlockId::new(100),
                by_role: [2, 0, 1, 0],
            },
            BlockHits {
                block_id: BlockId::new(300),
                by_role: [0, 0, 0, 3],
            },
            BlockHits {
                block_id: BlockId::new(400),
                by_role: [0, 1, 2, 0],
            },
        ]
    );

    let mut summed = [0u32; 4];
    for block in &counts.blocks {
        for (total, count) in summed.iter_mut().zip(block.by_role) {
            *total += u32::from(count);
        }
    }
    assert_eq!(counts.by_role, summed);
    assert_eq!(counts.by_role, [2, 1, 3, 3]);
}

#[test]
fn lane_row_find_uses_drawn_text_when_enabled_and_raw_text_when_disabled() {
    let raw_lane = "[lane buoy-parser] working | title: Tide fix | next: run harbour suite";
    let agent_block = Block {
        id: BlockId::new(10),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![inline("Updated the offset parser.")]),
            Node::Paragraph(vec![inline(raw_lane)]),
        ]),
    };
    let doc = ConversationDocument {
        has_conversation_form: true,
        revision: 3,
        blocks: vec![agent_block.clone()],
        ..ConversationDocument::default()
    };

    let mut lines_on = BlockLines::default();
    block_lines(&agent_block, true, &mut lines_on);
    assert_eq!(
        lines_on.lines,
        vec!["Updated the offset parser.", "Working buoy-parser run harbour suite",]
    );
    assert_eq!(lines_on.roles, vec![FindRole::Agent, FindRole::Agent]);

    let mut lines_off = BlockLines::default();
    block_lines(&agent_block, false, &mut lines_off);
    assert_eq!(lines_off.lines, vec!["Updated the offset parser.", raw_lane]);
    assert_eq!(lines_off.roles, vec![FindRole::Agent, FindRole::Agent]);

    // Case-sensitive search for the drawn state word `Working` matches only with lane_rows on.
    let q_working = FindQuery::new("Working", true).expect("valid query");
    assert_eq!(count_matches(&doc, &q_working, true).by_role, [0, 1, 0, 0]);
    assert_eq!(count_matches(&doc, &q_working, false).by_role, [0, 0, 0, 0]);

    // Raw text `working |` is hidden from find when lane_rows is on, and matched when off.
    let q_raw = FindQuery::new("working |", false).expect("valid query");
    assert_eq!(count_matches(&doc, &q_raw, true).by_role, [0, 0, 0, 0]);
    assert_eq!(count_matches(&doc, &q_raw, false).by_role, [0, 1, 0, 0]);

    // Raw-only `title:` text is not in the drawn row text, while `next:` detail is.
    let q_title = FindQuery::new("Tide fix", false).expect("valid query");
    assert_eq!(count_matches(&doc, &q_title, true).by_role, [0, 0, 0, 0]);
    assert_eq!(count_matches(&doc, &q_title, false).by_role, [0, 1, 0, 0]);

    let q_detail = FindQuery::new("run harbour suite", true).expect("valid query");
    assert_eq!(count_matches(&doc, &q_detail, true).by_role, [0, 1, 0, 0]);
    assert_eq!(count_matches(&doc, &q_detail, false).by_role, [0, 1, 0, 0]);
}

#[test]
fn lane_row_find_keeps_raw_text_for_person_middle_nested_and_same_paragraph_lines() {
    let raw_lane = "[lane buoy-parser] working | next: run tests";
    let person_block = Block {
        id: BlockId::new(1),
        body: BlockBody::Person(vec![Node::Paragraph(vec![inline(raw_lane)])]),
    };
    let middle_agent = Block {
        id: BlockId::new(2),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![inline(raw_lane)]),
            Node::Paragraph(vec![inline("Explained the format above.")]),
        ]),
    };
    let nested_agent = Block {
        id: BlockId::new(3),
        body: BlockBody::Agent(vec![Node::Quote(vec![Node::Paragraph(vec![inline(raw_lane)])])]),
    };
    let same_para = Block {
        id: BlockId::new(4),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![inline(&format!("Finished.\n{raw_lane}"))])]),
    };

    let mut out = BlockLines::default();
    block_lines(&person_block, true, &mut out);
    assert_eq!(out.lines, vec![raw_lane]);
    assert_eq!(out.roles, vec![FindRole::Person]);

    block_lines(&middle_agent, true, &mut out);
    assert_eq!(out.lines, vec![raw_lane, "Explained the format above."]);

    block_lines(&nested_agent, true, &mut out);
    assert_eq!(out.lines, vec![raw_lane]);

    block_lines(&same_para, true, &mut out);
    assert_eq!(out.lines, vec!["Finished.", raw_lane]);
}

#[test]
fn show_row_find_uses_drawn_text_and_ignores_quotes_and_person_messages() {
    let raw_show = "[show demo] Login walkthrough | film: demo.mp4 | says: Ready.";
    let agent_block = Block {
        id: BlockId::new(10),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![inline("Recorded the clip.")]),
            Node::Paragraph(vec![inline(raw_show)]),
            Node::Paragraph(vec![inline("[lane demo] working | 1 done")]),
        ]),
    };
    let quoted_block = Block {
        id: BlockId::new(11),
        body: BlockBody::Agent(vec![Node::Quote(vec![Node::Paragraph(vec![inline(raw_show)])])]),
    };
    let person_block = Block {
        id: BlockId::new(12),
        body: BlockBody::Person(vec![Node::Paragraph(vec![inline(raw_show)])]),
    };

    let mut out = BlockLines::default();
    block_lines(&agent_block, true, &mut out);
    assert_eq!(
        out.lines,
        vec!["Recorded the clip.", "Shows Login walkthrough film", "Working demo"]
    );
    assert_eq!(out.roles, vec![FindRole::Agent, FindRole::Agent, FindRole::Agent]);

    block_lines(&agent_block, false, &mut out);
    assert_eq!(
        out.lines,
        vec!["Recorded the clip.", raw_show, "[lane demo] working | 1 done"]
    );

    block_lines(&quoted_block, true, &mut out);
    assert_eq!(out.lines, vec![raw_show]);

    block_lines(&person_block, true, &mut out);
    assert_eq!(out.lines, vec![raw_show]);
}
