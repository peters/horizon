//! Property, round-trip, and trust-boundary tests for `horizon_conversation::markdown`.

use std::fmt::Write as _;

use horizon_conversation::markdown::{self, write};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Embed, EmbedKind, Inline, InlineStyle,
    ListItem, Node,
};
use proptest::prelude::*;

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn styled(text: &str, style: InlineStyle) -> Inline {
    Inline {
        text: text.to_owned(),
        style,
        link: None,
    }
}

fn linked(text: &str, style: InlineStyle, url: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style,
        link: Some(url.to_owned()),
    }
}

fn validate_nodes(nodes: Vec<Node>) {
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(nodes),
        }],
        status: None,
        revision: 1,
    };
    assert_eq!(doc.validate(), Ok(()));
}

fn assert_only_plain_paragraphs(nodes: &[Node], expected_plain: &str) {
    let mut joined = String::new();
    for (idx, node) in nodes.iter().enumerate() {
        let Node::Paragraph(inlines) = node else {
            panic!("expected only Paragraph nodes, got {node:?}");
        };
        if idx > 0 {
            joined.push('\n');
        }
        for inline in inlines {
            assert_eq!(
                inline.style,
                InlineStyle::NONE,
                "escaped plain text produced style: {inline:?}"
            );
            assert_eq!(inline.link, None, "escaped plain text produced link: {inline:?}");
            joined.push_str(&inline.text);
        }
    }
    assert_eq!(joined, expected_plain);
}

fn adversarial_line_strategy() -> impl Strategy<Value = String> {
    let prefix = prop_oneof![
        Just(""),
        Just("# "),
        Just("## "),
        Just("- "),
        Just("- [x] "),
        Just("- [ ] "),
        Just("1. "),
        Just("2) "),
        Just("> "),
        Just("```rust"),
        Just("~~~"),
        Just("| "),
        Just("---"),
        Just("    "),
        Just("\t"),
        Just("<div>"),
        Just("![alt](asset:pic-1)"),
        Just("[link](https://example.com)"),
    ];
    let body = prop::collection::vec(
        prop_oneof![
            Just("*".to_owned()),
            Just("_".to_owned()),
            Just("|".to_owned()),
            Just("`".to_owned()),
            Just("#".to_owned()),
            Just("<".to_owned()),
            Just(">".to_owned()),
            Just("[".to_owned()),
            Just("]".to_owned()),
            Just("(".to_owned()),
            Just(")".to_owned()),
            Just("!".to_owned()),
            Just("~".to_owned()),
            Just("&".to_owned()),
            Just("\\".to_owned()),
            Just("&amp;".to_owned()),
            Just("&#65;".to_owned()),
            Just(" ".to_owned()),
            Just("tide-pool".to_owned()),
            Just("æøå".to_owned()),
            Just("🦀".to_owned()),
        ],
        0..12,
    );
    (prefix, body).prop_map(|(p, parts)| {
        let mut line = String::from(p);
        for part in parts {
            line.push_str(&part);
        }
        line
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn escape_preserves_random_unicode_as_plain_paragraphs(input in any::<String>()) {
        let escaped = markdown::escape(&input);
        let nodes = markdown::to_nodes(&escaped, &DocumentLimits);
        let expected = markdown::normalize_plain_text(&input);
        assert_only_plain_paragraphs(&nodes, &expected);
        validate_nodes(nodes);
    }

    #[test]
    fn escape_neutralizes_markdown_line_starts_and_punctuation(
        lines in prop::collection::vec(adversarial_line_strategy(), 0..8)
    ) {
        let input = lines.join("\n");
        let escaped = markdown::escape(&input);
        let nodes = markdown::to_nodes(&escaped, &DocumentLimits);
        let expected = markdown::normalize_plain_text(&input);
        assert_only_plain_paragraphs(&nodes, &expected);
        validate_nodes(nodes);
    }
}

#[test]
fn write_heading_round_trips() {
    let md = write::heading(2, &[plain("Section "), styled("Two", InlineStyle::BOLD)]);
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![Node::Heading {
            level: 2,
            text: vec![plain("Section "), styled("Two", InlineStyle::BOLD)],
        }]
    );
    validate_nodes(nodes);
}

#[test]
fn write_paragraph_with_styles_and_https_link_round_trips() {
    let runs = vec![
        plain("Hello "),
        styled("bold", InlineStyle::BOLD),
        plain(", "),
        styled("italic", InlineStyle::ITALIC),
        plain(", "),
        styled("code `x`", InlineStyle::CODE),
        plain(", and "),
        linked("docs", InlineStyle::NONE, "https://example.com/guide"),
        plain("."),
    ];
    let md = write::paragraph(&runs);
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes, vec![Node::Paragraph(runs)]);
    validate_nodes(nodes);
}

