//! Property, round-trip, and trust-boundary tests for `horizon_conversation::markdown`.

mod common;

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
        revision: 1,
        ..ConversationDocument::default()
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

fn normalize_single_line_plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' {
            if !prev_cr {
                out.push(' ');
            }
            prev_cr = false;
        } else if ch == '\r' {
            out.push(' ');
            prev_cr = true;
        } else if ch == '\0' {
            prev_cr = false;
            out.push('\u{FFFD}');
        } else {
            prev_cr = false;
            out.push(ch);
        }
    }
    out.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\x0b' | '\x0c'))
        .to_owned()
}

fn plain_runs_strategy() -> impl Strategy<Value = Vec<String>> {
    let piece = prop_oneof![
        adversarial_line_strategy(),
        any::<String>(),
        Just("\n".to_owned()),
        Just("\r\n".to_owned()),
        Just("    ".to_owned()),
        Just("\t".to_owned()),
    ];
    prop::collection::vec(piece, 1..6)
}

fn styled_text_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("[E0001]".to_owned()),
        Just("done.".to_owned()),
        Just("warning".to_owned()),
        Just("next".to_owned()),
        Just("error:".to_owned()),
        Just(" ".to_owned()),
        Just("  ".to_owned()),
        Just("\t".to_owned()),
        Just("\u{00A0}".to_owned()),
        Just("\u{3000}".to_owned()),
        Just(".".to_owned()),
        Just("!!!".to_owned()),
        Just("*".to_owned()),
        Just("**".to_owned()),
        Just("***".to_owned()),
        Just("_".to_owned()),
        Just("__".to_owned()),
        Just("~".to_owned()),
        Just("~~".to_owned()),
        Just("[]()".to_owned()),
        Just("\\".to_owned()),
        Just("|".to_owned()),
        Just(" *a_b~c* ".to_owned()),
        Just("日本語".to_owned()),
        Just("「テスト」".to_owned()),
        Just("🦀".to_owned()),
        Just("🦀!".to_owned()),
        Just("—".to_owned()),
        Just("\n".to_owned()),
        adversarial_line_strategy(),
        any::<String>(),
    ]
}

fn styled_inline_strategy() -> impl Strategy<Value = Inline> {
    let style = (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(bold, italic, strike)| {
        let mut s = InlineStyle::NONE;
        if bold {
            s |= InlineStyle::BOLD;
        }
        if italic {
            s |= InlineStyle::ITALIC;
        }
        if strike {
            s |= InlineStyle::STRIKETHROUGH;
        }
        s
    });
    let link = prop_oneof![
        4 => Just(None),
        1 => Just(Some("https://example.com/a".to_owned())),
        1 => Just(Some("https://example.com/b".to_owned())),
    ];
    (styled_text_strategy(), style, link).prop_map(|(text, style, link)| Inline { text, style, link })
}

fn styled_runs_strategy() -> impl Strategy<Value = Vec<Inline>> {
    prop::collection::vec(styled_inline_strategy(), 1..9)
}

fn is_ascii_line_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\x0b' | '\x0c')
}

fn trim_expected_line(line: &mut Vec<Inline>) {
    let mut start = 0;
    while let Some(run) = line.get_mut(start) {
        let trimmed = run.text.trim_start_matches(is_ascii_line_ws);
        if trimmed.is_empty() {
            start += 1;
        } else {
            if trimmed.len() != run.text.len() {
                run.text = trimmed.to_owned();
            }
            break;
        }
    }
    if start > 0 {
        line.drain(..start);
    }
    while let Some(run) = line.last_mut() {
        let trimmed = run.text.trim_end_matches(is_ascii_line_ws);
        if trimmed.is_empty() {
            line.pop();
        } else {
            if trimmed.len() != run.text.len() {
                run.text.truncate(trimmed.len());
            }
            break;
        }
    }
}

fn merge_inlines(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut merged: Vec<Inline> = Vec::with_capacity(inlines.len());
    for run in inlines {
        if run.text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.style == run.style
            && last.link == run.link
        {
            last.text.push_str(&run.text);
        } else {
            merged.push(run);
        }
    }
    merged
}

