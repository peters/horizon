use std::io::Write as _;

use horizon_conversation::ShowKind;
use serde_json::json;
use tempfile::NamedTempFile;

use super::super::repository::{JsonlGitScanState, scan_jsonl_session_facts};
use super::*;

#[test]
fn extracts_shows_from_claude_codex_and_pi_agent_text_only() {
    let mut file = NamedTempFile::new().expect("temp file");
    let lines = [
        // Claude Code assistant text with two show lines before a lane line.
        json!({
            "type": "assistant",
            "timestamp": "2026-12-28T10:00:01.000Z",
            "message": {
                "role": "assistant",
                "content": [
                    {
                        "type": "text",
                        "text": "Finished both checks.\n\n[show board-1] Login clip | film: clip.mp4 | says: Opens cleanly. | step: 1\n\n[show board-1] Faster search | number: 140 -> 28 ms | pr: #12\n\n[lane board-1] working | 1 done"
                    },
                    {
                        "type": "tool_use",
                        "id": "t1",
                        "name": "Bash",
                        "input": {"command": "echo '[show board-1] From tool call | pictures'"}
                    }
                ]
            }
        }),
        // Codex response_item assistant message.
        json!({
            "type": "response_item",
            "timestamp": "2026-12-28T10:00:02.000Z",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [
                    {
                        "type": "output_text",
                        "text": "[show board-1] Preview app | try: http://localhost:5173/demo"
                    }
                ]
            }
        }),
        // Pi assistant message.
        json!({
            "type": "message",
            "timestamp": 1_700_000_003_000_i64,
            "message": {
                "role": "assistant",
                "content": [
                    {
                        "type": "text",
                        "text": "[show board-1] Export question | question: Keep empty columns?"
                    }
                ]
            }
        }),
    ];
    for line in &lines {
        writeln!(file, "{line}").expect("write");
    }
    file.flush().expect("flush");

    let mut state = JsonlGitScanState::default();
    let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan");
    let entries = scanned.facts.shows.entries();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].line.title, "Login clip");
    assert_eq!(entries[0].line.kind, ShowKind::Film("clip.mp4".to_owned()));
    assert!(entries[0].shown_ms.is_some());
    assert_eq!(entries[1].line.title, "Faster search");
    assert_eq!(entries[2].line.title, "Preview app");
    assert_eq!(entries[3].line.title, "Export question");
    assert_eq!(entries[3].shown_ms, Some(1_700_000_003_000));
}

#[test]
fn ignores_quotes_code_blocks_tool_results_person_messages_and_sidechains() {
    let mut file = NamedTempFile::new().expect("temp file");
    let lines = [
        // Quoted and fenced/indented code block lines inside assistant prose.
        json!({
            "type": "assistant",
            "timestamp": "2026-12-28T10:00:01.000Z",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "text",
                    "text": concat!(
                        "> [show board-1] In quote | pictures\n\n",
                        "```text\n[show board-1] In backtick fence | pictures\n```\n\n",
                        "~~~\n[show board-1] In tilde fence | pictures\n~~~\n\n",
                        "    [show board-1] In indented code | pictures\n\n",
                        "Not alone:\n[show board-1] Same paragraph | pictures\n\n",
                        "[show board-1] Two kinds | film: a.mp4 | pictures\n"
                    )
                }]
            }
        }),
        // Person message (Claude Code).
        json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": "[show board-1] From person | pictures"
            }
        }),
        // Tool result (Claude Code).
        json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "t1",
                    "content": "[show board-1] From tool result | pictures"
                }]
            }
        }),
        // Sidechain helper message (Claude Code).
        json!({
            "type": "assistant",
            "isSidechain": true,
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "text",
                    "text": "[show board-1] From helper | pictures"
                }]
            }
        }),
        // Codex user_message and function_call_output.
        json!({
            "type": "event_msg",
            "payload": {
                "type": "user_message",
                "message": "[show board-1] From codex person | pictures"
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "function_call_output",
                "call_id": "c1",
                "output": "[show board-1] From codex tool | pictures"
            }
        }),
        // Pi user and toolResult.
        json!({
            "type": "message",
            "message": {
                "role": "user",
                "content": "[show board-1] From pi person | pictures"
            }
        }),
        json!({
            "type": "message",
            "message": {
                "role": "toolResult",
                "toolCallId": "p1",
                "content": "[show board-1] From pi tool | pictures"
            }
        }),
    ];
    for line in &lines {
        writeln!(file, "{line}").expect("write");
    }
    file.flush().expect("flush");

    let mut state = JsonlGitScanState::default();
    let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan");
    assert!(scanned.facts.shows.is_empty());
}

#[test]
fn deduplicates_repeated_lines_and_keeps_newest_32() {
    let mut shows = SessionShows::default();
    let line = parse_show_line("[show demo] Clip | film: a.mp4").expect("parse");
    shows.record(line.clone(), None);
    shows.record(line.clone(), Some(1_000));
    shows.record(line, Some(2_000));
    assert_eq!(shows.len(), 1);
    assert_eq!(shows.entries()[0].shown_ms, Some(1_000));

    let mut bounded = SessionShows::default();
    for idx in 0..40_usize {
        let parsed = parse_show_line(&format!("[show demo] Item {idx} | pictures")).expect("parse");
        bounded.record(parsed, Some(1_000 + i64::try_from(idx).expect("i64")));
    }
    assert_eq!(bounded.len(), MAX_SESSION_SHOWS);
    assert_eq!(bounded.entries()[0].line.title, "Item 8");
    assert_eq!(bounded.entries()[MAX_SESSION_SHOWS - 1].line.title, "Item 39");
}

#[test]
fn a_show_line_can_have_a_show_line_or_the_lane_line_directly_below_it() {
    let titles = |text: &str| -> Vec<String> {
        let mut shows = SessionShows::default();
        extract_shows_from_markdown(&mut shows, text, Some(1_000));
        shows.iter().map(|show| show.line.title.clone()).collect()
    };
    assert_eq!(
        titles(
            "Done.\n\n[show demo] Clip | pictures\n[show demo] Speed | number: 9 -> 3 s\n[lane demo] working | 1 done"
        ),
        ["Clip", "Speed"]
    );
    assert!(titles("[show demo] Clip | pictures\nThis explains the line.").is_empty());
    assert!(titles("Text first\n[show demo] Clip | pictures\n[lane demo] working").is_empty());
    assert!(titles("> [show demo] Clip | pictures\n[lane demo] working").is_empty());
}
