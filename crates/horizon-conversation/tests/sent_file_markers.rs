//! Property, matrix, negative reverse-leak, and limit tests for unified
//! sent-file marker recognition across prose extraction and `agent_sent_files`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::{build, build_from_raw};
use horizon_conversation::reader::layout::{CODE_MARK, QUOTE_BAR};
use horizon_conversation::reader::{RawBlock, RawBlockContent, RawDocument, RawParagraph, TerminalLines, read};
use horizon_conversation::{
    AgentKind, AssetRef, BlockBody, ConversationDocument, DocumentLimits, EmbedKind, Node, collect_agent_sent_files,
    embed_file_name,
};
use proptest::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct ManifestEntry {
    file: String,
    agent_kind: String,
    #[serde(default)]
    options: ManifestOptions,
}

#[derive(Default, Deserialize)]
struct ManifestOptions {
    #[serde(rename = "baseLineNo", default)]
    base_line_no: u64,
    #[serde(rename = "viewStateCols")]
    view_state_cols: Option<usize>,
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

fn parse_agent_kind(name: &str) -> Option<AgentKind> {
    match name {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "openCode" => Some(AgentKind::OpenCode),
        "agy" => Some(AgentKind::Agy),
        "kiloCode" => Some(AgentKind::KiloCode),
        "pi" => Some(AgentKind::Pi),
        "grok" => Some(AgentKind::Grok),
        _ => None,
    }
}

fn load_terminal_lines(file: &str, base_line: u64, view_state_cols: Option<usize>) -> TerminalLines {
    let path = fixtures_root().join("terminal").join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    if let Some(cols) = view_state_cols {
        TerminalLines::from_raw_lines_cols(base_line, cols, raw_lines)
    } else {
        TerminalLines::from_raw_lines(base_line, raw_lines)
    }
}

fn collect_agent_embed_assets(doc: &ConversationDocument) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, block) in doc.blocks.iter().enumerate() {
        let after_tool_run = idx > 0 && matches!(doc.blocks[idx - 1].body, BlockBody::ToolRun(_));
        if let BlockBody::Agent(nodes) = &block.body {
            let is_tool_embed_block =
                after_tool_run && !nodes.is_empty() && nodes.iter().all(|n| {
                    matches!(
                        n,
                        Node::Embed(e) if e.kind == EmbedKind::Image && e.fallback == embed_file_name(e.asset.as_str())
                    )
                });
            if is_tool_embed_block {
                continue;
            }
            for node in nodes {
                if let Node::Embed(embed) = node {
                    out.push(embed.asset.as_str().to_owned());
                }
            }
        }
    }
    out
}

fn collect_agent_paragraph_texts(doc: &ConversationDocument) -> Vec<String> {
    let mut out = Vec::new();
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Paragraph(inlines) = node {
                    assert!(!inlines.is_empty(), "agent paragraph must never be empty: {block:?}");
                    let text: String = inlines.iter().map(|i| i.text.as_str()).collect();
                    assert!(
                        !text.trim().is_empty(),
                        "agent paragraph must not be whitespace-only: {text:?}"
                    );
                    out.push(text);
                }
            }
        }
    }
    out
}