#[test]
fn write_bullet_ordered_and_task_lists_round_trip() {
    let bullet_md = write::bullet_list(&[markdown::escape("first *item*"), markdown::escape("second")]);
    assert_eq!(
        markdown::to_nodes(&bullet_md, &DocumentLimits),
        vec![Node::List {
            ordered: false,
            start: 1,
            items: vec![
                ListItem {
                    task: None,
                    nodes: vec![Node::Paragraph(vec![plain("first *item*")])],
                },
                ListItem {
                    task: None,
                    nodes: vec![Node::Paragraph(vec![plain("second")])],
                },
            ],
        }]
    );

    let ordered_md = write::ordered_list(3, &[markdown::escape("third"), markdown::escape("fourth")]);
    assert_eq!(
        markdown::to_nodes(&ordered_md, &DocumentLimits),
        vec![Node::List {
            ordered: true,
            start: 3,
            items: vec![
                ListItem {
                    task: None,
                    nodes: vec![Node::Paragraph(vec![plain("third")])],
                },
                ListItem {
                    task: None,
                    nodes: vec![Node::Paragraph(vec![plain("fourth")])],
                },
            ],
        }]
    );

    let task_md = write::task_list(&[(true, markdown::escape("done")), (false, markdown::escape("todo"))]);
    assert_eq!(
        markdown::to_nodes(&task_md, &DocumentLimits),
        vec![Node::List {
            ordered: false,
            start: 1,
            items: vec![
                ListItem {
                    task: Some(true),
                    nodes: vec![Node::Paragraph(vec![plain("done")])],
                },
                ListItem {
                    task: Some(false),
                    nodes: vec![Node::Paragraph(vec![plain("todo")])],
                },
            ],
        }]
    );
}

#[test]
fn write_quote_round_trips() {
    let inner = write::paragraph(&[plain("Quoted line")]);
    let md = write::quote(&inner);
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![Node::Quote(vec![Node::Paragraph(vec![plain("Quoted line")])])]
    );
    validate_nodes(nodes);
}

#[test]
fn write_code_block_chooses_longer_fence_and_populates_tokens() {
    let code = "let s = \"```nested```\";\nfn main() {}";
    let md = write::code_block(Some("rust"), code);
    assert!(
        md.starts_with("````rust\n"),
        "fence must be longer than inner backticks: {md}"
    );

    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes.len(), 1);
    match &nodes[0] {
        Node::Code { language, text, tokens } => {
            assert_eq!(language.as_deref(), Some("rust"));
            assert_eq!(text, code);
            assert!(!tokens.is_empty(), "to_nodes must populate syntax tokens");
        }
        other => panic!("expected Node::Code, got {other:?}"),
    }
    validate_nodes(nodes);
}

#[test]
fn write_table_round_trips() {
    let head = vec![vec![plain("Name")], vec![plain("Value")]];
    let rows = vec![
        vec![vec![plain("tide-pool")], vec![styled("a|b", InlineStyle::CODE)]],
        vec![vec![plain("status")], vec![styled("ok", InlineStyle::BOLD)]],
    ];
    let md = write::table(&head, &rows);
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes, vec![Node::Table { head, rows }]);
    validate_nodes(nodes);
}

