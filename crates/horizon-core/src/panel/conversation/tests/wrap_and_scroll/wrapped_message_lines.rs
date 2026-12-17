//! Use the terminal's own wrap flags. The two spaces are part of the
//! 4,096-cell reader prefix, not part of the message text.

mod command_parts;

use std::time::{Duration, Instant};

use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, DocumentLimits, IncrementalDocumentBuilder, Node, document,
};

use super::super::super::{
    BlockLines, ConversationSource, ConversationWorker, FindQuery, PageRequestStatus, block_lines, count_matches,
};
use super::super::paging::{assert_contiguous_matches_one_shot, settle, step_update_and_settle};
use super::{ConversationScrollTracker, extract_terminal_lines, feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};

const READERS: [(AgentKind, &str, &str); 2] = [
    (AgentKind::Claude, "\x1b[1;2m❯ \x1b[0m", "⏺ "),
    (AgentKind::Codex, "\x1b[1;2m› \x1b[0m", "• "),
];

fn exchange(reader: (AgentKind, &str, &str), person: bool, body: &str) -> ConversationDocument {
    let (kind, prompt, answer) = reader;
    let terminal = make_mirror_terminal(42, 120, 16_384);
    let question = format!("{prompt}Start.");
    let reply = format!("{answer}Start.");
    let row = format!("  {body}");
    let tail = "  Finish.";
    if person {
        feed_lines(&terminal, &[&question, &row, tail, "", &reply]);
    } else {
        feed_lines(&terminal, &[&question, "", &reply, &row, tail]);
    }
    let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
    let doc = document::build(kind, &input, None);
    doc.validate().expect("bounded document");
    assert_eq!(doc.blocks.len(), 2);
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert!(matches!(doc.blocks[1].body, BlockBody::Agent(_)));
    assert!(doc.permission_prompt.is_none());
    assert!(doc.status.is_none());
    assert_eq!(doc.queued_previews, Vec::<String>::new());
    assert_eq!(doc.agent_sent_files, []);
    doc
}

