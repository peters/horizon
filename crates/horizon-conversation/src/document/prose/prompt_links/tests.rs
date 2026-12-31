use crate::document::{IncrementalDocumentBuilder, build, build_from_raw, build_paged_document};
use crate::reader::{TerminalLines, read};
use crate::{AgentKind, BlockBody, ConversationDocument, DocumentLimits, Inline, InlineStyle, Node};

const URL: &str = "https://example.org/orchard/fresh-apples-and-pears";

fn anchor(target: &str, label: &str) -> String {
    format!("\x1b]8;;{target}\x07{label}\x1b]8;;\x07")
}

fn inline(text: &str, link: Option<&str>) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: link.map(str::to_owned),
    }
}

fn prompt(text: &str) -> ConversationDocument {
    let line = format!("\x1b[1m\x1b[2m› \x1b[22m{text}\x1b[0m");
    let input = TerminalLines::from_raw_lines(0, [line.as_str(), "", "• Ready"]);
    let doc = build(AgentKind::Codex, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn person(runs: Vec<Inline>) -> BlockBody {
    BlockBody::Person(vec![Node::Paragraph(runs)])
}

#[test]
fn submitted_prompt_keeps_one_matching_https_link() {
    let linked = anchor(URL, URL);
    let capture = format!("\x1b[48;5;235m\x1b[1;2m› See {linked}\x1b[K\x1b[0m\r\n\r\n• Ready\r\n");
    let expected = person(vec![inline("See ", None), inline(URL, Some(URL))]);
    for cols in [60, 120] {
        let input = TerminalLines::from_raw_lines_cols(0, cols, capture.lines());
        let doc = build(AgentKind::Codex, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.blocks[0].body, expected);
        assert_eq!(
            doc.blocks[1].body,
            BlockBody::Agent(vec![Node::Paragraph(vec![inline("Ready", None)])])
        );
        assert_eq!(build_from_raw(&read(AgentKind::Codex, &input), None).blocks, doc.blocks);
        assert_eq!(
            build_paged_document(AgentKind::Codex, &input, 1).to_document().blocks,
            doc.blocks
        );
    }
}

#[test]
fn only_the_submitted_prompt_keeps_the_link_before_and_after_the_reply() {
    let linked = anchor(URL, URL);
    let draft = format!("\x1b[48;5;236m\x1b[1m› \x1b[22mSee {linked}\x1b[K\x1b[0m");
    let submitted = format!("\x1b[K\x1b[1m\x1b[2m› \x1b[22mSee {linked}\x1b[0m");
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let before = builder.build(&TerminalLines::from_raw_lines(0, [draft]));
    assert_eq!(before.blocks, []);
    let working = builder.build(&TerminalLines::from_raw_lines(0, [&submitted]));
    assert_eq!(working.blocks.len(), 1);
    let first = working.blocks[0].clone();
    assert_eq!(first.body, person(vec![inline("See ", None), inline(URL, Some(URL))]));
    let after = builder.build(&TerminalLines::from_raw_lines(0, [submitted.as_str(), "", "• Ready"]));
    assert_eq!(after.blocks.len(), 2);
    assert_eq!(after.blocks[0], first);
}

#[test]
fn explicit_rgb_prompt_keeps_the_link_only_after_submit() {
    let colors = "\x1b[38;2;238;238;238;48;2;68;68;68m";
    let linked = anchor(URL, URL);
    let row = format!("{colors}\x1b[K\x1b[1m\x1b[2m{colors}› \x1b[22mSee {linked}\x1b[39m\x1b[49m\x1b[0m");
    let draft = row.replace("\x1b[2m", "");
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let before = builder.build(&TerminalLines::from_raw_lines_cols(0, 120, [draft]));
    assert_eq!(before.blocks, []);
    let working = builder.build(&TerminalLines::from_raw_lines_cols(0, 120, [&row]));
    assert_eq!(working.blocks.len(), 1);
    let first = working.blocks[0].clone();
    assert_eq!(first.body, person(vec![inline("See ", None), inline(URL, Some(URL))]));
    let after = builder.build(&TerminalLines::from_raw_lines_cols(
        0,
        120,
        [row.as_str(), "", "• Ready"],
    ));
    assert_eq!(after.blocks.len(), 2);
    assert_eq!(after.blocks[0], first);
    assert_eq!(after.validate(), Ok(()));
}

#[test]
fn an_anchor_cannot_prove_an_ambiguous_rgb_prompt_was_submitted() {
    let linked = anchor(URL, URL);
    let row = format!("\x1b[1;2;38;2;238;238;238;48;2;68;68;68m› \x1b[22mSee {linked}\x1b[0m");
    for ambiguous in [
        row.replace("238;238;238", "40;120;230"),
        row.replace("68;68;68", "68;150;220"),
        row.replace(";48;2;68;68;68", ""),
        row.replace("\x1b[22m", ""),
        row.replace("\x1b[22m", "\x1b[22;39m"),
        row.replace("› ", "›\x1b[22m "),
    ] {
        let input = TerminalLines::from_raw_lines(0, [ambiguous.as_str(), "", "• Ready"]);
        let doc = build(AgentKind::Codex, &input, None);
        assert!(
            doc.blocks
                .iter()
                .all(|block| !matches!(block.body, BlockBody::Person(_)))
        );
    }
}

#[test]
fn prompt_links_require_an_exact_visible_https_target() {
    for (target, label) in [
        (URL, "orchard"),
        (URL, "https://example.org/orchard"),
        ("HTTPS://example.org", "https://example.org"),
        ("https://example.org/elsewhere", URL),
        ("http://example.org", "http://example.org"),
        ("file:note.txt", "file:note.txt"),
        ("javascript:void(0)", "javascript:void(0)"),
        ("https:///empty", "https:///empty"),
        ("https://example.org/a b", "https://example.org/a b"),
        ("https://example.org/\u{202e}x", "https://example.org/\u{202e}x"),
        ("https://example.org/ ", "https://example.org/"),
    ] {
        let doc = prompt(&format!("See {}", anchor(target, label)));
        assert_eq!(
            doc.blocks[0].body,
            person(vec![inline(&format!("See {label}"), None)]),
            "{target}"
        );
    }
}

#[test]
fn an_address_is_a_link_with_and_without_a_mark_and_markdown_stays_literal() {
    let prefix = format!("**α** `code` [plain]({URL}) (");
    let doc = prompt(&format!("{prefix}{}). <{URL}>.", anchor(URL, URL)));
    assert_eq!(
        doc.blocks[0].body,
        person(vec![
            inline(&prefix, None),
            inline(URL, Some(URL)),
            inline("). <", None),
            inline(URL, Some(URL)),
            inline(">.", None)
        ])
    );
}

#[test]
fn a_plain_address_in_a_prompt_is_a_link_for_each_agent() {
    for (kind, person_row, reply_row) in [
        (AgentKind::Agy, "\x1b[1;34m> See {}\x1b[0m", "  Ready"),
        (AgentKind::Claude, "❯ See {}", "● Ready"),
        (AgentKind::Codex, "\x1b[1;2m› \x1b[22mSee {}", "• Ready"),
    ] {
        let row = person_row.replace("{}", URL);
        let doc = build(
            kind,
            &TerminalLines::from_raw_lines(0, [row.as_str(), "", reply_row]),
            None,
        );
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(
            doc.blocks[0].body,
            person(vec![inline("See ", None), inline(URL, Some(URL))]),
            "{kind:?}"
        );
    }
}

#[test]
fn a_local_a_cut_or_an_incomplete_address_in_a_prompt_is_text() {
    for text in [
        "http://demo-hub:8846/#plan",
        "http://example.org/orchard",
        "https://example.org/orchard…",
        "https://example.org/a%20b",
        "see:https://example.org/orchard",
    ] {
        assert_eq!(prompt(text).blocks[0].body, person(vec![inline(text, None)]), "{text}");
    }

    // The program cut the address at the edge of the terminal.
    let head = format!("{URL}/from-the-old-garden-in-the-north");
    let rows = [
        &format!("\x1b[1m> {head}\x1b[0m"),
        "\x1b[1m  -and-west\x1b[0m",
        "",
        "  Ready",
    ];
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, rows), None);
    assert_eq!(
        doc.blocks[0].body,
        person(vec![inline(&format!("{head} -and-west"), None)])
    );
}

