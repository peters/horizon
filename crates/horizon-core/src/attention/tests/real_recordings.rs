use super::super::{Attention, AttentionBoard, TerminalStateObservation};
use crate::agent_work::{HookEvent, TurnLedger, title_shows_working_spinner};
use crate::{PanelAgentState, PanelKind, derive_agent_state, is_agent_working_line};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, document, extract_interrupt_marker};

const CLAUDE_PLAIN_TURN1: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/claude-plain-turn1.txt");
const CLAUDE_QUESTION_OPEN: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/claude-question-ask-open.txt");
const CLAUDE_AFTER_COMPACT: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/claude-after-compact.txt");

fn decode_fixture(raw: &str) -> String {
    raw.replace("\\x1b", "\x1b")
}

fn hook(prompt: &str, name: &str, tool: Option<&str>, id: Option<&str>) -> HookEvent {
    HookEvent {
        session_id: "s-real".into(),
        prompt_id: Some(prompt.into()),
        hook_event_name: name.into(),
        tool_name: tool.map(Into::into),
        tool_use_id: id.map(Into::into),
        ..HookEvent::default()
    }
}

fn observe_screen(ansi_screen: &str, title: &str) -> TerminalStateObservation {
    let lines = TerminalLines::from_raw_lines(0, ansi_screen.lines());
    let doc = document::build(AgentKind::Claude, &lines, None);
    let panel_state = derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false);
    let terminal_working = lines
        .lines
        .iter()
        .rev()
        .take(6)
        .any(|line| is_agent_working_line(&line.text));
    let title_working = title_shows_working_spinner(PanelKind::Claude, title);
    let interrupt_marker = extract_interrupt_marker(AgentKind::Claude, &lines);
    TerminalStateObservation {
        panel_state,
        settled: true,
        terminal_working,
        title_working,
        interrupt_marker,
    }
}

fn try_reconcile_with_fresh_read(
    board: &mut AttentionBoard,
    panel: &str,
    unchanged_ledger: &TurnLedger,
    observation: TerminalStateObservation,
    now_millis: i64,
) -> bool {
    if board.reconcile_terminal_state(panel, observation, now_millis) {
        return true;
    }
    if let Some(seq) = board.begin_fresh_ledger_read() {
        let _ = board.observe_ledger(panel, unchanged_ledger, now_millis + 5);
        board.finish_fresh_ledger_read(seq);
        return board.reconcile_terminal_state(panel, observation, now_millis + 10);
    }
    false
}

