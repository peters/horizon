//! CONV-32. One visual line break must not rename a submitted upload.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, AssetRef, BlockBody, ConversationDocument, DocumentLimits, IncrementalDocumentBuilder, Node, ToolCall,
    find_embeds_in_tool_call,
};

fn upload(n: usize, extension: &str) -> String {
    format!(
        "/home/reader/.cache/horizon/panel-files/node-{}/panel-{}/c35562cb-54e6-4081-a4c1-3d35c5a4{n:04}.{extension}",
        "b".repeat(32),
        "a".repeat(64),
    )
}

fn render(prompt: &str) -> TerminalLines {
    let screen = format!("• Ready.\n\n› {prompt}\n\n• Received.\n");
    TerminalLines::from_raw_lines(18, screen.lines())
}

fn wrap(text: &str, width: usize) -> String {
    assert!(text.is_ascii());
    text.as_bytes()
        .chunks(width)
        .map(|part| std::str::from_utf8(part).expect("ASCII"))
        .collect::<Vec<_>>()
        .join("\n  ")
}

fn person(doc: &ConversationDocument) -> &[Node] {
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(doc.agent_sent_files, Vec::<AssetRef>::new());
    let BlockBody::Person(nodes) = &doc.blocks[1].body else {
        panic!("no person turn")
    };
    nodes
}

fn assets(nodes: &[Node]) -> Vec<&str> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Embed(embed) => Some(embed.asset.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn wrapped_uploads_keep_the_text_and_three_exact_paths() {
    let paths = [upload(1, "png"), upload(2, "jpg"), upload(3, "PDF")];
    for quoted in [true, false] {
        let prompt = if quoted {
            format!("'{}'", paths.join("' '"))
        } else {
            paths.join(" ")
        };
        let single = build(AgentKind::Codex, &render(&prompt), None);
        assert_eq!(assets(person(&single)), paths);
        for width in 38..=330 {
            let doc = build(AgentKind::Codex, &render(&wrap(&prompt, width)), None);
            assert_eq!(person(&doc), person(&single), "width={width}, quoted={quoted}");
        }
    }
}

#[test]
fn wrapped_uploads_allow_a_break_inside_a_fixed_cache_suffix() {
    for suffix in ["/Library/Caches", "/.cache"] {
        let home = "/home/reader/reading-room/pictures/workshop";
        let paths = [upload(1, "png"), upload(2, "pdf"), upload(3, "png")]
            .map(|path| path.replace("/home/reader/.cache", &format!("{home}{suffix}")));
        let prompt = format!("'{}'", paths.join("' '"));
        let single = build(AgentKind::Codex, &render(&prompt), None);
        for width in home.len() + 3..=home.len() + suffix.len() + 1 {
            let doc = build(AgentKind::Codex, &render(&wrap(&prompt, width)), None);
            assert_eq!(person(&doc), person(&single), "width={width}");
        }
    }
}

#[test]
fn wrapped_uploads_recheck_a_partial_turn_and_keep_following_text() {
    let first = upload(1, "PNG");
    let last = upload(2, "webp");
    let prompt = format!("'{first}' '{last}'");
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for width in [100, 55, 61, 95] {
        for end in [45, 196, prompt.len()] {
            let msg = format!("{} Please check the colors.", wrap(&prompt[..end], width));
            let lines = render(&msg);
            let doc = build(AgentKind::Codex, &lines, previous.as_ref());
            assert_eq!(&doc, builder.build(&lines));
            if end == prompt.len() {
                let single = build(
                    AgentKind::Codex,
                    &render(&format!("{prompt} Please check the colors.")),
                    None,
                );
                assert_eq!(person(&doc), person(&single));
            }
            previous = Some(doc);
        }
    }
}

#[test]
fn wrapped_uploads_leave_ordinary_names_and_literal_spaces_alone() {
    let good = upload(1, "png");
    let cache_with_spaces = good.replace("/.cache/", "/Work Files/");
    let msg = format!("'{cache_with_spaces}'");
    let doc = build(AgentKind::Codex, &render(&wrap(&msg, 85)), None);
    assert_eq!(assets(person(&doc)), [cache_with_spaces.as_str()]);

    for path in [
        "/tmp/the blue badge.png".to_owned(),
        good.replacen("aaaa", "a aa", 1),
        good.replace("c35562cb", "c355 62cb"),
        good.replace("node-", "site-"),
        good.replace("panel-", "other-"),
        good.replace("/reader/", "/../"),
        good.replace(".png", ".png.part"),
    ] {
        let msg = format!("'{path}'");
        let doc = build(AgentKind::Codex, &render(&msg), None);
        assert!(!assets(person(&doc)).contains(&good.as_str()));
        let cut = msg.len() - 7;
        let split = format!("{}\n  {}", &msg[..cut], &msg[cut..]);
        let folded = build(AgentKind::Codex, &render(&split), None);
        assert!(!assets(person(&folded)).contains(&path.as_str()), "{path}");
    }
}

#[test]
fn wrapped_uploads_do_not_turn_reply_examples_or_links_into_attachments() {
    let path = upload(1, "png");
    let wrapped = wrap(&format!("'{path}'"), 76);
    let doc = build(AgentKind::Codex, &render(&format!("See {wrapped}")), None);
    assert_eq!(assets(person(&doc)), Vec::<&str>::new());
    let doc = build(
        AgentKind::Codex,
        &render(&format!("{wrapped} \x1b]8;;https://example.org\x07help\x1b]8;;\x07")),
        None,
    );
    assert!(!assets(person(&doc)).contains(&path.as_str()));
    let answer = format!("› Hello\n\n• {wrapped}");
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(1, answer.lines()),
        None,
    );
    assert_eq!(doc.agent_sent_files, Vec::<AssetRef>::new());
    assert!(doc.blocks.iter().all(|block| match &block.body {
        BlockBody::Agent(nodes) | BlockBody::Person(nodes) => assets(nodes).is_empty(),
        _ => true,
    }));
}