fn assert_no_marker_prose_for_sent_files(doc: &ConversationDocument, label: &str) {
    let paragraphs = collect_agent_paragraph_texts(doc);
    for asset in &doc.agent_sent_files {
        let needle_image = format!("[image] {} (", asset.as_str());
        let needle_file = format!("[file] {} (", asset.as_str());
        for para in &paragraphs {
            assert!(
                !para.contains(&needle_image) && !para.contains(&needle_file),
                "{label}: sent file {:?} remained in agent prose: {para:?}",
                asset.as_str()
            );
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum MarkerStyle {
    Plain,
    LinkFile,
    LinkHttps,
    NonBaseColor,
    Bold,
}

impl MarkerStyle {
    const ALL: [Self; 5] = [
        Self::Plain,
        Self::LinkFile,
        Self::LinkHttps,
        Self::NonBaseColor,
        Self::Bold,
    ];

    fn apply(self, text: &str) -> String {
        match self {
            Self::Plain => text.to_owned(),
            Self::LinkFile => format!("\x1b]8;;file:///home/demo/untrusted-link-target.bin\x07{text}\x1b]8;;\x07"),
            Self::LinkHttps => format!("\x1b]8;;https://example.com/untrusted-target\x07{text}\x1b]8;;\x07"),
            Self::NonBaseColor => format!("\x1b[36m{text}\x1b[0m"),
            Self::Bold => format!("\x1b[1m{text}\x1b[0m"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum MarkerPosition {
    Alone,
    TwoOnOneLine,
    WithProseBeforeAndAfter,
    WrappedOverTwoGridRows,
}

impl MarkerPosition {
    const ALL: [Self; 4] = [
        Self::Alone,
        Self::TwoOnOneLine,
        Self::WithProseBeforeAndAfter,
        Self::WrappedOverTwoGridRows,
    ];
}

#[derive(Clone, Copy, Debug)]
enum MarkerContainer {
    AgentProse,
    CodeBlock,
    Quote,
    PersonMessage,
    ToolOutput,
}

impl MarkerContainer {
    const ALL: [Self; 5] = [
        Self::AgentProse,
        Self::CodeBlock,
        Self::Quote,
        Self::PersonMessage,
        Self::ToolOutput,
    ];
}

fn build_position_rows(style: MarkerStyle, pos: MarkerPosition) -> (Vec<String>, Vec<&'static str>) {
    let m1 = "› [image] ~/work/out/tide-chart.png (328.8KB)";
    let m2 = "› [file] ~/work/out/tide-report.pdf (887 bytes)";
    match pos {
        MarkerPosition::Alone => (vec![style.apply(m1)], vec!["~/work/out/tide-chart.png"]),
        MarkerPosition::TwoOnOneLine => (
            vec![format!("{} {}", style.apply(m1), style.apply(m2))],
            vec!["~/work/out/tide-chart.png", "~/work/out/tide-report.pdf"],
        ),
        MarkerPosition::WithProseBeforeAndAfter => (
            vec![format!(
                "\x1b[1mSummary:\x1b[0m {} \x1b]8;;https://example.com/tides\x07details\x1b]8;;\x07",
                style.apply(m2)
            )],
            vec!["~/work/out/tide-report.pdf"],
        ),
        MarkerPosition::WrappedOverTwoGridRows => (
            vec![
                style.apply("› [image] ~/work/out/tide-chart.png (328.8KB) › [file]"),
                style.apply("~/work/out/tide-report.pdf (887 bytes)"),
            ],
            vec!["~/work/out/tide-chart.png", "~/work/out/tide-report.pdf"],
        ),
    }
}

#[test]
fn all_manifest_fixtures_satisfy_sent_file_equality_rule() {
    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON");
    assert!(
        entries.len() >= 162,
        "expected at least 162 manifest fixtures, got {}",
        entries.len()
    );

    for entry in &entries {
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let raw = match parse_agent_kind(&entry.agent_kind) {
            Some(kind) => read(kind, &input),
            None => RawDocument::no_conversation_form(),
        };
        let doc = build_from_raw(&raw, None);
        assert_eq!(doc.validate(), Ok(()), "fixture {} must validate", entry.file);

        let collected = collect_agent_sent_files(&raw);
        assert_eq!(
            doc.agent_sent_files, collected,
            "fixture {}: doc.agent_sent_files diverged from collect_agent_sent_files",
            entry.file
        );

        let agent_embeds: BTreeSet<String> = collect_agent_embed_assets(&doc).into_iter().collect();
        for asset in &doc.agent_sent_files {
            assert!(
                agent_embeds.contains(asset.as_str()),
                "fixture {}: sent file {:?} missing Node::Embed in BlockBody::Agent",
                entry.file,
                asset.as_str()
            );
        }
        assert_no_marker_prose_for_sent_files(&doc, &entry.file);
    }
}

fn build_container_doc(
    container: MarkerContainer,
    pos: MarkerPosition,
    rows: &[String],
) -> (RawDocument, ConversationDocument) {
    match container {
        MarkerContainer::AgentProse => {
            let mut lines = vec!["❯ Deliver files".to_owned()];
            for (idx, row) in rows.iter().enumerate() {
                if idx == 0 {
                    lines.push(format!("● {row}"));
                } else {
                    lines.push(format!("  {row}"));
                }
            }
            if matches!(pos, MarkerPosition::WrappedOverTwoGridRows) {
                lines.push(String::new());
                lines.push("  Done.".to_owned());
            }
            let raw = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
            let doc = build_from_raw(&raw, None);
            (raw, doc)
        }
        MarkerContainer::CodeBlock => {
            let text = rows
                .iter()
                .map(|row| format!("{CODE_MARK}{row}"))
                .collect::<Vec<_>>()
                .join("\n");
            let raw = RawDocument {
                has_conversation_form: true,
                blocks: vec![RawBlock {
                    id: 1,
                    content: RawBlockContent::Agent {
                        paragraphs: vec![RawParagraph::plain(text)],
                        is_monospace: false,
                    },
                }],
                status: None,
                permission_prompt: None,
            };
            let doc = build_from_raw(&raw, None);
            (raw, doc)
        }
        MarkerContainer::Quote => {
            let mut lines = vec!["❯ Quote markers".to_owned(), "● Quoted:".to_owned()];
            for row in rows {
                lines.push(format!("  {QUOTE_BAR} {row}"));
            }
            let raw = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
            let doc = build_from_raw(&raw, None);
            (raw, doc)
        }
        MarkerContainer::PersonMessage => {
            let mut lines = Vec::new();
            for (idx, row) in rows.iter().enumerate() {
                if idx == 0 {
                    lines.push(format!("❯ {row}"));
                } else {
                    lines.push(format!("  {row}"));
                }
            }
            lines.push("● Acknowledged.".to_owned());
            let raw = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
            let doc = build_from_raw(&raw, None);
            (raw, doc)
        }
        MarkerContainer::ToolOutput => {
            let mut lines = vec!["❯ Inspect output".to_owned(), "● Bash(cat delivered.log)".to_owned()];
            for (idx, row) in rows.iter().enumerate() {
                if idx == 0 {
                    lines.push(format!("  ⎿  {row}"));
                } else {
                    lines.push(format!("     {row}"));
                }
            }
            lines.push("● Finished.".to_owned());
            let raw = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
            let doc = build_from_raw(&raw, None);
            (raw, doc)
        }
    }
}

fn assert_agent_prose_case(label: &str, pos: MarkerPosition, doc: &ConversationDocument, expected_paths: &[&str]) {
    let expected_refs: Vec<AssetRef> = expected_paths.iter().copied().map(AssetRef::new).collect();
    assert_eq!(doc.agent_sent_files, expected_refs, "{label}: agent prose sent files");
    let expected_strings: Vec<String> = expected_paths.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        collect_agent_embed_assets(doc),
        expected_strings,
        "{label}: agent embeds"
    );

    if matches!(pos, MarkerPosition::Alone | MarkerPosition::TwoOnOneLine) {
        let paras = collect_agent_paragraph_texts(doc);
        assert!(
            paras.is_empty(),
            "{label}: marker-only line must leave no paragraphs, got {paras:?}"
        );
    }
    if matches!(pos, MarkerPosition::WithProseBeforeAndAfter) {
        let agent_nodes = doc
            .blocks
            .iter()
            .find_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .expect("agent block");
        let para_inlines: Vec<_> = agent_nodes
            .iter()
            .filter_map(|n| match n {
                Node::Paragraph(inlines) => Some(inlines.as_slice()),
                _ => None,
            })
            .collect();
        assert_eq!(
            para_inlines.len(),
            2,
            "{label}: expected before and after paragraphs: {para_inlines:?}"
        );
        assert!(
            para_inlines[0]
                .iter()
                .any(|i| i.text == "Summary:" && i.style.is_bold()),
            "{label}: prose before marker must keep bold styling: {:?}",
            para_inlines[0]
        );
        assert!(
            para_inlines[1]
                .iter()
                .any(|i| i.text == "details" && i.link.as_deref() == Some("https://example.com/tides")),
            "{label}: prose after marker must keep https link styling: {:?}",
            para_inlines[1]
        );
    }
}

#[test]
fn generated_matrix_markers_x_styles_x_positions_x_containers_satisfies_equality_rule() {
    for style in MarkerStyle::ALL {
        for pos in MarkerPosition::ALL {
            let (rows, expected_paths) = build_position_rows(style, pos);
            for container in MarkerContainer::ALL {
                let label = format!("style={style:?} pos={pos:?} container={container:?}");
                let (raw, doc) = build_container_doc(container, pos, &rows);

                assert_eq!(doc.validate(), Ok(()), "{label}: validate");
                assert_eq!(
                    doc.agent_sent_files,
                    collect_agent_sent_files(&raw),
                    "{label}: doc.agent_sent_files must equal collect_agent_sent_files"
                );
                assert_no_marker_prose_for_sent_files(&doc, &label);
                for asset in &doc.agent_sent_files {
                    assert!(
                        !asset.as_str().contains("untrusted"),
                        "{label}: untrusted link target entered agent_sent_files: {:?}",
                        asset.as_str()
                    );
                }

                match container {
                    MarkerContainer::AgentProse => assert_agent_prose_case(&label, pos, &doc, &expected_paths),
                    MarkerContainer::CodeBlock | MarkerContainer::Quote => {
                        assert!(doc.agent_sent_files.is_empty(), "{label}: no sent files");
                        assert!(collect_agent_embed_assets(&doc).is_empty(), "{label}: no embeds");
                    }
                    MarkerContainer::PersonMessage | MarkerContainer::ToolOutput => {
                        assert!(doc.agent_sent_files.is_empty(), "{label}: no sent files");
                    }
                }
            }
        }
    }
}

#[test]
fn negative_reverse_leak_containers_never_enter_agent_sent_files() {
    // 1. Bullet, ordered, and task list items in an agent message stay list text and never leak.
    let list_lines = [
        "❯ List marker examples",
        "● Examples:",
        "  - › [file] ~/work/out/bullet-leak.pdf (887 bytes)",
        "  • › [image] ~/work/out/dot-leak.png (328.8KB)",
        "  ◦ › [file] ~/work/out/circle-leak.pdf (1 byte)",
        "  1. › [file] ~/work/out/ordered-leak.pdf (887 bytes)",
        "  - [ ] › [file] ~/work/out/task-leak.pdf (887 bytes)",
        "  - [x] › [image] ~/work/out/done-leak.png (12KB)",
        "  - \x1b]8;;file:///home/demo/leak.pdf\x07› [file] ~/work/out/styled-list.pdf (887 bytes)\x1b]8;;\x07",
    ];
    let list_input = TerminalLines::from_raw_lines(0, list_lines);
    let list_raw = read(AgentKind::Claude, &list_input);
    let list_doc = build_from_raw(&list_raw, None);
    assert_eq!(list_doc.validate(), Ok(()));
    assert!(
        list_doc.agent_sent_files.is_empty(),
        "list items must never leak into agent_sent_files: {:?}",
        list_doc.agent_sent_files
    );
    assert!(collect_agent_sent_files(&list_raw).is_empty());
    assert!(collect_agent_embed_assets(&list_doc).is_empty());

    // 2. Code blocks (CODE_MARK, is_monospace, non-first-line CODE_MARK), quotes (QUOTE_BAR, >, │, ┃),
    //    pipe-prefixed paragraphs, tight backticks, person messages, and tool outputs never leak.
    let raw = RawDocument {
        has_conversation_form: true,
        blocks: vec![
            RawBlock {
                id: 1,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain("› [file] ~/work/out/person-leak.pdf (887 bytes)")],
                },
            },
            RawBlock {
                id: 2,
                content: RawBlockContent::Tool {
                    name: "Bash".to_owned(),
                    argument: "› [file] ~/work/out/tool-arg-leak.pdf (887 bytes)".to_owned(),
                    preview: String::new(),
                },
            },
            RawBlock {
                id: 3,
                content: RawBlockContent::Result {
                    plain_lines: vec!["› [file] ~/work/out/tool-res-leak.pdf (887 bytes)".to_owned()],
                    raw_lines: Vec::new(),
                },
            },
            RawBlock {
                id: 4,
                content: RawBlockContent::Agent {
                    paragraphs: vec![RawParagraph::plain("› [file] ~/work/out/mono-leak.pdf (887 bytes)")],
                    is_monospace: true,
                },
            },
            RawBlock {
                id: 5,
                content: RawBlockContent::Agent {
                    paragraphs: vec![
                        RawParagraph::plain(format!("{CODE_MARK}› [file] ~/work/out/code-mark.pdf (887 bytes)")),
                        RawParagraph::plain(format!(
                            "intro\n{CODE_MARK} › [file] ~/work/out/line2-code-mark.pdf (887 bytes)"
                        )),
                        RawParagraph::plain(format!("{QUOTE_BAR} › [file] ~/work/out/quote-bar.pdf (887 bytes)")),
                        RawParagraph::plain("> › [file] ~/work/out/ascii-quote.pdf (887 bytes)"),
                        RawParagraph::plain("│ › [file] ~/work/out/box-quote.pdf (887 bytes)"),
                        RawParagraph::plain("┃ › [file] ~/work/out/heavy-quote.pdf (887 bytes)"),
                        RawParagraph::plain("| col |\n› [file] ~/work/out/pipe-para.pdf (887 bytes)"),
                        RawParagraph::plain("Use `› [file] ~/work/out/backtick.pdf (887 bytes)` literally."),
                    ],
                    is_monospace: false,
                },
            },
        ],
        status: None,
        permission_prompt: None,
    };
    let doc = build_from_raw(&raw, None);
    assert_eq!(doc.validate(), Ok(()));
    assert!(
        doc.agent_sent_files.is_empty(),
        "negative containers must never leak into agent_sent_files: {:?}",
        doc.agent_sent_files
    );
    assert!(collect_agent_sent_files(&raw).is_empty());
    assert!(collect_agent_embed_assets(&doc).is_empty());
}

fn assert_per_block_sent_file_limits() {
    let mut line_20 = String::new();
    for i in 0..20usize {
        if i > 0 {
            line_20.push(' ');
        }
        let _ = write!(line_20, "› [file] ~/work/out/b-{i:02}.pdf ({} bytes)", i + 1);
    }
    let raw_20 = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Agent {
                paragraphs: vec![RawParagraph::plain(line_20)],
                is_monospace: false,
            },
        }],
        status: None,
        permission_prompt: None,
    };
    let doc_20 = build_from_raw(&raw_20, None);
    assert_eq!(doc_20.validate(), Ok(()));
    assert_eq!(doc_20.agent_sent_files.len(), DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    assert_eq!(doc_20.agent_sent_files, collect_agent_sent_files(&raw_20));
    assert_eq!(
        collect_agent_embed_assets(&doc_20).len(),
        DocumentLimits::MAX_EMBEDS_PER_BLOCK
    );
    assert_no_marker_prose_for_sent_files(&doc_20, "per_block_20");
    let remaining_prose_20 = collect_agent_paragraph_texts(&doc_20).join("\n");
    for i in DocumentLimits::MAX_EMBEDS_PER_BLOCK..20 {
        assert!(remaining_prose_20.contains(&format!("~/work/out/b-{i:02}.pdf")));
    }

    let mut md_paras = Vec::new();
    for i in 0..10usize {
        md_paras.push(RawParagraph::plain(format!("![pic {i}](shots/md-{i:02}.png)")));
    }
    for i in 0..10usize {
        md_paras.push(RawParagraph::plain(format!(
            "› [file] ~/work/out/mixed-{i:02}.pdf (10 bytes)"
        )));
    }
    let raw_mixed = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Agent {
                paragraphs: md_paras,
                is_monospace: false,
            },
        }],
        status: None,
        permission_prompt: None,
    };
    let doc_mixed = build_from_raw(&raw_mixed, None);
    assert_eq!(doc_mixed.validate(), Ok(()));
    assert_eq!(doc_mixed.agent_sent_files.len(), 6);
    assert_eq!(doc_mixed.agent_sent_files, collect_agent_sent_files(&raw_mixed));
    assert_eq!(
        collect_agent_embed_assets(&doc_mixed).len(),
        DocumentLimits::MAX_EMBEDS_PER_BLOCK
    );
    assert_no_marker_prose_for_sent_files(&doc_mixed, "mixed_md_and_sent");
    let mixed_prose = collect_agent_paragraph_texts(&doc_mixed).join("\n");
    for i in 6..10usize {
        assert!(mixed_prose.contains(&format!("~/work/out/mixed-{i:02}.pdf")));
    }
}