fn wrap_ansi_line(line: &str, width: usize) -> Vec<String> {
    if line.chars().count() <= width {
        return vec![line.to_owned()];
    }
    // Strip ANSI only when splitting plain words for narrow-panel layout tests.
    let parsed = TerminalLines::from_raw_lines(0, std::iter::once(line));
    let plain = parsed.lines.first().map_or("", |l| l.text.as_str());
    let mut out = Vec::new();
    let mut current = String::new();
    for word in plain.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > width {
            out.push(current);
            current = format!("  {word}");
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[test]
fn real_streamed_prose_with_prompt_visible_and_spinning_title_stays_working_at_every_step() {
    let decoded = decode_fixture(CLAUDE_PLAIN_TURN1);
    let all_lines: Vec<&str> = decoded.lines().collect();
    // Lines 0..16: banner + prompt; line 16: thinking spinner; lines 18..22: prompt box;
    // lines 22..43: streamed prose answer; lines 45..49: idle prompt box.
    let preamble = &all_lines[..16];
    let thinking_screen = all_lines[..22].join("\n");
    let prose_lines = &all_lines[22..43];
    let prompt_box = &all_lines[45..49];
    let spinners = [
        "\u{25D0} Ready status check",
        "\u{25D1} Ready status check",
        "\u{25D2} Ready status check",
        "\u{25D3} Ready status check",
    ];

    for focused in [true, false] {
        let mut board = AttentionBoard::default();
        let mut ledger = TurnLedger::default();
        ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
        board.observe_ledger("claude", &ledger, 100);
        if focused {
            board.note_focused("claude", 100);
        }
        assert_eq!(board.state("claude"), Attention::Working);

        // Step 0: thinking phase.
        let obs = observe_screen(&thinking_screen, spinners[0]);
        assert_eq!(obs.panel_state, PanelAgentState::Working);
        assert!(obs.title_working);
        assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs, 150));
        assert_eq!(board.state("claude"), Attention::Working);

        // Steps 1..N: streamed prose arrives line by line with the bottom prompt visible and NO working line.
        for step in 1..=prose_lines.len() {
            let mut frame_lines: Vec<&str> = Vec::new();
            frame_lines.extend_from_slice(preamble);
            frame_lines.extend_from_slice(&prose_lines[..step]);
            frame_lines.push("");
            frame_lines.extend_from_slice(prompt_box);
            let screen = frame_lines.join("\n");

            let title = spinners[step % spinners.len()];
            let obs = observe_screen(&screen, title);
            assert_eq!(
                obs.panel_state,
                PanelAgentState::WaitingForInput,
                "real streaming screen has visible prompt and no working line at step {step}"
            );
            assert!(obs.title_working);
            assert_eq!(obs.interrupt_marker, None);
            let step_ms = i64::try_from(step).expect("step fits") * 50;
            assert!(
                !try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs, 200 + step_ms),
                "streamed prose must stay Working at step {step} (focused={focused})"
            );
            assert_eq!(board.state("claude"), Attention::Working);

            // Even if the title momentarily stops spinning without an interrupt marker, Working stays.
            let plain_title_obs = observe_screen(&screen, "\u{2733} Ready status check");
            assert!(!plain_title_obs.title_working);
            assert!(
                !try_reconcile_with_fresh_read(&mut board, "claude", &ledger, plain_title_obs, 220 + step_ms),
                "absence of interrupt marker must keep Working at step {step}"
            );
            assert_eq!(board.state("claude"), Attention::Working);
        }

        // Only Stop ends the turn -> Done (unfocused) or Idle (focused).
        ledger.apply(&hook("p1", "Stop", None, None), 5_000);
        board.observe_ledger("claude", &ledger, 5_000);
        if focused {
            board.note_focused("claude", 5_000);
            assert_eq!(board.state("claude"), Attention::Idle);
        } else {
            assert_eq!(board.state("claude"), Attention::Done);
        }
    }
}