const PROMPT_FORMS: [(AgentKind, &str, &str); 3] = [
    (AgentKind::Agy, "> ", "  Ready"),
    (AgentKind::Claude, "❯ ", "● Ready"),
    (AgentKind::Codex, "› ", "• Ready"),
];

#[test]
fn an_address_that_a_wrap_cut_after_a_sign_is_text() {
    let head = format!("{URL}/from-the-old-garden-in-the-north/and-the-south");
    for (kind, mark, reply) in PROMPT_FORMS {
        for (above, below) in [("/index.", "html"), ("?", "bed=2"), ("/index.).", "Go")] {
            let rows = [&format!("{mark}See {head}{above}"), &format!("  {below}"), "", reply];
            let doc = build(kind, &TerminalLines::from_raw_lines(0, rows), None);
            assert_eq!(
                doc.blocks[0].body,
                person(vec![inline(&format!("See {head}{above} {below}"), None)]),
                "{kind:?}"
            );
        }
    }
}

#[test]
fn a_cut_address_after_a_wrapped_upload_path_is_text() {
    let upload = format!(
        "/home/demo/.local/state/horizon/panel-files/node-{}/panel-{}/01234567-0123-4123-8123-0123456789ab.png",
        "a".repeat(32),
        "b".repeat(64)
    );
    let (start, end) = upload.split_at(100);
    let head = format!("{URL}/from-the-old-garden-in-the-north/index");
    for (kind, mark, reply) in PROMPT_FORMS {
        let rows = [
            &format!("{mark}{start}"),
            &format!("  {end} {head}"),
            "  able.html",
            "",
            reply,
        ];
        let doc = build(kind, &TerminalLines::from_raw_lines(0, rows), None);
        let BlockBody::Person(nodes) = &doc.blocks[0].body else {
            panic!("a prompt: {:?}", doc.blocks);
        };
        let text = format!("{upload} {head} able.html");
        assert_eq!(nodes[0], Node::Paragraph(vec![inline(&text, None)]), "{kind:?}");
    }
}

