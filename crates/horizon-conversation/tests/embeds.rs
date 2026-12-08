use std::fmt::Write as _;

use horizon_conversation::document::{build, build_from_raw};
use horizon_conversation::reader::{RawBlock, RawBlockContent, RawDocument, RawParagraph, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, DocumentLimits, Embed, Node, SentFileSegment, ToolCall, collect_agent_sent_files,
    embed_from_markdown_image, find_embeds_in_attached_markers, find_embeds_in_tool_call, is_forbidden_asset_char,
    split_sent_file_markers_in_line,
};
use proptest::prelude::*;

fn assert_embed_bounds(embed: &Embed) {
    assert!(
        embed.asset.as_str().len() <= DocumentLimits::MAX_ASSET_REF_BYTES,
        "asset ref exceeds limit: {} bytes",
        embed.asset.as_str().len()
    );
    assert!(
        embed.fallback.len() <= DocumentLimits::MAX_TEXT_BYTES,
        "fallback exceeds limit: {} bytes",
        embed.fallback.len()
    );
}

fn assert_embed_valid(embed: &Embed) {
    assert_embed_bounds(embed);
    assert!(
        !embed.asset.as_str().chars().any(is_forbidden_asset_char),
        "emitted embed asset contains forbidden char: {:?}",
        embed.asset.as_str()
    );
}

#[test]
fn sent_file_marker_multibyte_size_group_regression_conv12_conv35() {
    let line = "› [Image] a.png (éééééééééééééééééééé)";
    let segs = split_sent_file_markers_in_line(line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    assert_eq!(segs, vec![SentFileSegment::Prose(line)]);

    let terminal_lines = [format!("❯ {line}"), format!("● {line}")];
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, &terminal_lines),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.has_conversation_form);

    let raw = RawDocument {
        has_conversation_form: true,
        blocks: vec![
            RawBlock {
                id: 1,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain(line.to_owned())],
                },
            },
            RawBlock {
                id: 2,
                content: RawBlockContent::Agent {
                    paragraphs: vec![RawParagraph::plain(line.to_owned())],
                    is_monospace: false,
                },
            },
        ],
        status: None,
        permission_prompt: None,
    };
    let from_raw = build_from_raw(&raw, None);
    assert_eq!(from_raw.validate(), Ok(()));
    assert!(collect_agent_sent_files(&raw).is_empty());
}