#[test]
fn narrow_panel_streamed_prose_stays_working_and_wrapped_interrupt_clears() {
    let decoded = decode_fixture(CLAUDE_PLAIN_TURN1);
    let all_lines: Vec<&str> = decoded.lines().collect();
    let preamble = &all_lines[..16];
    let prose_lines = &all_lines[22..31];

    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    board.observe_ledger("claude", &ledger, 100);

    for step in 1..=prose_lines.len() {
        let mut narrow_lines: Vec<String> = preamble.iter().map(|s| (*s).to_owned()).collect();
        for line in &prose_lines[..step] {
            narrow_lines.extend(wrap_ansi_line(line, 40));
        }
        narrow_lines.push(String::new());
        narrow_lines.push("────────────────────────────────────────".to_owned());
        narrow_lines.push("❯\u{00A0}".to_owned());
        narrow_lines.push("────────────────────────────────────────".to_owned());
        let screen = narrow_lines.join("\n");
        let obs = observe_screen(&screen, "\u{25D0} Ready status check");
        let step_ms = i64::try_from(step).expect("step fits") * 50;
        assert!(!try_reconcile_with_fresh_read(
            &mut board,
            "claude",
            &ledger,
            obs,
            200 + step_ms,
        ));
        assert_eq!(board.state("claude"), Attention::Working);
    }

    // Now Esc interrupts the narrow streamed prose -> wrapped `∷ Interrupted · What should\n  Claude do instead?`
    let mut interrupted_lines: Vec<String> = preamble.iter().map(|s| (*s).to_owned()).collect();
    for line in prose_lines {
        interrupted_lines.extend(wrap_ansi_line(line, 40));
    }
    interrupted_lines.push(String::new());
    interrupted_lines.push(
        "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mInterrupted · What should\x1b[0m".to_owned(),
    );
    interrupted_lines.push("  \x1b[3m\x1b[38;2;153;153;153mClaude do instead?\x1b[0m".to_owned());
    interrupted_lines.push(String::new());
    interrupted_lines.push("────────────────────────────────────────".to_owned());
    interrupted_lines.push("❯\u{00A0}".to_owned());
    interrupted_lines.push("────────────────────────────────────────".to_owned());
    let interrupted_screen = interrupted_lines.join("\n");

    // While title is still spinning, even the wrapped marker does not clear Working.
    let spinning_obs = observe_screen(&interrupted_screen, "\u{25D1} Ready status check");
    assert!(spinning_obs.interrupt_marker.is_some());
    assert!(spinning_obs.title_working);
    assert!(!try_reconcile_with_fresh_read(
        &mut board,
        "claude",
        &ledger,
        spinning_obs,
        900
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // Once title stops spinning (`✳`), wrapped StreamInterrupted + fresh ledger read clears Working.
    let stopped_obs = observe_screen(&interrupted_screen, "\u{2733} Ready status check");
    assert!(stopped_obs.interrupt_marker.is_some());
    assert!(!stopped_obs.title_working);
    assert!(try_reconcile_with_fresh_read(
        &mut board,
        "claude",
        &ledger,
        stopped_obs,
        1_000
    ));
    assert_eq!(board.state("claude"), Attention::Idle);
}

#[test]
fn thinking_then_streaming_then_tool_then_streaming_stays_working_until_stop() {
    let decoded = decode_fixture(CLAUDE_PLAIN_TURN1);
    let all_lines: Vec<&str> = decoded.lines().collect();
    let preamble = &all_lines[..16];
    let prompt_box = &all_lines[45..49];

    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    board.observe_ledger("claude", &ledger, 100);

    // 1. Thinking
    let thinking = all_lines[..22].join("\n");
    let obs1 = observe_screen(&thinking, "\u{25D0} Ready status check");
    assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs1, 150));
    assert_eq!(board.state("claude"), Attention::Working);

    // 2. First streaming prose phase (no working line, prompt visible, title spinning)
    let mut phase2: Vec<&str> = preamble.to_vec();
    phase2.push(all_lines[22]);
    phase2.extend_from_slice(prompt_box);
    let obs2 = observe_screen(&phase2.join("\n"), "\u{25D1} Ready status check");
    assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs2, 250));
    assert_eq!(board.state("claude"), Attention::Working);

    // 3. Tool call starts and runs
    ledger.apply(&hook("p1", "PreToolUse", Some("Bash"), Some("b1")), 300);
    board.observe_ledger("claude", &ledger, 300);
    let mut phase3: Vec<&str> = preamble.to_vec();
    phase3.push(all_lines[22]);
    phase3.push("\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(ls -la)");
    phase3.extend_from_slice(prompt_box);
    let obs3 = observe_screen(&phase3.join("\n"), "\u{25D2} Ready status check");
    assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs3, 350));
    assert_eq!(board.state("claude"), Attention::Working);

    // 4. Tool finishes and second streaming prose phase begins
    ledger.apply(&hook("p1", "PostToolUse", Some("Bash"), Some("b1")), 400);
    board.observe_ledger("claude", &ledger, 400);
    let mut phase4: Vec<&str> = preamble.to_vec();
    phase4.extend_from_slice(&all_lines[22..30]);
    phase4.extend_from_slice(prompt_box);
    let obs4 = observe_screen(&phase4.join("\n"), "\u{25D3} Ready status check");
    assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs4, 450));
    assert_eq!(board.state("claude"), Attention::Working);

    // 5. Stop closes the turn cleanly -> Done (unfocused).
    ledger.apply(&hook("p1", "Stop", None, None), 500);
    board.observe_ledger("claude", &ledger, 500);
    assert_eq!(board.state("claude"), Attention::Done);
}