fn normalize_single_line_untrimmed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' {
            if !prev_cr {
                out.push(' ');
            }
            prev_cr = false;
        } else if ch == '\r' {
            out.push(' ');
            prev_cr = true;
        } else if ch == '\0' {
            prev_cr = false;
            out.push('\u{FFFD}');
        } else {
            prev_cr = false;
            out.push(ch);
        }
    }
    out
}

fn normalize_multi_line_untrimmed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\0' => out.push('\u{FFFD}'),
            other => out.push(other),
        }
    }
    out
}

fn expected_merged_single(runs: &[Inline]) -> Vec<Inline> {
    let mut line: Vec<Inline> = runs
        .iter()
        .filter(|run| !run.text.is_empty())
        .map(|run| Inline {
            text: normalize_single_line_untrimmed(&run.text),
            style: run.style,
            link: run.link.clone(),
        })
        .collect();
    trim_expected_line(&mut line);
    merge_inlines(line)
}

fn expected_merged_multi(runs: &[Inline]) -> Vec<Inline> {
    let mut lines: Vec<Vec<Inline>> = vec![Vec::new()];
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let normalized = normalize_multi_line_untrimmed(&run.text);
        for (idx, part) in normalized.split('\n').enumerate() {
            if idx > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty()
                && let Some(current) = lines.last_mut()
            {
                current.push(Inline {
                    text: part.to_owned(),
                    style: run.style,
                    link: run.link.clone(),
                });
            }
        }
    }
    for line in &mut lines {
        trim_expected_line(line);
    }
    let Some(first) = lines.iter().position(|line| !line.is_empty()) else {
        return Vec::new();
    };
    let last = lines.iter().rposition(|line| !line.is_empty()).unwrap_or(first);
    let mut combined = Vec::new();
    for (idx, line) in lines[first..=last].iter().enumerate() {
        if idx > 0 {
            combined.push(plain("\n"));
        }
        combined.extend(line.iter().cloned());
    }
    merge_inlines(combined)
}

fn allowed_asset_ref_strategy() -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        Just(' '),
        Just('\\'),
        Just('<'),
        Just('>'),
        Just('('),
        Just(')'),
        Just('%'),
        Just('&'),
        Just(';'),
        Just('#'),
        Just('['),
        Just(']'),
        Just('/'),
        Just('.'),
        Just(':'),
        any::<char>().prop_filter("non-control char", |&c| (c as u32) >= 0x20 && c != '\x7f'),
    ];
    prop::collection::vec(ch, 1..96).prop_map(|chars| {
        let mut s: String = chars.into_iter().collect();
        while s.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
            s.pop();
        }
        s
    })
}

