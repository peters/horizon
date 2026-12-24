//! A picture from a tool call stays in place while the agent works
//! (`CONV-184`).
//!
//! The rows are synthetic. They have the form that Claude Code shows while a
//! tool group works: a summary row and, below it, the file of the moment.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, Block, BlockBody, Node};

const MUTED: &str = "\x1b[38;2;153;153;153m";
const PROMPT: &str = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mDraw the tides\x1b[39m\x1b[49m";
const TOOL_DOT: &str = "\x1b[38;2;78;186;101m●\x1b[39m";
const HINT: &str = "(ctrl+o to expand)";

fn tool(name: &str, argument: &str, result: &str) -> Vec<String> {
    vec![
        format!("{TOOL_DOT} \x1b[1m{name}\x1b[22m({argument})"),
        format!("  ⎿  {result}"),
        String::new(),
    ]
}

/// The row of a group that works, with the file of the moment below it.
fn working_group(summary: &str, file: &str) -> Vec<String> {
    vec![
        format!("\x1b[2m●\x1b[22m {summary}… {MUTED}{HINT}\x1b[39m"),
        format!("  {MUTED}⎿  {file}\x1b[39m"),
        String::new(),
    ]
}

/// The summary row of a working group in each frame that Claude Code paints
/// while the marker blinks: the glyph, and the forms of the blank frame.
fn blink_frames(summary: &str) -> [String; 5] {
    let row = format!("{summary}… {MUTED}{HINT}\x1b[39m");
    [
        format!("{MUTED}● \x1b[39m{row}"),
        format!("{MUTED}●\x1b[39m {row}"),
        format!("{MUTED} \x1b[39m {row}"),
        format!(" {MUTED} \x1b[39m{row}"),
        format!("  {row}"),
    ]
}

fn screen(parts: &[Vec<String>]) -> TerminalLines {
    let mut lines = vec![PROMPT.to_owned(), String::new()];
    lines.extend(parts.iter().flatten().cloned());
    lines.push(format!(
        "\x1b[38;2;215;119;87m✻\x1b[39m \x1b[38;2;215;119;87mStewing…\x1b[39m {MUTED}(58s · ↓ 2.8k tokens)\x1b[39m"
    ));
    TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The block id and the path of each picture.
fn pictures(blocks: &[Block]) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for block in blocks {
        let BlockBody::Agent(nodes) = &block.body else {
            continue;
        };
        for node in nodes {
            if let Node::Embed(embed) = node {
                out.push((block.id.0, embed.asset.as_str().to_owned()));
            }
        }
    }
    out
}

fn read(input: &TerminalLines) -> Vec<(u64, String)> {
    let full = build(AgentKind::Claude, input, None);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let incremental = builder.build(input);
    assert_eq!(incremental.blocks, full.blocks);
    for page_size in [1, 2, 4] {
        let paged = build_paged_document(AgentKind::Claude, input, page_size).to_document();
        assert_eq!(paged.blocks, full.blocks, "page size {page_size}");
    }
    pictures(&full.blocks)
}

#[test]
fn file_of_the_moment_below_a_working_group_makes_no_picture() {
    for (summary, file) in [
        ("Reading 1 file", "/home/demo/out/tide.png"),
        ("Reading 1 file, running 2 shell commands", "/home/demo/out/tide.png"),
        ("Running 1 shell command", "$ python3 plot.py > /home/demo/out/tide.png"),
        ("Running 1 shell command", "Wrote out/tide.png"),
    ] {
        let working = screen(&[tool("Bash", "ls notes", "tide.md"), working_group(summary, file)]);
        assert_eq!(read(&working), [], "{summary}: {file}");
    }
}

#[test]
fn blinking_marker_below_a_tool_result_keeps_the_picture_away() {
    let file = format!("  {MUTED}⎿  /home/demo/out/tide.png\x1b[39m");
    for summary in ["Reading 1 file", "Reading \x1b[1m1 \x1b[0mfile"] {
        let [first, others @ ..] = blink_frames(summary).map(|row| {
            let input = screen(&[
                tool("Bash", "ls notes", "tide.md"),
                vec![row, file.clone(), String::new()],
            ]);
            assert_eq!(read(&input), []);
            build(AgentKind::Claude, &input, None).blocks
        });
        for (frame, blocks) in others.into_iter().enumerate() {
            assert_eq!(blocks, first, "{summary}: frame {frame}");
        }
    }
}

#[test]
fn result_text_with_the_words_of_a_group_stays_in_the_result() {
    let call = tool("Bash", "cat log", "Wrote out/tide.png");
    let calls = |row: String| {
        let mut part = call.clone();
        part.insert(2, row);
        build(AgentKind::Claude, &screen(&[part]), None)
            .blocks
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::ToolRun(calls) => Some(calls.len()),
                _ => None,
            })
            .sum::<usize>()
    };
    assert_eq!(calls(format!("     Reading 1 file… {MUTED}{HINT}\x1b[39m")), 1);
    assert_eq!(calls(format!("  Reading 1 file… {HINT}")), 1);
}