fn assert_message(doc: &ConversationDocument, person: bool, expected: &str) {
    let mut lines = BlockLines::default();
    block_lines(&doc.blocks[usize::from(!person)], false, &mut lines);
    let text = lines.lines.join(" ");
    let actual = text
        .strip_prefix("Start. ")
        .and_then(|s| s.strip_suffix(" Finish."))
        .expect("both ends");
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

#[test]
fn both_speakers_keep_the_complete_line_in_both_readers() {
    for reader in READERS {
        for person in [true, false] {
            for length in [4094, 4095, 27_419] {
                let body = "x".repeat(length);
                assert_message(&exchange(reader, person, &body), person, &body);
            }
        }
    }
}

#[test]
fn wide_and_combining_characters_cross_cell_and_byte_limits() {
    for reader in READERS {
        for person in [true, false] {
            for body in [
                "山".repeat(4_201),
                "a\u{301}\u{302}".repeat(9_000),
                format!("{}  Z", "x".repeat(4092)),
            ] {
                assert_message(&exchange(reader, person, &body), person, &body);
            }
        }
    }
}

#[test]
fn later_parts_never_start_a_message_tool_or_prompt() {
    for reader in READERS {
        for person in [true, false] {
            for suffix in ["› Hello", "⏺ Hello", "• Ran echo demo", "❯ 1. Yes", "   a space"] {
                let body = format!("{}{suffix}", "x".repeat(4094));
                assert_message(&exchange(reader, person, &body), person, &body);
            }
        }
    }
}

#[test]
fn the_text_limit_is_visible_and_the_next_message_survives() {
    let body = "a\u{301}\u{302}\u{303}\u{304}".repeat(30_000);
    assert!(body.len() > DocumentLimits::MAX_TEXT_BYTES);
    for reader in READERS {
        for person in [true, false] {
            let doc = exchange(reader, person, &body);
            let mut lines = BlockLines::default();
            block_lines(&doc.blocks[usize::from(!person)], false, &mut lines);
            let text = lines.lines.join(" ");
            assert!(text.starts_with("Start. a"));
            assert!(text.len() <= DocumentLimits::MAX_TEXT_BYTES);
            assert!(
                text.ends_with("… [Text shortened. See Terminal.]"),
                "{:?} {}",
                reader.0,
                text.len()
            );
        }
    }
}

#[test]
fn continuation_text_cannot_supply_a_file_marker() {
    for reader in READERS {
        for person in [true, false] {
            for suffix in [
                " › [Image] /tmp/demo.png (2 KB)",
                " [file: /tmp/scene.pdf]",
                " ![view](/tmp/port.png)",
            ] {
                let body = format!("{}{suffix}", "x".repeat(4094));
                let doc = exchange(reader, person, &body);
                assert_message(&doc, person, &body);
                for block in &doc.blocks {
                    if let BlockBody::Agent(nodes) | BlockBody::Person(nodes) = &block.body {
                        assert!(!nodes.iter().any(|node| matches!(node, Node::Embed(_))), "{suffix}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_link_keeps_its_label_over_a_cell_boundary() {
    let url = "https://example.org/map";
    let label = url;
    let start = "x".repeat(4090);
    let linked = format!("{start}\x1b]8;;{url}\x1b\\{label}\x1b]8;;\x1b\\");
    for reader in READERS {
        for person in [true, false] {
            let doc = exchange(reader, person, &linked);
            assert_message(&doc, person, &format!("{start}{label}"));
            let (BlockBody::Agent(nodes) | BlockBody::Person(nodes)) = &doc.blocks[usize::from(!person)].body else {
                panic!("expected a message");
            };
            assert!(nodes.iter().any(|node| matches!(node, Node::Paragraph(inlines)
                if inlines.iter().any(|inline| inline.text == label && inline.link.as_deref() == Some(url)))));
        }
    }
}

#[test]
fn a_wrapped_code_line_keeps_its_indent_and_markers() {
    let code = format!("    {}› Hello", "a".repeat(27_419));
    for (kind, prompt, answer) in READERS {
        let terminal = make_mirror_terminal(42, 120, 16_384);
        feed_lines(
            &terminal,
            &[
                &format!("{prompt}Read"),
                "",
                &format!("{answer}~~~text"),
                &format!("  {code}"),
                "  ~~~",
                "  Done.",
            ],
        );
        let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
        let doc = document::build(kind, &input, None);
        doc.validate().expect("bounded document");
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected a reply");
        };
        assert!(
            nodes
                .iter()
                .any(|node| matches!(node, Node::Code { text, .. } if text.contains(&code))),
            "{kind:?}"
        );
    }
}

#[test]
fn a_change_only_after_the_prefix_invalidates_an_older_turn() {
    for (kind, prompt, answer) in READERS {
        let mut builder = IncrementalDocumentBuilder::new(kind);
        for suffix in ["Blue", "Gold"] {
            let terminal = make_mirror_terminal(42, 120, 16_384);
            let body = format!("{answer}{} {suffix}", "x".repeat(27_419));
            let question = format!("{prompt}Read");
            let reply = format!("{answer}Finish");
            feed_lines(&terminal, &[&question, "", &body, "", &question, "", &reply]);
            let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
            let doc = builder.build(&input);
            assert_eq!(doc.blocks.len(), 4);
            let mut lines = BlockLines::default();
            block_lines(&doc.blocks[1], false, &mut lines);
            assert!(lines.lines.join(" ").ends_with(suffix));
            assert_eq!(doc.blocks, document::build(kind, &input, None).blocks);
        }
    }
}

#[test]
fn older_pages_restore_the_same_long_message_once() {
    let worker = ConversationWorker::new();
    for ((kind, prompt, answer), panel) in READERS.into_iter().zip([PanelKind::Claude, PanelKind::Codex]) {
        let terminal = make_mirror_terminal(42, 200, 4096);
        let mut source = ConversationSource::new(PanelId(9_314), panel);
        let body = format!("{} Harbor light", "x".repeat(27_419));
        let question = format!("{prompt}Read");
        let reply = format!("{answer}Start.");
        let mut rows = vec![
            question.clone(),
            String::new(),
            reply.clone(),
            format!("  {body}"),
            "  Finish.".to_owned(),
        ];
        for _ in 0..145 {
            rows.extend([String::new(), question.clone(), String::new(), reply.clone()]);
        }
        let refs: Vec<_> = rows.iter().map(String::as_str).collect();
        feed_lines(&terminal, &refs);
        step_update_and_settle(&mut source, &terminal, &worker, &mut Instant::now());
        assert!(source.has_more_history_above());
        while source.request_older_page(&terminal, &worker) == PageRequestStatus::Scheduled {
            settle(&mut source, &worker);
        }
        assert_contiguous_matches_one_shot("long reply", kind, &terminal, &source);
        let view = source.history_view().expect("older messages");
        assert_message(&view.document, false, &body);
        let query = FindQuery::new("Harbor light", true).expect("search term");
        let matches = count_matches(&view.document, &query, false);
        assert_eq!(matches.by_role.iter().sum::<u32>(), 1);
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn the_style_budget_cannot_hide_the_end_of_a_long_reply() {
    let count = DocumentLimits::MAX_INLINES_PER_SPAN + 100;
    let body = format!("{}End.", "\x1b[1mhigh\x1b[0m tide ".repeat(count));
    let expected = format!("{}End.", "high tide ".repeat(count));
    for reader in READERS {
        assert_message(&exchange(reader, false, &body), false, &expected);
    }
}

#[test]
fn a_wrapped_reply_keeps_an_earlier_image_in_the_same_paragraph() {
    let body = format!("![Map](/tmp/map.png) {} ![New](/tmp/new.png)", "x".repeat(4094));
    for reader in READERS {
        let doc = exchange(reader, false, &body);
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("expected a reply");
        };
        let images = nodes
            .iter()
            .filter_map(|node| match node {
                Node::Embed(embed) => Some(embed.asset.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(images, ["/tmp/map.png"]);
    }
}

#[test]
fn a_wrapped_upload_before_the_long_line_still_has_its_original_name() {
    let upload = format!(
        "/home/reader/.cache/horizon/panel-files/node-{}/panel-{}/c35562cb-54e6-4081-a4c1-3d35c5a40001.png",
        "b".repeat(32),
        "a".repeat(64),
    );
    let (kind, prompt, answer) = READERS[1];
    let terminal = make_mirror_terminal(42, 120, 16_384);
    let first = format!("{prompt}{}", &upload[..80]);
    let second = format!("  {} Read {} [file: /tmp/scene.pdf]", &upload[80..], "a".repeat(5000));
    feed_lines(&terminal, &[&first, &second, "", &format!("{answer}Done.")]);
    let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
    let doc = document::build(kind, &input, None);
    doc.validate().expect("bounded document");
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("expected a message");
    };
    let images = nodes
        .iter()
        .filter_map(|node| match node {
            Node::Embed(embed) => Some(embed.asset.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(images, [upload.as_str()]);
}

fn reply_images(reader: (AgentKind, &str, &str), body: &str, quoted: bool) -> Vec<String> {
    let (kind, prompt, answer) = reader;
    let terminal = make_mirror_terminal(42, 120, 16_384);
    feed_lines(
        &terminal,
        &[
            &format!("{prompt}Read"),
            "",
            &format!("{answer}Start."),
            &format!("  {body}"),
        ],
    );
    let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
    let doc = document::build(kind, &input, None);
    doc.validate().expect("bounded document");
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("expected a reply");
    };
    let contents = if quoted {
        nodes
            .iter()
            .find_map(|node| match node {
                Node::Quote(inner) => Some(inner),
                _ => None,
            })
            .expect("quoted reply")
    } else {
        nodes
    };
    contents
        .iter()
        .filter_map(|node| match node {
            Node::Embed(embed) => Some(embed.asset.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_wrapped_quote_keeps_only_the_image_in_its_first_part() {
    for reader in READERS {
        for prefix in ["▎ ", "▎ **Bay** `day` "] {
            let body = format!("{prefix}![Map](/tmp/map.png) {} ![New](/tmp/new.png)", "x".repeat(4094));
            assert_eq!(reply_images(reader, &body, true), ["/tmp/map.png"], "{:?}", reader.0);
        }
    }
    let body = format!("> ![Map](/tmp/map.png) {} ![New](/tmp/new.png)", "x".repeat(4094));
    assert_eq!(reply_images(READERS[1], &body, true), ["/tmp/map.png"]);
}

#[test]
fn a_wrapped_reply_keeps_images_on_both_sides_of_a_sent_file() {
    let body = format!(
        "![Map](/tmp/map.png) › [pdf] /tmp/log.pdf (1KB) ![Sea](/tmp/sea.png) {} ![New](/tmp/new.png)",
        "x".repeat(4094),
    );
    for reader in READERS {
        assert_eq!(
            reply_images(reader, &body, false),
            ["/tmp/map.png", "/tmp/log.pdf", "/tmp/sea.png"],
            "{:?}",
            reader.0
        );
    }
}

fn wrapped_command(
    reader: (AgentKind, &str, &str),
    argument: &str,
    result: &str,
) -> horizon_conversation::reader::TerminalLines {
    let (kind, prompt, answer) = reader;
    let (header, output) = if kind == AgentKind::Claude {
        (format!("● Bash({argument})"), format!("  ⎿ {result}"))
    } else {
        (format!("• Ran {argument}"), format!("  └ {result}"))
    };
    let terminal = make_mirror_terminal(42, 120, 16_384);
    feed_lines(
        &terminal,
        &[
            &format!("{prompt}Inspect"),
            "",
            &header,
            &output,
            "",
            &format!("{answer}Done."),
        ],
    );
    extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default())
}

fn only_command(doc: &ConversationDocument) -> &horizon_conversation::ToolCall {
    doc.validate().expect("bounded document");
    assert_eq!(doc.blocks.len(), 3);
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert!(matches!(doc.blocks[2].body, BlockBody::Agent(_)));
    assert!(doc.permission_prompt.is_none());
    assert_eq!(doc.agent_sent_files, []);
    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("missing command");
    };
    assert_eq!(calls.len(), 1);
    &calls[0]
}

#[test]
fn wrapped_command_keeps_its_argument_and_output_in_live_and_older_pages() {
    for reader in READERS {
        let mut live = IncrementalDocumentBuilder::new(reader.0);
        let mut previous = None;
        for size in [4095, 4096, 4097, 27_419] {
            for suffix in ["Blue", "Gold"] {
                let argument = format!("{}  (港) {suffix}", "a".repeat(size));
                let output = format!("{}  👩‍🔬 {suffix}", "b".repeat(size));
                let input = wrapped_command(reader, &argument, &output);
                let full = document::build(reader.0, &input, previous.as_ref());
                let call = only_command(&full);
                assert_eq!(call.argument.len(), argument.len(), "{:?}", reader.0);
                assert_eq!(call.argument, argument);
                assert_eq!(call.preview, [output]);
                assert_eq!(live.build(&input), &full);
                assert_eq!(
                    horizon_conversation::build_paged_history(reader.0, &input, 4).blocks,
                    full.blocks
                );
                previous = Some(full);
            }
        }
    }
}

#[test]
fn wrapped_command_tails_are_text_only() {
    for reader in READERS {
        let argument = format!("{} show /tmp/map.png", "a".repeat(4090));
        let output = format!("{} Wrote /tmp/sea.png • Ran next", "b".repeat(4093));
        let input = wrapped_command(reader, &argument, &output);
        let doc = document::build(reader.0, &input, None);
        let call = only_command(&doc);
        assert!(call.argument.ends_with(" show /tmp/map.png"));
        assert!(call.preview[0].ends_with(" Wrote /tmp/sea.png • Ran next"));
    }
}

#[test]
fn wrapped_command_limit_is_visible_and_leaves_room_for_the_result() {
    let body = "a\u{301}\u{302}\u{303}\u{304}".repeat(30_000);
    for reader in READERS {
        let input = wrapped_command(reader, &body, "Done");
        let doc = document::build(reader.0, &input, None);
        let call = only_command(&doc);
        assert!(call.argument.ends_with("… [Text shortened. See Terminal.]"));
        assert_eq!(call.preview, ["Done"]);
        assert!(call.name.len() + call.argument.len() + "Done".len() <= DocumentLimits::MAX_TEXT_BYTES);
    }
}

#[test]
fn wrapped_command_budget_keeps_later_calls_and_fits_sync() {
    use horizon_sync_protocol::{ConversationFullReassembler, conversation_full_chunks_from_document};

    for (kind, prompt, answer) in READERS {
        // Combining marks take this group past the text budget within a 100,000-cell snapshot.
        let terminal = make_mirror_terminal(42, 120, 16_384);
        let mut rows = vec![format!("{prompt}Read."), String::new()];
        for index in 1..=8 {
            let argument = format!("arg-{index} {}", "x\u{301}\u{302}".repeat(5_000));
            let result = format!("out-{index} {}", "y\u{301}\u{302}".repeat(5_000));
            if kind == AgentKind::Claude {
                rows.push(format!("● Bash({argument})"));
                rows.push(format!("  ⎿ {result}"));
            } else {
                rows.push(format!("• Ran {argument}"));
                rows.push(format!("  └ {result}"));
            }
        }
        rows.push(format!("{answer}Done."));
        feed_lines(&terminal, &rows.iter().map(String::as_str).collect::<Vec<_>>());
        let input = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
        let doc = document::build(kind, &input, None);
        let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
            panic!("missing commands");
        };
        assert_eq!(calls.len(), 8);
        let mut bytes = 0;
        for (index, call) in (1..=8).zip(calls) {
            assert!(call.argument.starts_with(&format!("arg-{index} ")));
            assert_eq!(call.preview.len(), 1);
            assert!(call.preview[0].starts_with(&format!("out-{index} ")));
            bytes += call.name.len() + call.argument.len() + call.preview[0].len();
        }
        assert!(bytes <= DocumentLimits::MAX_TEXT_BYTES);
        assert!(calls[7].preview[0].ends_with("… [Text shortened. See Terminal.]"));
        let chunks = conversation_full_chunks_from_document("node-home", "p-probe", 1, 77, &doc).expect("bounded");
        let mut reassembler = ConversationFullReassembler::new();
        let mut received = None;
        for chunk in chunks {
            received = reassembler.push(chunk).expect("wire document");
        }
        assert_eq!(received, Some(doc));
    }
}

#[test]
fn wrapped_command_uses_the_last_parenthesis_even_after_leading_padding() {
    let argument = format!("{}tail)", "x".repeat(4_100));
    let input = wrapped_command(READERS[0], &format!("   {argument}"), "Done");
    let doc = document::build(AgentKind::Claude, &input, None);
    let call = only_command(&doc);
    assert_eq!(call.argument.len(), argument.len());
    assert_eq!(call.argument, argument);
}