fn assert_same_line_and_per_document_sent_file_limits() {
    let mut same_line = String::new();
    for i in 0..DocumentLimits::MAX_EMBEDS_PER_BLOCK {
        let _ = write!(same_line, "![m{i}](shots/s-{i:02}.png) ");
    }
    same_line.push_str("› [file] ~/work/out/after-16-md.pdf (887 bytes)");
    let raw_same_line = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Agent {
                paragraphs: vec![RawParagraph::plain(same_line)],
                is_monospace: false,
            },
        }],
        status: None,
        permission_prompt: None,
    };
    let doc_same_line = build_from_raw(&raw_same_line, None);
    assert_eq!(doc_same_line.validate(), Ok(()));
    assert!(doc_same_line.agent_sent_files.is_empty());
    assert!(collect_agent_sent_files(&raw_same_line).is_empty());
    let same_line_prose = collect_agent_paragraph_texts(&doc_same_line).join("\n");
    assert!(same_line_prose.contains("› [file] ~/work/out/after-16-md.pdf (887 bytes)"));

    let mut blocks = Vec::new();
    for b in 0..32u64 {
        let count = if b < 31 { 16 } else { 14 };
        let mut text = String::new();
        for j in 0..count {
            let _ = write!(text, "@shots/p-{b:02}-{j:02}.png ");
        }
        blocks.push(RawBlock {
            id: b,
            content: RawBlockContent::Person {
                paragraphs: vec![RawParagraph::plain(text)],
            },
        });
    }
    blocks.push(RawBlock {
        id: 100,
        content: RawBlockContent::Agent {
            paragraphs: (0..5usize)
                .map(|i| RawParagraph::plain(format!("› [file] ~/work/out/doccap-{i}.pdf (887 bytes)")))
                .collect(),
            is_monospace: false,
        },
    });
    let raw_doc_cap = RawDocument {
        has_conversation_form: true,
        blocks,
        status: None,
        permission_prompt: None,
    };
    let doc_cap = build_from_raw(&raw_doc_cap, None);
    assert_eq!(doc_cap.validate(), Ok(()));
    assert_eq!(
        doc_cap.agent_sent_files,
        vec![
            AssetRef::new("~/work/out/doccap-0.pdf"),
            AssetRef::new("~/work/out/doccap-1.pdf"),
        ]
    );
    assert_eq!(doc_cap.agent_sent_files, collect_agent_sent_files(&raw_doc_cap));
    assert_eq!(
        collect_agent_embed_assets(&doc_cap),
        vec![
            "~/work/out/doccap-0.pdf".to_owned(),
            "~/work/out/doccap-1.pdf".to_owned(),
        ]
    );
    assert_no_marker_prose_for_sent_files(&doc_cap, "doc_cap_512");
    let cap_prose = collect_agent_paragraph_texts(&doc_cap).join("\n");
    for i in 2..5usize {
        assert!(cap_prose.contains(&format!("~/work/out/doccap-{i}.pdf")));
    }
}