#[test]
fn working_group_keeps_the_picture_of_the_call_before_it() {
    let drawn = tool("Bash", "python3 plot.py", "Wrote out/tide.png");
    let before = read(&screen(std::slice::from_ref(&drawn)));
    assert_eq!(before.len(), 1);
    for file in ["/home/demo/a.png", "/home/demo/b.png", "notes/tide.md"] {
        let working = screen(&[drawn.clone(), working_group("Reading 2 files", file)]);
        assert_eq!(read(&working), before, "{file}");
    }
}

#[test]
fn picture_keeps_its_block_while_the_tool_run_grows() {
    for first in [
        vec![tool("Bash", "python3 plot.py", "Wrote out/tide.png")],
        vec![
            tool("Bash", "ls notes", "tide.md"),
            tool("Bash", "python3 plot.py", "Wrote out/tide.png"),
        ],
    ] {
        let mut parts = first;
        let before = read(&screen(&parts));
        assert_eq!(before.len(), 1);
        for step in 0..4 {
            parts.push(tool("Bash", &format!("make step-{step}"), "ok"));
            assert_eq!(read(&screen(&parts)), before, "step {step}");
        }
        parts.push(tool("Bash", "python3 plot.py --wind", "Wrote out/wind.png"));
        let both = read(&screen(&parts));
        assert_eq!(both.len(), 2);
        assert_eq!(both[0], before[0], "a second picture must not move the first");
        assert_eq!(both[1].0, before[0].0);
    }
}

#[test]
fn completed_read_call_keeps_its_picture() {
    let done = screen(&[tool("Read", "/home/demo/out/tide.png", "Read image (18KB)")]);
    let found = read(&done);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1, "/home/demo/out/tide.png");
}

/// Whether each picture of the document is only a guess (`CONV-194`).
fn guesses(input: &TerminalLines) -> Vec<bool> {
    let full = build(AgentKind::Claude, input, None);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let marks = |blocks: &[Block]| {
        let mut out = Vec::new();
        for block in blocks {
            if let BlockBody::Agent(nodes) = &block.body {
                out.extend(nodes.iter().filter_map(|node| match node {
                    Node::Embed(embed) => Some(embed.asset.is_guess()),
                    _ => None,
                }));
            }
        }
        out
    };
    let paged = build_paged_document(AgentKind::Claude, input, 2).to_document();
    assert_eq!(marks(&builder.build(input).blocks), marks(&full.blocks));
    assert_eq!(marks(&paged.blocks), marks(&full.blocks));
    marks(&full.blocks)
}

#[test]
fn picture_path_in_a_command_for_another_computer_is_only_a_guess() {
    let done = screen(&[tool(
        "Bash",
        "ssh mac 'ls -la /home/demo/out/pad.png'",
        "-rw-r--r-- 1 demo 18K",
    )]);
    assert_eq!(guesses(&done), [true]);
}