#[test]
fn multibyte_char_straddling_size_group_window_never_panics() {
    for ch in ['é', '€', '›', '🦀'] {
        let ch_len = ch.len_utf8();
        for pad in 0..=ch_len {
            let prefix = "x".repeat(pad);
            let filler = ch.to_string().repeat(20);
            for suffix in ["", ")", " (12KB)"] {
                let line = format!("› [Image] a.png ({prefix}{filler}{suffix}");
                let segs = split_sent_file_markers_in_line(&line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
                for seg in &segs {
                    if let SentFileSegment::Embed(e) = seg {
                        assert_embed_valid(e);
                    }
                }
                let doc = build(
                    AgentKind::Claude,
                    &TerminalLines::from_raw_lines(0, [format!("❯ {line}"), format!("● {line}")]),
                    None,
                );
                assert_eq!(doc.validate(), Ok(()));
            }
        }
    }
}

#[test]
fn multibyte_char_straddling_path_and_window_byte_limits_never_panics() {
    for target_len in [
        DocumentLimits::MAX_ASSET_REF_BYTES,
        DocumentLimits::MAX_ASSET_REF_BYTES + 64,
    ] {
        for ch in ['é', '中', '🦀'] {
            let ch_len = ch.len_utf8();
            for offset in 0..=ch_len {
                let base_bytes = target_len.saturating_sub(offset + 4);
                let repeat_count = base_bytes / ch_len + 2;
                let long_stem = ch.to_string().repeat(repeat_count);
                let path = format!("{}{long_stem}.png", "a".repeat(offset));
                let marker_line = format!("› [image] {path} (12KB)");
                let segs = split_sent_file_markers_in_line(&marker_line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
                for seg in &segs {
                    if let SentFileSegment::Embed(e) = seg {
                        assert_embed_valid(e);
                    }
                }
                let attached = format!("@{path} [file: {path}]");
                for e in find_embeds_in_attached_markers(AgentKind::Claude, &attached, 16) {
                    assert_embed_valid(&e);
                }
                if let Some(e) = embed_from_markdown_image(&path, &long_stem) {
                    assert_embed_valid(&e);
                }
                if let Some(e) = embed_from_markdown_image(&format!("asset:{path}"), &long_stem) {
                    assert_embed_valid(&e);
                }
            }
        }
    }
}

#[test]
fn multibyte_char_straddling_kind_word_and_marker_count_limits_never_panics() {
    for ch in ['é', '🦀'] {
        for ascii_len in [0, 31, 32, 33] {
            let kind_word = format!("{}{ch}", "a".repeat(ascii_len));
            let line = format!("› [{kind_word}] shots/a.png (12KB)");
            let segs = split_sent_file_markers_in_line(&line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
            assert_eq!(segs, vec![SentFileSegment::Prose(line.as_str())]);
        }
    }

    let mut many_markers = String::new();
    for i in 0..(DocumentLimits::MAX_EMBEDS_PER_BLOCK + 5) {
        let _ = write!(many_markers, "› [image] shots/bilde-øå-{i:02}-🦀.png (12KB) ");
    }
    many_markers.push_str("trailing éééé🦀");
    let segs = split_sent_file_markers_in_line(&many_markers, usize::MAX);
    let embeds: Vec<&Embed> = segs
        .iter()
        .filter_map(|s| match s {
            SentFileSegment::Embed(e) => Some(e),
            SentFileSegment::Prose(_) => None,
        })
        .collect();
    assert_eq!(embeds.len(), DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    for e in embeds {
        assert_embed_valid(e);
    }
}

#[test]
fn multibyte_char_straddling_line_byte_limit_never_panics() {
    for pad in 0..=4 {
        let count = (DocumentLimits::MAX_TEXT_BYTES / 4) + 8;
        let big_alt = format!("{}{}", "x".repeat(pad), "🦀".repeat(count));
        let embed = embed_from_markdown_image("shots/a.png", &big_alt).expect("valid local image");
        assert_embed_valid(&embed);
        assert!(embed.fallback.len() <= DocumentLimits::MAX_TEXT_BYTES);

        let big_line = format!("› [image] shots/a.png (12KB) {big_alt}");
        let segs = split_sent_file_markers_in_line(&big_line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert!(segs.iter().any(|s| matches!(s, SentFileSegment::Embed(_))));
        let raw = RawDocument {
            has_conversation_form: true,
            blocks: vec![
                RawBlock {
                    id: 1,
                    content: RawBlockContent::Person {
                        paragraphs: vec![RawParagraph::plain(big_line.clone())],
                    },
                },
                RawBlock {
                    id: 2,
                    content: RawBlockContent::Agent {
                        paragraphs: vec![RawParagraph::plain(big_line)],
                        is_monospace: false,
                    },
                },
            ],
            status: None,
            permission_prompt: None,
        };
        let doc = build_from_raw(&raw, None);
        assert_eq!(doc.validate(), Ok(()));
    }
}

fn unicode_atom() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("é".to_owned()),
        Just("ø".to_owned()),
        Just("€".to_owned()),
        Just("中".to_owned()),
        Just("🦀".to_owned()),
        Just("e\u{0301}".to_owned()),
        Just("a\u{030A}".to_owned()),
        Just("\u{0300}".to_owned()),
        Just("\u{202E}".to_owned()),
        Just("\u{200B}".to_owned()),
        Just("\u{200F}".to_owned()),
        Just("\u{2066}".to_owned()),
        Just("\u{FEFF}".to_owned()),
        Just("\x00".to_owned()),
        Just("\x07".to_owned()),
        Just("\x1b[31m".to_owned()),
        Just("\x7f".to_owned()),
        Just("›".to_owned()),
        Just("[".to_owned()),
        Just("]".to_owned()),
        Just("(".to_owned()),
        Just(")".to_owned()),
        Just("!".to_owned()),
        Just("@".to_owned()),
        Just("'".to_owned()),
        Just("\"".to_owned()),
        Just("<".to_owned()),
        Just(">".to_owned()),
        Just(".".to_owned()),
        Just("/".to_owned()),
        Just(" ".to_owned()),
        Just("\t".to_owned()),
        Just("a".to_owned()),
        Just("12KB".to_owned()),
        Just(".png".to_owned()),
        any::<char>()
            .prop_filter("no newline inside single line", |&c| c != '\n' && c != '\r')
            .prop_map(|c| c.to_string()),
    ]
}

fn unicode_chunk(max_atoms: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(unicode_atom(), 0..=max_atoms).prop_map(|parts| parts.concat())
}

fn length_bias() -> impl Strategy<Value = usize> {
    prop_oneof![
        Just(0usize),
        Just(1usize),
        Just(15usize),
        Just(31usize),
        Just(32usize),
        Just(33usize),
        Just(63usize),
        Just(64usize),
        Just(511usize),
        Just(512usize),
        Just(513usize),
        Just(575usize),
        Just(576usize),
    ]
}

fn pad_to_approx_bytes(base: &str, target_bytes: usize, filler: &str) -> String {
    if target_bytes == 0 || base.len() >= target_bytes || filler.is_empty() {
        return base.to_owned();
    }
    let mut out = base.to_owned();
    while out.len() < target_bytes {
        out.push_str(filler);
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn random_unicode_in_marker_positions_never_panics_and_validates(
        before in unicode_chunk(6),
        use_chevron in any::<bool>(),
        in_bracket in unicode_chunk(6),
        in_path in unicode_chunk(8),
        in_size in unicode_chunk(8),
        after in unicode_chunk(6),
        path_target in length_bias(),
        size_target in prop_oneof![Just(0usize), Just(30usize), Just(31usize), Just(32usize), Just(33usize)],
        filler in prop_oneof![Just("é"), Just("€"), Just("🦀"), Just("e\u{0301}"), Just("a")],
    ) {
        let padded_path = pad_to_approx_bytes(&in_path, path_target, filler);
        let padded_size = pad_to_approx_bytes(&in_size, size_target, filler);
        let chevron = if use_chevron { "› " } else { "" };

        let marker_line = format!("{before}{chevron}[{in_bracket}] {padded_path} ({padded_size}){after}");
        let md_line = format!("{before}![{in_bracket}]({padded_path}){after}");
        let attach_line = format!("{before}@{padded_path} [file: {padded_path}]{after}");

        // 1. Direct embed finder calls.
        let segs = split_sent_file_markers_in_line(&marker_line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        let mut embed_count = 0usize;
        for seg in &segs {
            if let SentFileSegment::Embed(e) = seg {
                embed_count += 1;
                assert_embed_valid(e);
            }
        }
        prop_assert!(embed_count <= DocumentLimits::MAX_EMBEDS_PER_BLOCK);

        for e in find_embeds_in_attached_markers(AgentKind::Claude, &attach_line, DocumentLimits::MAX_EMBEDS_PER_BLOCK) {
            assert_embed_valid(&e);
        }
        let call = ToolCall {
            name: "Bash".to_owned(),
            argument: marker_line.clone(),
            preview: vec![marker_line.clone(), attach_line.clone()],
        };
        for e in find_embeds_in_tool_call(&call, DocumentLimits::MAX_EMBEDS_PER_BLOCK) {
            assert_embed_valid(&e);
        }
        if let Some(e) = embed_from_markdown_image(&padded_path, &in_bracket) {
            assert_embed_bounds(&e);
        }

        // 2. Full document::build for person and agent blocks across reader families.
        for (kind, person_prefix, agent_prefix) in [
            (AgentKind::Claude, "❯ ", "● "),
            (AgentKind::Codex, "› ", "• "),
        ] {
            let terminal = TerminalLines::from_raw_lines(
                0,
                [
                    format!("{person_prefix}{marker_line}"),
                    format!("{agent_prefix}{marker_line}"),
                    format!("{agent_prefix}{md_line}"),
                ],
            );
            let doc = build(kind, &terminal, None);
            prop_assert_eq!(doc.validate(), Ok(()));
        }

        // 3. document::build_from_raw for person and agent blocks + collect_agent_sent_files.
        let raw = RawDocument {
            has_conversation_form: true,
            blocks: vec![
                RawBlock {
                    id: 1,
                    content: RawBlockContent::Person {
                        paragraphs: vec![
                            RawParagraph::plain(marker_line.clone()),
                            RawParagraph::plain(attach_line),
                        ],
                    },
                },
                RawBlock {
                    id: 2,
                    content: RawBlockContent::Agent {
                        paragraphs: vec![
                            RawParagraph::plain(marker_line),
                            RawParagraph::plain(md_line),
                        ],
                        is_monospace: false,
                    },
                },
            ],
            status: None,
            permission_prompt: None,
        };
        let from_raw = build_from_raw(&raw, None);
        prop_assert_eq!(from_raw.validate(), Ok(()));
        for block in &from_raw.blocks {
            if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
                for node in nodes {
                    if let Node::Embed(e) = node {
                        assert_embed_valid(e);
                    }
                }
            }
        }
        let sent = collect_agent_sent_files(&raw);
        prop_assert!(sent.len() <= DocumentLimits::MAX_EMBEDS_PER_DOCUMENT);
    }
}