proptest! {
    #![proptest_config(ProptestConfig::default())]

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

    #[test]
    fn write_helpers_round_trip_random_plain_text_inlines(
        pieces in plain_runs_strategy(),
        level in 1u8..=6,
    ) {
        let joined: String = pieces.concat();
        let inlines: Vec<Inline> = pieces.iter().map(|p| plain(p)).collect();

        // Agent text loses the spaces at the start of a line; only `escape`
        // keeps them.
        let expected_multi = markdown::normalize_plain_text(
            &joined.replace("\r\n", "\n").replace('\r', "\n").split('\n').map(str::trim_ascii).collect::<Vec<_>>().join("\n"),
        );
        let expected_multi_nodes = if expected_multi.is_empty() {
            Vec::new()
        } else {
            vec![Node::Paragraph(vec![plain(&expected_multi)])]
        };

        let expected_single = normalize_single_line_plain(&joined);
        let expected_single_inlines = if expected_single.is_empty() {
            Vec::new()
        } else {
            vec![plain(&expected_single)]
        };

        let para_md = write::paragraph(&inlines);
        let para_nodes = markdown::to_nodes(&para_md, &DocumentLimits);
        prop_assert_eq!(&para_nodes, &expected_multi_nodes);
        validate_nodes(para_nodes);

        let heading_md = write::heading(level, &inlines);
        let heading_nodes = markdown::to_nodes(&heading_md, &DocumentLimits);
        prop_assert_eq!(
            &heading_nodes,
            &vec![Node::Heading {
                level,
                text: expected_single_inlines.clone(),
            }]
        );
        validate_nodes(heading_nodes);

        let bullet_md = write::bullet_list(&[para_md.as_str()]);
        let bullet_nodes = markdown::to_nodes(&bullet_md, &DocumentLimits);
        prop_assert_eq!(
            &bullet_nodes,
            &vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![ListItem {
                    task: None,
                    nodes: expected_multi_nodes.clone(),
                }],
            }]
        );
        validate_nodes(bullet_nodes);

        let ordered_md = write::ordered_list(3, &[para_md.as_str()]);
        let ordered_nodes = markdown::to_nodes(&ordered_md, &DocumentLimits);
        prop_assert_eq!(
            &ordered_nodes,
            &vec![Node::List {
                ordered: true,
                start: 3,
                items: vec![ListItem {
                    task: None,
                    nodes: expected_multi_nodes.clone(),
                }],
            }]
        );
        validate_nodes(ordered_nodes);

        let quote_md = write::quote(&para_md);
        let quote_nodes = markdown::to_nodes(&quote_md, &DocumentLimits);
        prop_assert_eq!(&quote_nodes, &vec![Node::Quote(expected_multi_nodes)]);
        validate_nodes(quote_nodes);

        let table_md = write::table(
            std::slice::from_ref(&inlines),
            &[vec![inlines.clone()]],
        );
        let table_nodes = markdown::to_nodes(&table_md, &DocumentLimits);
        prop_assert_eq!(
            &table_nodes,
            &vec![Node::Table {
                head: vec![expected_single_inlines.clone()],
                rows: vec![vec![expected_single_inlines]],
            }]
        );
        validate_nodes(table_nodes);
    }

    #[test]
    fn write_helpers_round_trip_random_styled_inlines(
        runs in styled_runs_strategy(),
        level in 1u8..=6,
    ) {
        let expected_multi = expected_merged_multi(&runs);
        let expected_multi_nodes = if expected_multi.is_empty() {
            Vec::new()
        } else {
            vec![Node::Paragraph(expected_multi)]
        };
        let expected_single = expected_merged_single(&runs);

        let para_md = write::paragraph(&runs);
        let para_nodes = markdown::to_nodes(&para_md, &DocumentLimits);
        prop_assert_eq!(&para_nodes, &expected_multi_nodes, "paragraph md: {:?}", para_md);
        validate_nodes(para_nodes);

        let heading_md = write::heading(level, &runs);
        let heading_nodes = markdown::to_nodes(&heading_md, &DocumentLimits);
        prop_assert_eq!(
            &heading_nodes,
            &vec![Node::Heading {
                level,
                text: expected_single.clone(),
            }],
            "heading md: {:?}",
            heading_md
        );
        validate_nodes(heading_nodes);

        let bullet_md = write::bullet_list(&[para_md.as_str()]);
        let bullet_nodes = markdown::to_nodes(&bullet_md, &DocumentLimits);
        prop_assert_eq!(
            &bullet_nodes,
            &vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![ListItem {
                    task: None,
                    nodes: expected_multi_nodes.clone(),
                }],
            }],
            "bullet md: {:?}",
            bullet_md
        );
        validate_nodes(bullet_nodes);

        let ordered_md = write::ordered_list(3, &[para_md.as_str()]);
        let ordered_nodes = markdown::to_nodes(&ordered_md, &DocumentLimits);
        prop_assert_eq!(
            &ordered_nodes,
            &vec![Node::List {
                ordered: true,
                start: 3,
                items: vec![ListItem {
                    task: None,
                    nodes: expected_multi_nodes.clone(),
                }],
            }],
            "ordered md: {:?}",
            ordered_md
        );
        validate_nodes(ordered_nodes);

        let quote_md = write::quote(&para_md);
        let quote_nodes = markdown::to_nodes(&quote_md, &DocumentLimits);
        prop_assert_eq!(
            &quote_nodes,
            &vec![Node::Quote(expected_multi_nodes)],
            "quote md: {:?}",
            quote_md
        );
        validate_nodes(quote_nodes);

        let table_md = write::table(
            std::slice::from_ref(&runs),
            &[vec![runs.clone()]],
        );
        let table_nodes = markdown::to_nodes(&table_md, &DocumentLimits);
        prop_assert_eq!(
            &table_nodes,
            &vec![Node::Table {
                head: vec![expected_single.clone()],
                rows: vec![vec![expected_single]],
            }],
            "table md: {:?}",
            table_md
        );
        validate_nodes(table_nodes);
    }

    #[test]
    fn embed_round_trips_any_allowed_asset_ref(
        raw_ref in allowed_asset_ref_strategy(),
        alt in any::<String>(),
    ) {
        let asset = AssetRef::new(raw_ref.clone());
        let md = write::embed(&asset, &alt);
        let nodes = markdown::to_nodes(&md, &DocumentLimits);
        prop_assert_eq!(nodes.len(), 1);
        match &nodes[0] {
            Node::Embed(embed) => {
                prop_assert_eq!(&embed.kind, &EmbedKind::Image);
                prop_assert_eq!(embed.asset.as_str(), raw_ref.as_str());
            }
            other => prop_assert!(false, "expected Node::Embed, got {other:?}"),
        }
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
fn write_paragraph_normalizes_leading_indentation_and_trailing_newline() {
    let indented = write::paragraph(&[plain("    # x")]);
    assert_eq!(
        markdown::to_nodes(&indented, &DocumentLimits),
        vec![Node::Paragraph(vec![plain("# x")])]
    );

    let indented_bold = write::paragraph(&[styled("    bold", InlineStyle::BOLD)]);
    assert_eq!(
        markdown::to_nodes(&indented_bold, &DocumentLimits),
        vec![Node::Paragraph(vec![styled("bold", InlineStyle::BOLD)])]
    );

    let trailing_nl = write::paragraph(&[plain("line\n")]);
    assert_eq!(trailing_nl, "line");
    assert_eq!(
        markdown::to_nodes(&trailing_nl, &DocumentLimits),
        vec![Node::Paragraph(vec![plain("line")])]
    );

    let split_indent = write::paragraph(&[plain("  "), plain("  # x\n\n")]);
    assert_eq!(
        markdown::to_nodes(&split_indent, &DocumentLimits),
        vec![Node::Paragraph(vec![plain("# x")])]
    );
}

#[test]
fn write_embed_round_trips_special_characters() {
    for raw in [
        "shots/my file.png",
        "shots/a <b &amp; c> (1) \\ 100%.png",
        " leading and trailing ",
        "asset:nested-prefix.png",
    ] {
        let md = write::embed(&AssetRef::new(raw), "alt text");
        let nodes = markdown::to_nodes(&md, &DocumentLimits);
        assert_eq!(
            nodes,
            vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new(raw),
                width: 0,
                height: 0,
                fallback: "alt text".to_owned(),
            })],
            "failed round-trip for asset ref {raw:?} (md: {md:?})"
        );
        validate_nodes(nodes);
    }
}