#[test]
fn wrapped_uploads_never_join_distinct_paths_or_guess_a_cache_folder() {
    let path = upload(1, "png");
    for (msg, fabricated) in [
        (format!("/tmp/other.png\n  {path}"), format!("/tmp/other.png{path}")),
        (
            format!("/tmp/other.pdf\n  {}", path.trim_start_matches("/home/reader/.cache")),
            path.replace("/home/reader/.cache", "/tmp/other.pdf"),
        ),
        (
            format!("'/home/work\n  files/{path}'"),
            format!("/home/workfiles/{path}"),
        ),
        (format!("'{}'", path.replace("/reader/", "/rea\n  der/")), path.clone()),
        (
            format!(
                "'{}'",
                path.replace("/reader/", "/reader//").replace("node-", "node-\n  ")
            ),
            path.replace("/reader/", "/reader//"),
        ),
    ] {
        let doc = build(AgentKind::Codex, &render(&msg), None);
        assert!(!assets(person(&doc)).contains(&fabricated.as_str()), "{msg}");
    }
}

fn claude_screen(prompt: &str, tool_rows: &str) -> TerminalLines {
    let screen = format!("● Ready.\n\n❯ {prompt}\n\n{tool_rows}\n● Received.\n");
    TerminalLines::from_raw_lines(18, screen.lines())
}

/// Break `text` into rows of `width` bytes like Claude Code does: the first
/// row gets `first`, each further row gets the hanging indent `rest`.
fn rows(first: &str, rest: &str, text: &str, width: usize) -> String {
    let rows: Vec<&str> = text
        .as_bytes()
        .chunks(width)
        .map(|part| std::str::from_utf8(part).expect("ASCII"))
        .collect();
    format!("{first}{}\n", rows.join(&format!("\n{rest}")))
}

fn all_assets(doc: &ConversationDocument) -> Vec<&str> {
    doc.blocks
        .iter()
        .flat_map(|block| match &block.body {
            BlockBody::Agent(nodes) | BlockBody::Person(nodes) => assets(nodes),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn wrapped_uploads_keep_the_claude_prompt_paths() {
    let paths = [upload(1, "png"), upload(2, "jpg"), upload(3, "PDF")];
    for quoted in [true, false] {
        let prompt = if quoted {
            format!("'{}'", paths.join("' '"))
        } else {
            paths.join(" ")
        };
        let ask = |text: &str| claude_screen(&format!("{text} why does it say that?"), "");
        let single = build(AgentKind::Claude, &ask(&prompt), None);
        assert_eq!(assets(person(&single)), paths);
        for width in 38..=330 {
            let doc = build(AgentKind::Claude, &ask(&wrap(&prompt, width)), None);
            assert_eq!(person(&doc), person(&single), "width={width}, quoted={quoted}");
        }
    }
}

#[test]
fn wrapped_uploads_in_claude_tool_rows_name_the_upload() {
    let path = upload(1, "png");
    let home_path = path.replacen("/home/reader", "~", 1);
    let prompt = format!("'{path}' why does it say that?");
    for width in 20..=home_path.len() + 2 {
        for tool_rows in [
            format!(
                "{}{}",
                rows("● Reading ", "  ", &home_path, width),
                rows("  ⎿  ", "     ", &home_path, width)
            ),
            format!(
                "{}  ⎿  Read image (12KB)\n",
                rows("● Read(", "  ", &format!("{home_path})"), width)
            ),
        ] {
            let doc = build(AgentKind::Claude, &claude_screen(&prompt, &tool_rows), None);
            assert_eq!(doc.validate(), Ok(()));
            assert_eq!(
                all_assets(&doc),
                [path.as_str(), home_path.as_str()],
                "width={width}\n{tool_rows}"
            );
        }
    }
}

#[test]
fn wrapped_uploads_in_tool_rows_never_join_distinct_paths_or_guess_a_home() {
    let path = upload(1, "png");
    let other = upload(2, "png");
    let read = |argument: String, preview: Vec<String>| {
        let call = ToolCall {
            name: "Read".to_owned(),
            argument,
            preview,
        };
        find_embeds_in_tool_call(&call, DocumentLimits::MAX_EMBEDS_PER_BLOCK)
            .into_iter()
            .map(|embed| embed.asset.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read(String::new(), vec![path.clone(), other.clone()]),
        [path.clone(), other]
    );
    let spaced = path.replace("/home/reader/", "/home/rea der/");
    assert_eq!(read(format!("'{spaced}'"), Vec::new()), std::slice::from_ref(&spaced));
    let (head, tail) = spaced.split_at(spaced.find(" der/").expect("space"));
    assert!(!read(String::new(), vec![head.to_owned(), tail.trim_start().to_owned()]).contains(&path));
    let cut = path.len() - 7;
    let short_panel = path.replacen(&"a".repeat(64), &"a".repeat(63), 1);
    let joined = read(
        String::new(),
        vec![short_panel[..cut].to_owned(), short_panel[cut..].to_owned()],
    );
    assert!(!joined.contains(&short_panel));
}