#[test]
fn a_style_change_inside_the_label_does_not_split_the_link() {
    let url = "https://example.org/fruit?a=1&amp;b=(2)#top";
    let styled = url.replace("fruit", "\x1b[1mfruit\x1b[22m");
    let doc = prompt(&format!("{} and {}", anchor(url, &styled), anchor(URL, URL)));
    assert_eq!(
        doc.blocks[0].body,
        person(vec![
            inline(url, Some(url)),
            inline(" and ", None),
            inline(URL, Some(URL))
        ])
    );

    let longer = format!("{url}\x1b[1mx\x1b[22m");
    let mismatch = prompt(&anchor(url, &longer));
    assert_eq!(mismatch.blocks[0].body, person(vec![inline(&format!("{url}x"), None)]));
}

#[test]
fn prompt_links_on_both_sides_of_a_sent_file_stay_with_their_text() {
    let link = anchor(URL, URL);
    let doc = prompt(&format!("See {link} › [file] note.txt (12 B) then {link}"));
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("expected a person block");
    };
    let [Node::Paragraph(before), Node::Embed(embed), Node::Paragraph(after)] = nodes.as_slice() else {
        panic!("expected prompt text around a file, got {nodes:?}");
    };
    assert_eq!(embed.asset.as_str(), "note.txt");
    assert_eq!(before, &[inline("See ", None), inline(URL, Some(URL))]);
    assert_eq!(after, &[inline("then ", None), inline(URL, Some(URL))]);
    assert_eq!(doc.agent_sent_files, []);
}

#[test]
fn continuation_links_keep_their_byte_offsets_and_line_breaks() {
    let link = anchor(URL, URL);
    let input = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[1;2m› Résumé.\x1b[0m",
            &format!("  See {link}"),
            "",
            &format!("  {link} again"),
            "",
            "• Ready",
        ],
    );
    let doc = build(AgentKind::Codex, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(
        doc.blocks[0].body,
        BlockBody::Person(vec![
            Node::Paragraph(vec![inline("Résumé.\nSee ", None), inline(URL, Some(URL))]),
            Node::Paragraph(vec![inline(URL, Some(URL)), inline(" again", None)]),
        ])
    );
}

#[test]
fn the_inline_limit_leaves_the_rest_of_the_prompt_visible() {
    let count = DocumentLimits::MAX_INLINES_PER_SPAN / 2 + 1;
    let row = format!("  {}", anchor(URL, URL));
    let lines = std::iter::once("\x1b[1;2m› \x1b[22mSee")
        .chain(std::iter::repeat_n(row.as_str(), count))
        .chain(["  for details", "", "• Ready"]);
    let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()));
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("expected a person block");
    };
    let [Node::Paragraph(runs)] = nodes.as_slice() else {
        panic!("expected one paragraph");
    };
    assert!(runs.iter().any(|run| run.link.is_some()));
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    assert_eq!(text, format!("See{} for details", format!(" {URL}").repeat(count)));
}