#[test]
fn large_256kib_worst_cases_escape_and_parse_in_bounded_time() {
    const SIZE: usize = 256 * 1024;
    let cases: [(&str, String); 6] = [
        ("newlines_with_tail", format!("{}x", "\n".repeat(SIZE))),
        ("only_newlines", "\n".repeat(SIZE)),
        ("only_spaces", " ".repeat(SIZE)),
        ("only_backslashes", "\\".repeat(SIZE)),
        ("only_backticks", "`".repeat(SIZE)),
        ("alternating_blank_lines", "x\n\n".repeat(SIZE / 3)),
    ];

    for (name, input) in cases {
        let (elapsed, (normalized, nodes)) = common::best_of(common::TIMING_SAMPLES, || {
            let escaped = markdown::escape(&input);
            let normalized = markdown::normalize_plain_text(&input);
            let nodes = markdown::to_nodes(&escaped, &DocumentLimits);
            (normalized, nodes)
        });

        assert!(elapsed.as_secs() < 5, "256 KiB case {name} took too long: {elapsed:?}");
        validate_nodes(nodes);
        let _ = normalized;
    }
}

#[test]
fn write_styled_runs_round_trip_edge_punctuation_and_neighbours() {
    let cases: Vec<(&str, Vec<Inline>)> = vec![
        (
            "leading_punct_after_word",
            vec![plain("warning"), styled("[E0001]", InlineStyle::BOLD)],
        ),
        (
            "trailing_punct_before_word",
            vec![styled("done.", InlineStyle::BOLD), plain("next")],
        ),
        (
            "punctuation_only_between_words",
            vec![
                plain("a"),
                styled("!!!", InlineStyle::BOLD),
                plain("b"),
                styled(":", InlineStyle::ITALIC),
                plain("c"),
                styled("~~", InlineStyle::STRIKETHROUGH),
                plain("d"),
            ],
        ),
        (
            "whitespace_only_between_words",
            vec![
                plain("a"),
                styled(" ", InlineStyle::BOLD),
                plain("b"),
                styled("\u{00A0}", InlineStyle::ITALIC | InlineStyle::STRIKETHROUGH),
                plain("c"),
            ],
        ),
        (
            "adjacent_styled_runs",
            vec![
                styled("bold", InlineStyle::BOLD),
                styled("italic", InlineStyle::ITALIC),
                styled("both", InlineStyle::BOLD | InlineStyle::ITALIC),
                styled("strike", InlineStyle::STRIKETHROUGH),
                styled(
                    "all",
                    InlineStyle::BOLD | InlineStyle::ITALIC | InlineStyle::STRIKETHROUGH,
                ),
            ],
        ),
        (
            "underscores_and_asterisks_inside_run",
            vec![
                plain("x"),
                styled("*a_b*", InlineStyle::BOLD),
                styled("_c*d_", InlineStyle::ITALIC),
                plain("y"),
            ],
        ),
        (
            "cjk_and_emoji_neighbours",
            vec![
                plain("日本語"),
                styled("「テスト」", InlineStyle::BOLD),
                plain("🦀"),
                styled("🦀!", InlineStyle::BOLD | InlineStyle::STRIKETHROUGH),
                plain("終"),
            ],
        ),
        (
            "styled_inside_links",
            vec![
                plain("see"),
                linked("[E0001]", InlineStyle::BOLD, "https://example.com/err"),
                linked(" ", InlineStyle::ITALIC, "https://example.com/sp"),
                linked(
                    "done.",
                    InlineStyle::BOLD | InlineStyle::STRIKETHROUGH,
                    "https://example.com/done",
                ),
                plain("next"),
            ],
        ),
        (
            "adjacent_code_runs",
            vec![
                styled("a", InlineStyle::CODE),
                styled("b", InlineStyle::CODE | InlineStyle::BOLD),
                linked("c", InlineStyle::CODE, "https://example.com/c"),
            ],
        ),
    ];

    for (name, runs) in cases {
        let md = write::paragraph(&runs);
        let nodes = markdown::to_nodes(&md, &DocumentLimits);
        assert_eq!(
            nodes,
            vec![Node::Paragraph(runs.clone())],
            "case {name} failed (md: {md:?})"
        );
        validate_nodes(nodes);
    }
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

#[test]
fn trust_parser_strips_disallowed_link_classes_to_plain_text() {
    let md = concat!(
        "[ok](HTTPS://example.com/ok) ",
        "[c1](<https://example.com/\u{0085}x>) ",
        "[bidi](<https://example.com/\u{202E}x>) ",
        "[zwsp](<https://example.com/\u{200B}x>) ",
        "[bom](<https://example.com/\u{FEFF}x>) ",
        "[ws](<https://example.com/a b>) ",
        "[nohost](<https:///etc/passwd>)"
    );
    let nodes = markdown::to_nodes(md, &DocumentLimits);
    assert_eq!(nodes.len(), 1);
    let Node::Paragraph(inlines) = &nodes[0] else {
        panic!("expected paragraph");
    };
    let linked_targets: Vec<(&str, &str)> = inlines
        .iter()
        .filter_map(|inline| inline.link.as_deref().map(|url| (inline.text.as_str(), url)))
        .collect();
    assert_eq!(linked_targets, vec![("ok", "HTTPS://example.com/ok")]);
    validate_nodes(nodes);
}