#[test]
fn real_esc_on_tool_and_question_clear_only_after_positive_evidence_and_title_stop() {
    // 1. Esc on Bash tool from real `claude-after-compact.txt` lines 314..319.
    let compact = decode_fixture(CLAUDE_AFTER_COMPACT);
    let compact_lines: Vec<&str> = compact.lines().collect();
    let mut bash_interrupted: Vec<&str> = compact_lines[314..319].to_vec();
    bash_interrupted.push("");
    bash_interrupted.push("────────────────────────────────────────");
    bash_interrupted.push("❯\u{00A0}");
    bash_interrupted.push("────────────────────────────────────────");
    let bash_screen = bash_interrupted.join("\n");

    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    ledger.apply(&hook("p1", "PreToolUse", Some("Bash"), Some("b1")), 120);
    board.observe_ledger("claude", &ledger, 120);
    assert_eq!(board.state("claude"), Attention::Working);

    // Spinning title blocks clearing even with the real ToolInterrupted marker.
    let still_spinning = observe_screen(&bash_screen, "\u{25D0} Ready status check");
    assert!(still_spinning.interrupt_marker.is_some());
    assert!(!try_reconcile_with_fresh_read(
        &mut board,
        "claude",
        &ledger,
        still_spinning,
        200
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // Once title stops spinning (`✳`), real ToolInterrupted + fresh read clears to Idle.
    let stopped = observe_screen(&bash_screen, "\u{2733} Ready status check");
    assert!(stopped.interrupt_marker.is_some());
    assert!(try_reconcile_with_fresh_read(
        &mut board, "claude", &ledger, stopped, 250
    ));
    assert_eq!(board.state("claude"), Attention::Idle);

    // Starting Turn 2 must NOT be cleared by Turn 1's old ToolInterrupted marker on screen.
    ledger.apply(&hook("p2", "UserPromptSubmit", None, None), 300);
    board.observe_ledger("claude", &ledger, 300);
    assert_eq!(board.state("claude"), Attention::Working);
    assert!(!try_reconcile_with_fresh_read(
        &mut board, "claude", &ledger, stopped, 310
    ));
    assert_eq!(board.state("claude"), Attention::Working);

    // 2. Esc on AskUserQuestion from real `claude-question-ask-open.txt`.
    let q_open_screen = decode_fixture(CLAUDE_QUESTION_OPEN);
    ledger.apply(&hook("p2", "PreToolUse", Some("AskUserQuestion"), Some("q1")), 400);
    board.observe_ledger("claude", &ledger, 400);
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    let q_open_obs = observe_screen(&q_open_screen, "\u{2733} Ready status check");
    assert!(matches!(q_open_obs.panel_state, PanelAgentState::QuestionOpen(_)));
    assert!(!board.reconcile_terminal_state("claude", q_open_obs, 420));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // After Esc, Claude prints `● Declined to answer Claude's questions:` and returns to `❯`.
    let q_declined_screen = concat!(
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mAsk tide zone.\x1b[39m\n",
        "\n",
        "\x1b[38;2;153;153;153m\x1b[49m●\x1b[39m Declined to answer Claude's questions:\n",
        "\x1b[38;2;153;153;153m  ⎿ \u{00A0}· Which tide zone should we survey first?\x1b[39m\n",
        "\n",
        "────────────────────────────────────────\n",
        "❯\u{00A0}\n",
        "────────────────────────────────────────\n",
    );
    // Spinning title blocks clearing Blocked too.
    let q_spinning = observe_screen(q_declined_screen, "\u{25D0} Ready status check");
    assert!(!try_reconcile_with_fresh_read(
        &mut board, "claude", &ledger, q_spinning, 450
    ));
    assert_eq!(board.state("claude"), Attention::NeedsYou);

    // Non-spinning title + fresh read clears Blocked -> Idle.
    let q_stopped = observe_screen(q_declined_screen, "\u{2733} Ready status check");
    assert!(try_reconcile_with_fresh_read(
        &mut board, "claude", &ledger, q_stopped, 500
    ));
    assert_eq!(board.state("claude"), Attention::Idle);
}

#[test]
fn agent_printing_interrupted_in_prose_never_clears_working() {
    let prose_with_word = concat!(
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mExplain Esc.\x1b[39m\n",
        "\n",
        "\x1b[38;2;255;255;255m●\x1b[39m When a turn is stopped, Claude prints:\n",
        "  Interrupted · What should Claude do instead?\n",
        "  And then returns to the prompt.\n",
        "\n",
        "────────────────────────────────────────\n",
        "❯\u{00A0}\n",
        "────────────────────────────────────────\n",
    );

    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    ledger.apply(&hook("p1", "UserPromptSubmit", None, None), 100);
    board.observe_ledger("claude", &ledger, 100);

    // Even with non-spinning title and idle-looking prompt, prose mentioning "Interrupted" never clears.
    let obs = observe_screen(prose_with_word, "\u{2733} Ready status check");
    assert_eq!(obs.interrupt_marker, None);
    assert!(!try_reconcile_with_fresh_read(&mut board, "claude", &ledger, obs, 200));
    assert_eq!(board.state("claude"), Attention::Working);
}