#[test]
fn sent_file_embed_limits_match_prose_removal_and_agent_sent_files() {
    assert_per_block_sent_file_limits();
    assert_same_line_and_per_document_sent_file_limits();
}

#[test]
fn owner_styled_two_marker_line_gives_two_files_and_no_prose() {
    for style in MarkerStyle::ALL {
        let line = format!(
            "● {} {}",
            style.apply("› [image] ~/work/out/tide-chart.png (328.8KB)"),
            style.apply("› [file] ~/work/out/tide-report.pdf (887 bytes)"),
        );
        let input = TerminalLines::from_raw_lines(0, ["❯ Deliver both files", line.as_str()]);
        let raw = read(AgentKind::Claude, &input);
        let doc = build_from_raw(&raw, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(
            doc.agent_sent_files,
            vec![
                AssetRef::new("~/work/out/tide-chart.png"),
                AssetRef::new("~/work/out/tide-report.pdf"),
            ],
            "style={style:?}"
        );
        assert_eq!(collect_agent_sent_files(&raw), doc.agent_sent_files);
        let agent_nodes = doc
            .blocks
            .iter()
            .find_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .expect("agent block");
        let embeds: Vec<_> = agent_nodes
            .iter()
            .filter_map(|n| match n {
                Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone(), e.fallback.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            embeds,
            vec![
                ("~/work/out/tide-chart.png", EmbedKind::Image, "328.8KB"),
                (
                    "~/work/out/tide-report.pdf",
                    EmbedKind::Other("pdf".to_owned()),
                    "887 bytes",
                ),
            ],
            "style={style:?}"
        );
        assert!(
            !agent_nodes.iter().any(|n| matches!(n, Node::Paragraph(_))),
            "style={style:?}: expected zero prose paragraphs, got {agent_nodes:?}"
        );
    }
}

fn style_strategy() -> impl Strategy<Value = MarkerStyle> {
    prop_oneof![
        Just(MarkerStyle::Plain),
        Just(MarkerStyle::LinkFile),
        Just(MarkerStyle::LinkHttps),
        Just(MarkerStyle::NonBaseColor),
        Just(MarkerStyle::Bold),
    ]
}

fn position_strategy() -> impl Strategy<Value = MarkerPosition> {
    prop_oneof![
        Just(MarkerPosition::Alone),
        Just(MarkerPosition::TwoOnOneLine),
        Just(MarkerPosition::WithProseBeforeAndAfter),
        Just(MarkerPosition::WrappedOverTwoGridRows),
    ]
}

fn container_strategy() -> impl Strategy<Value = MarkerContainer> {
    prop_oneof![
        Just(MarkerContainer::AgentProse),
        Just(MarkerContainer::CodeBlock),
        Just(MarkerContainer::Quote),
        Just(MarkerContainer::PersonMessage),
        Just(MarkerContainer::ToolOutput),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn prop_sent_file_markers_equality_across_styles_positions_and_containers(
        turns in prop::collection::vec((style_strategy(), position_strategy(), container_strategy(), any::<bool>()), 1..6),
        use_byte_singular in any::<bool>(),
    ) {
        let mut lines = Vec::new();
        let mut expected_agent_paths: Vec<String> = Vec::new();

        for (turn_idx, (style, pos, container, with_prefix_prose)) in turns.into_iter().enumerate() {
            let p1 = format!("~/work/out/gen-{turn_idx}-pic.png");
            let p2 = format!("~/work/out/gen-{turn_idx}-doc.pdf");
            let size2 = if use_byte_singular { "1 byte" } else { "887 bytes" };
            let m1 = format!("› [image] {p1} (328.8KB)");
            let m2 = format!("› [file] {p2} ({size2})");

            let (rows, paths): (Vec<String>, Vec<String>) = match pos {
                MarkerPosition::Alone => (vec![style.apply(&m1)], vec![p1]),
                MarkerPosition::TwoOnOneLine => (
                    vec![format!("{} {}", style.apply(&m1), style.apply(&m2))],
                    vec![p1, p2],
                ),
                MarkerPosition::WithProseBeforeAndAfter => (
                    vec![format!(
                        "\x1b[1mLead {turn_idx}:\x1b[0m {} \x1b]8;;https://example.com/{turn_idx}\x07ref\x1b]8;;\x07",
                        style.apply(&m2)
                    )],
                    vec![p2],
                ),
                MarkerPosition::WrappedOverTwoGridRows => (
                    vec![
                        style.apply(&format!("› [image] {p1} (328.8KB) › [file]")),
                        style.apply(&format!("{p2} ({size2})")),
                    ],
                    vec![p1, p2],
                ),
            };

            match container {
                MarkerContainer::AgentProse => {
                    lines.push(format!("❯ Turn {turn_idx}"));
                    if with_prefix_prose {
                        lines.push(format!("● Intro {turn_idx}:"));
                        for row in &rows {
                            lines.push(format!("  {row}"));
                        }
                    } else {
                        for (idx, row) in rows.iter().enumerate() {
                            if idx == 0 {
                                lines.push(format!("● {row}"));
                            } else {
                                lines.push(format!("  {row}"));
                            }
                        }
                    }
                    lines.push(String::new());
                    lines.push(format!("  Footer {turn_idx}."));
                    expected_agent_paths.extend(paths);
                }
                MarkerContainer::CodeBlock => {
                    lines.push(format!("❯ Code turn {turn_idx}"));
                    lines.push("● Snippet:".to_owned());
                    lines.push(String::new());
                    for row in &rows {
                        // Two distinct non-base colors on indented code lines trigger CODE_MARK.
                        lines.push(format!("  \x1b[94mlet\x1b[39m \x1b[31m\"{row}\"\x1b[39m;"));
                        lines.push(format!("  \x1b[94mlet\x1b[39m \x1b[31m\"next_{turn_idx}\"\x1b[39m;"));
                    }
                }
                MarkerContainer::Quote => {
                    lines.push(format!("❯ Quote turn {turn_idx}"));
                    lines.push("● Quoted:".to_owned());
                    for row in &rows {
                        lines.push(format!("  {QUOTE_BAR} {row}"));
                    }
                }
                MarkerContainer::PersonMessage => {
                    for (idx, row) in rows.iter().enumerate() {
                        if idx == 0 {
                            lines.push(format!("❯ {row}"));
                        } else {
                            lines.push(format!("  {row}"));
                        }
                    }
                    lines.push(format!("● Received {turn_idx}."));
                }
                MarkerContainer::ToolOutput => {
                    lines.push(format!("❯ Tool turn {turn_idx}"));
                    lines.push(format!("● Bash(cat log-{turn_idx}.txt)"));
                    for (idx, row) in rows.iter().enumerate() {
                        if idx == 0 {
                            lines.push(format!("  ⎿  {row}"));
                        } else {
                            lines.push(format!("     {row}"));
                        }
                    }
                    lines.push(format!("● Done {turn_idx}."));
                }
            }
            lines.push(String::new());
        }

        let input = TerminalLines::from_raw_lines(0, &lines);
        let raw = read(AgentKind::Claude, &input);
        let doc = build(AgentKind::Claude, &input, None);
        prop_assert_eq!(doc.validate(), Ok(()));
        prop_assert_eq!(&doc.agent_sent_files, &collect_agent_sent_files(&raw));

        let expected_set: BTreeSet<String> = expected_agent_paths.into_iter().collect();
        let actual_sent_set: BTreeSet<String> = doc
            .agent_sent_files
            .iter()
            .map(|a| a.as_str().to_owned())
            .collect();
        prop_assert_eq!(&actual_sent_set, &expected_set);

        let agent_embed_set: BTreeSet<String> = collect_agent_embed_assets(&doc).into_iter().collect();
        prop_assert_eq!(&agent_embed_set, &actual_sent_set);

        // No sent-file marker text remains in agent prose for any path in agent_sent_files.
        for para in collect_agent_paragraph_texts(&doc) {
            for path in &actual_sent_set {
                let needle_img = format!("[image] {path} (");
                let needle_file = format!("[file] {path} (");
                prop_assert!(
                    !para.contains(&needle_img) && !para.contains(&needle_file),
                    "sent file {path:?} remained in prose: {para:?}"
                );
            }
        }
    }
}