#[test]
fn write_embed_round_trips() {
    let md = write::embed(&AssetRef::new("panel-file-42"), "Screenshot of tide-pool");
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new("panel-file-42"),
            width: 0,
            height: 0,
            fallback: "Screenshot of tide-pool".to_owned(),
        })]
    );
    validate_nodes(nodes);
}

#[test]
fn trust_raw_html_becomes_plain_text() {
    let md = "<div>hello</div>\n\nBefore <span>inline</span> after";
    let nodes = markdown::to_nodes(md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![
            Node::Paragraph(vec![plain("<div>hello</div>")]),
            Node::Paragraph(vec![plain("Before <span>inline</span> after")]),
        ]
    );
    validate_nodes(nodes);
}

#[test]
fn trust_disallowed_link_schemes_become_plain_text() {
    let md =
        "[js](javascript:alert(1)) [file](file:///etc/passwd) [http](http://example.com) [ok](https://example.com/ok)";
    let nodes = markdown::to_nodes(md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![Node::Paragraph(vec![
            plain("js file http "),
            linked("ok", InlineStyle::NONE, "https://example.com/ok"),
        ])]
    );
    validate_nodes(nodes);
}

#[test]
fn trust_remote_and_file_images_become_plain_text_never_embed() {
    let md = "![logo](https://example.com/logo.png) and ![local](file:///home/demo/a.png)";
    let nodes = markdown::to_nodes(md, &DocumentLimits);
    assert_eq!(
        nodes,
        vec![Node::Paragraph(vec![plain(
            "logo (https://example.com/logo.png) and local (file:///home/demo/a.png)"
        )])]
    );
    validate_nodes(nodes);
}

#[test]
fn trust_table_of_500_columns_is_bounded() {
    let mut header = String::from("|");
    let mut sep = String::from("|");
    let mut row = String::from("|");
    for col in 0..500 {
        let _ = write!(header, " h{col} |");
        sep.push_str(" --- |");
        let _ = write!(row, " v{col} |");
    }
    let md = format!("{header}\n{sep}\n{row}");
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes.len(), 1);
    match &nodes[0] {
        Node::Table { head, rows } => {
            assert_eq!(head.len(), DocumentLimits::MAX_TABLE_COLUMNS);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].len(), DocumentLimits::MAX_TABLE_COLUMNS);
        }
        other => panic!("expected bounded table, got {other:?}"),
    }
    validate_nodes(nodes);
}

#[test]
fn trust_nesting_depth_200_is_flattened_without_panic() {
    let md = format!("{}deep text", "> ".repeat(200));
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert!(!nodes.is_empty());
    validate_nodes(nodes);
}

#[test]
fn trust_one_mib_paragraph_is_cut_to_text_limit() {
    let md = "a".repeat(1024 * 1024);
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes.len(), 1);
    match &nodes[0] {
        Node::Paragraph(inlines) => {
            let total: usize = inlines.iter().map(|i| i.text.len()).sum();
            assert_eq!(total, DocumentLimits::MAX_TEXT_BYTES);
        }
        other => panic!("expected bounded paragraph, got {other:?}"),
    }
    validate_nodes(nodes);
}

#[test]
fn trust_unclosed_fence_is_bounded_and_no_panic() {
    let md = format!("```rust\nfn main() {{}}\n{}", "let x = 1;\n".repeat(40_000));
    let nodes = markdown::to_nodes(&md, &DocumentLimits);
    assert_eq!(nodes.len(), 1);
    match &nodes[0] {
        Node::Code { language, text, tokens } => {
            assert_eq!(language.as_deref(), Some("rust"));
            assert!(text.len() <= DocumentLimits::MAX_TEXT_BYTES);
            assert!(tokens.len() <= DocumentLimits::MAX_CODE_TOKENS);
        }
        other => panic!("expected bounded code block, got {other:?}"),
    }
    validate_nodes(nodes);
}
