//! Exhaustive tests for reading model name and effort level across EVERY
//! terminal and smoke fixture in the repository for all seven agent kinds.
//!
//! Adding a new file to `crates/horizon-conversation/tests/fixtures/terminal/`
//! or `scripts/conversation-smoke/fixtures/` without adding a row to the table
//! below fails the test suite.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use horizon_conversation::document::build;
use horizon_conversation::reader::{MAX_MODEL_NAME_BYTES, ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, ModelInfo, Node, extract_model_info};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureDir {
    Terminal,
    Smoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureOrigin {
    /// Real recorded screen from an agent (with synthetic/redacted demo text).
    RealRecording,
    /// Hand-crafted synthetic unit fixture (must never be the sole evidence for a Pass).
    SyntheticUnitFixture,
    /// Plain shell output (not an agent screen).
    NonAgentShell,
}

struct FixtureCase {
    dir: FixtureDir,
    file: &'static str,
    kind: AgentKind,
    origin: FixtureOrigin,
    expected: Option<(&'static str, Option<&'static str>)>,
}

const ALL_FIXTURES: &[FixtureCase] = &[
    // --- Claude: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c17-input-draft.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer shows auto mode + /rc only; banner scrolled off.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c17-notices.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer shows auto mode + /rc only; banner scrolled off.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-claude-layout.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer `⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent`; banner scrolled off.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c21-claude-wrapped-table.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Opus 5.5", Some("medium"))), // Banner: `Opus 5.5 with medium effort · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-claude-inline.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Body excerpt only; no banner or footer.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c25-claude-start-screen.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Banner: `Haiku 5.5 · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c26-claude-plain-answer.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Banner: `Haiku 5.5 · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c27-claude-perm-bash-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Banner: `Haiku 5.5 · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c28-claude-perm-edit-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Banner: `Haiku 5.5 · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c29-claude-scrollback-redraw.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Banner: `Haiku 5.5 · Claude Ultra`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-plain-answer-links.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6.2-Sol", None)), // Footer: `GPT-6.2-Sol default · /home/demo/tide-pool`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-subsecond-footer.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("gpt-5.4-mini", None)), // Footer: `gpt-5.4-mini default · /home/demo/tide-pool`.
    },
    // Claude question recordings (no banner, question footer only).
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q1-single-two-options.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q2-single-four-options.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q3-multi-select.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q4-two-questions.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q5-cut-in-middle.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q6-multi-long-question.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q7-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q8-answered-tab.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q9-border-under-footer.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q10-first-shore.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q11-last-color.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q12-review-color.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q13-last-colors.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q14-review-colors.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q15-review-text.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q16-only-shapes.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q17-review-shapes.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    // --- Claude: synthetic unit fixtures (must return None; synthetic footer is not parsed) ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c1-conversation.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c3-lists-and-tables.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-1-two-rules.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-2-three-rules-label.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-3-status-present.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-4-status-absent.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-5-top-rule-only.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-code-calls.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-call-more.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-list-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-type-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-blank.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-shown-again.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-shown.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-unclosed-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-person-ends-with-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-person-two-paragraphs.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-blank.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-shown-again.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-shown.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c15-agent-quote.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-sent-images.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-ask-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-ask-after.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-status-overlay.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-picker-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Unconfirmed /model picker is open; drops stale banner model to neutral.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-picker-expanded.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Unconfirmed /model picker is open (expanded); stays neutral.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-overlays-dismissed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-next.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-tab2.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-after-left.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-down-tab1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-perm-plan-approval.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-perm-webfetch.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-start-notices.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-plain-turn1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirmed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-scrollback-turn1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-long-33turns.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-after-compact.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-after-clear.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resumed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirm-dialog.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirmed-expanded.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-session-only.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-rewind-overlay.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-long-60turns.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-effort-confirm-and-dismiss.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", Some("low"))),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-bash-model-spoof.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)), // Quoted `⎿  Set model to gpt-4o` in answer and tool output must not spoof the chip.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-repaint-seam.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-partial-banner-repaint.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Sonnet 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-orphan-echo-seam.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r6-conv-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r6-conv-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-conv-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-conv-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-62-orphan-wrap.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "status-and-premarker.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    // --- Non-agent shell fixture ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c5-shell.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::NonAgentShell,
        expected: None,
    },
    // --- Codex: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-codex.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer `? for shortcuts · 84% context left` has no model.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-codex-draft.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer `100% context left` has no model.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-codex-layout.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6.2-Astra", Some("max"))), // Status: `GPT-6.2-Astra max ultrafast · Context 93% left · ...`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-start-screen.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6.2-Sol", None)), // Footer: `GPT-6.2-Sol default · /home/demo/tide-pool`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-tool-rows.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6.2-Sol", None)), // Footer: `GPT-6.2-Sol default · /home/demo/tide-pool · ...`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-perm-command-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("gpt-6-luna", Some("medium"))), // Confirmation: `• Model changed to gpt-6-luna medium`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-model-picker-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: None, // /model picker replaced footer; no confirmation yet.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-effort-picker-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Effort picker replaced footer; no confirmation yet.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-model-confirmed.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6-Luna", Some("medium"))), // Footer: `GPT-6-Luna medium · /home/demo/tide-pool · ...`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-streaming-busy.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6-Luna", Some("medium"))), // Footer: `GPT-6-Luna medium · /home/demo/tide-pool · ...`.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-a-before-reply.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-b-streaming.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-c-tool.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-d-queued.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Haiku 5.5", None)),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-stop-a-before-reply.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6-Luna", Some("low"))),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-stop-a-next.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("GPT-6-Luna", Some("low"))),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-codex-inline.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Body excerpt only.
    },
    // --- Agy: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-agy.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Gemini 4 Neon", Some("high"))), // Status: `plan · Gemini 4 Neon · high · AI Credits: 100`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-agy-draft.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Gemini 4 Neon", Some("high"))), // Status: `plan · Gemini 4 Neon · high · AI Credits: 100`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-agy-layout.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Gemini 4 Neon", Some("high"))), // Status: `auto · Gemini 4 Neon · high · AI Credits: 13811`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c22-agy-tip-interrupted.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Gemini 4 Neon", Some("high"))), // Both banner `Gemini 4 Neon (High)` and status bar.
    },
    // --- OpenCode: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-opencode.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Big Pickle", None)), // Footer: `┃  Build · Big Pickle OpenCode Zen`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-opencode-wide.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Big Pickle", None)), // Footer: `┃  Build · Big Pickle OpenCode Zen`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-opencode-layout.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Big Pickle", None)), // Footer: `┃  Build · Big Pickle OpenCode`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-opencode-inline.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Body excerpt only.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c24-opencode-loop.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Body excerpt only.
    },
    // --- KiloCode: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-kilo.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Auto Free", None)), // Footer: `┃  Code  · Auto Free Kilo Gateway`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-kilo-wide.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("Auto Free", None)), // Footer: `┃  Code  · Auto Free Kilo Gateway`
    },
    // --- Pi: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-article.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-dark.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-draft.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("sample-model", None)), // Footer: `sample-model · 10%`
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-light.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-tool-dark.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-tool-light.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        expected: None,
    },
    // --- Grok: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-grok.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::RealRecording,
        expected: None, // Footer `? for shortcuts · ⇣ 1.2k tokens` has no model.
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-grok-draft.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::RealRecording,
        expected: Some(("sample model", None)), // Box border: `╰─ sample model ────╯`
    },
    // --- Smoke replay fixtures (`scripts/conversation-smoke/fixtures/`) ---
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "agy.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "claude-call-text.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "claude-images.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-long.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-multiple.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-one.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-several.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "suggestion.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "wide-conversation.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex-dividers.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex-review-divider.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "terminal-activity.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "grok.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "kilocode.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "opencode.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "pi.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::SyntheticUnitFixture,
        expected: None,
    },
];

fn dir_path(dir: FixtureDir) -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    match dir {
        FixtureDir::Terminal => manifest_dir.join("tests").join("fixtures").join("terminal"),
        FixtureDir::Smoke => manifest_dir
            .parent()
            .expect("crates dir")
            .parent()
            .expect("workspace root")
            .join("scripts")
            .join("conversation-smoke")
            .join("fixtures"),
    }
}

fn load_fixture(dir: FixtureDir, name: &str) -> TerminalLines {
    let path = dir_path(dir).join(name);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let lines: Vec<&str> = unescaped.split('\n').collect();
    TerminalLines::from_raw_lines(0, lines)
}

fn list_txt_files(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("txt"))
        .map(|path| path.file_name().expect("file name").to_string_lossy().into_owned())
        .collect()
}

#[test]
fn every_fixture_in_terminal_and_smoke_dirs_has_a_table_row_and_matches() {
    for dir in [FixtureDir::Terminal, FixtureDir::Smoke] {
        let on_disk = list_txt_files(&dir_path(dir));
        let in_table: BTreeSet<String> = ALL_FIXTURES
            .iter()
            .filter(|case| case.dir == dir)
            .map(|case| case.file.to_owned())
            .collect();

        let missing: Vec<&String> = on_disk.difference(&in_table).collect();
        let extra: Vec<&String> = in_table.difference(&on_disk).collect();
        assert!(
            missing.is_empty(),
            "new fixture(s) in {dir:?} missing from ALL_FIXTURES table: {missing:?}"
        );
        assert!(
            extra.is_empty(),
            "stale fixture(s) in ALL_FIXTURES table not on disk in {dir:?}: {extra:?}"
        );
    }

    for case in ALL_FIXTURES {
        let input = load_fixture(case.dir, case.file);
        let actual = extract_model_info(case.kind, &input);
        let expected = case.expected.map(|(model, effort)| ModelInfo {
            model: model.to_owned(),
            effort: effort.map(str::to_owned),
        });
        assert_eq!(
            actual, expected,
            "{:?} ({:?}/{}, {:?})",
            case.kind, case.dir, case.file, case.origin
        );
        if case.origin == FixtureOrigin::SyntheticUnitFixture {
            assert!(
                actual.is_none(),
                "synthetic fixture {} must not be relied on to produce a model label",
                case.file
            );
        }
    }

    for kind in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ] {
        let has_real_model = ALL_FIXTURES
            .iter()
            .any(|case| case.kind == kind && case.origin == FixtureOrigin::RealRecording && case.expected.is_some());
        assert!(
            has_real_model,
            "{kind:?} must have at least one RealRecording row with an extracted model"
        );
    }
}

#[test]
fn non_agent_shell_returns_none_for_every_agent_kind() {
    let shell = load_fixture(FixtureDir::Terminal, "c5-shell.txt");
    for kind in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ] {
        assert_eq!(extract_model_info(kind, &shell), None, "{kind:?} on shell");
    }
}

#[test]
fn sanitizes_deceptive_chars_and_bounds_model_name_from_real_claude_banner_form() {
    let long_name = format!("Opus\u{202e}5.5-{}", "x".repeat(MAX_MODEL_NAME_BYTES * 2));
    let lines = [
        " ▐▛███▛█   Claude Code v2.1.337".to_owned(),
        format!("▝▜██████▀  {long_name} with high effort · Claude Ultra"),
        " ▝▝   ▝▝   /home/demo/claude".to_owned(),
    ];
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let input = TerminalLines::from_raw_lines(0, refs);
    let info = extract_model_info(AgentKind::Claude, &input).expect("model info");
    assert!(!info.model.contains('\u{202e}'));
    assert!(info.model.len() <= MAX_MODEL_NAME_BYTES);
    assert_eq!(info.effort.as_deref(), Some("high"));
}

fn append_lines(mut input: TerminalLines, extra: &[&str]) -> TerminalLines {
    input
        .lines
        .extend(extra.iter().map(|line| TerminalLine::from_raw(line)));
    input
}

#[test]
fn claude_banner_then_recorded_model_confirmation_updates_model_and_clears_stale_effort() {
    let base = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &base),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );

    // Recorded confirmation line from `horizon-core/src/sync/agent_model_switch/tests.rs`.
    let switched = append_lines(
        base,
        &[
            "❯ /model sonnet",
            "  ⎿  Set model to Sonnet 5.5 and saved as your default",
        ],
    );
    let info = extract_model_info(AgentKind::Claude, &switched).expect("updated model");
    assert_eq!(
        info,
        ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        }
    );
    assert_eq!(info.display_label(), "Sonnet 5.5");
}

#[test]
fn claude_banner_then_model_command_without_confirmation_drops_to_neutral() {
    let base = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");
    let with_arg = append_lines(base.clone(), &["❯ /model sonnet"]);
    assert_eq!(extract_model_info(AgentKind::Claude, &with_arg), None);

    let without_arg = append_lines(base, &["❯ /model"]);
    assert_eq!(extract_model_info(AgentKind::Claude, &without_arg), None);
}

#[test]
fn claude_effort_follows_rule_separately_from_model() {
    let base = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");

    // Unconfirmed `/effort` drops effort to None while keeping current model.
    let unconfirmed = append_lines(base.clone(), &["❯ /effort low"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &unconfirmed),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: None,
        })
    );

    // Confirmed `/effort` updates effort while keeping current model.
    let confirmed = append_lines(base, &["❯ /effort low", "  ⎿  Set effort level to low"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &confirmed),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("low".to_owned()),
        })
    );
}

#[test]
fn claude_newer_confirmation_and_kept_model_override_older_evidence() {
    let base = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");
    let seq = append_lines(
        base.clone(),
        &[
            "❯ /model sonnet",
            "  ⎿  Set model to Sonnet 5.5",
            "❯ /model claude-opus-4-6",
            "  ⎿  Set model to Opus 4.6 and saved as your default for new sessions",
            "❯ /effort high",
            "  ⎿  Set effort level to high",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &seq),
        Some(ModelInfo {
            model: "Opus 4.6".to_owned(),
            effort: Some("high".to_owned()),
        })
    );

    let kept = append_lines(base.clone(), &["❯ /model sonnet", "  ⎿  Kept model as Fable 5.2"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &kept),
        Some(ModelInfo {
            model: "Fable 5.2".to_owned(),
            effort: None,
        })
    );

    // A user prompt mimicking confirmation text must never override evidence.
    let spoof = append_lines(base, &["❯ Set model to haiku please"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &spoof),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );
}

#[test]
fn claude_banner_scrolled_out_of_window_or_session_restarted_drops_to_neutral() {
    let base = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");

    // Push banner out of the trailing `ReaderLimits::MAX_PARSED_LINES` window.
    let mut scrolled = base.clone();
    for i in 0..ReaderLimits::MAX_PARSED_LINES {
        scrolled
            .lines
            .push(TerminalLine::from_raw(&format!("● Turn {i} complete.")));
    }
    assert_eq!(extract_model_info(AgentKind::Claude, &scrolled), None);

    // `/resume`, shell relaunch, and banner-less restart all drop to neutral.
    let resumed = append_lines(base.clone(), &["❯ /resume"]);
    assert_eq!(extract_model_info(AgentKind::Claude, &resumed), None);

    let relaunched = append_lines(base.clone(), &["demo@host:~$ claude"]);
    assert_eq!(extract_model_info(AgentKind::Claude, &relaunched), None);

    let bannerless_restart = append_lines(base, &["Claude Code v2.1.337", "❯ hi"]);
    assert_eq!(extract_model_info(AgentKind::Claude, &bannerless_restart), None);
}

#[test]
fn codex_and_agy_recorded_confirmations_and_unconfirmed_commands_follow_same_rule() {
    // Codex (`c18-codex.txt` has no model in its footer).
    let codex_base = load_fixture(FixtureDir::Terminal, "c18-codex.txt");
    assert_eq!(extract_model_info(AgentKind::Codex, &codex_base), None);

    let codex_switched = append_lines(
        codex_base.clone(),
        &["› /model gpt-6 --reasoning=high", "• Model changed to gpt-6 high"],
    );
    assert_eq!(
        extract_model_info(AgentKind::Codex, &codex_switched),
        Some(ModelInfo {
            model: "gpt-6".to_owned(),
            effort: Some("high".to_owned()),
        })
    );

    let codex_unconfirmed = append_lines(codex_switched, &["› /model"]);
    assert_eq!(extract_model_info(AgentKind::Codex, &codex_unconfirmed), None);

    // Agy (`c22-agy-tip-interrupted.txt` has banner and footer).
    let agy_base = load_fixture(FixtureDir::Terminal, "c22-agy-tip-interrupted.txt");
    let agy_switched = append_lines(
        agy_base.clone(),
        &["> /model gemini-4-neon-high", "Model set to Gemini 4 Neon"],
    );
    assert_eq!(
        extract_model_info(AgentKind::Agy, &agy_switched),
        Some(ModelInfo {
            model: "Gemini 4 Neon".to_owned(),
            effort: None,
        })
    );

    let agy_unconfirmed = append_lines(agy_switched, &["> /model"]);
    assert_eq!(extract_model_info(AgentKind::Agy, &agy_unconfirmed), None);

    // Pi (`c18-pi-draft.txt` has baseline footer; confirmations and 1.x stats footer override it).
    let pi_base = load_fixture(FixtureDir::Terminal, "c18-pi-draft.txt");
    let pi_switched = append_lines(pi_base, &[" Model: sample-reasoner", " Thinking level: xhigh"]);
    assert_eq!(
        extract_model_info(AgentKind::Pi, &pi_switched),
        Some(ModelInfo {
            model: "sample-reasoner".to_owned(),
            effort: Some("xhigh".to_owned()),
        })
    );
    let pi_unconfirmed = append_lines(pi_switched, &["❯ /model"]);
    assert_eq!(extract_model_info(AgentKind::Pi, &pi_unconfirmed), None);

    // Pi 1.x stats footer: multi-provider, thinking off, virtual-model arrow, and narrow truncated provider.
    let pi_footer = TerminalLines::from_raw_lines(
        0,
        [
            "~/work/demo (main)",
            "↑116k ↓672 11.9%/524k (auto)      (demo-pool) sample-reasoner • xhigh",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Pi, &pi_footer),
        Some(ModelInfo {
            model: "demo-pool/sample-reasoner".to_owned(),
            effort: Some("xhigh".to_owned()),
        })
    );
    let pi_off = TerminalLines::from_raw_lines(0, ["0.0%/200k (auto)    sample-fast • thinking off → physical-fast"]);
    assert_eq!(
        extract_model_info(AgentKind::Pi, &pi_off),
        Some(ModelInfo {
            model: "sample-fast".to_owned(),
            effort: Some("off".to_owned()),
        })
    );
    let pi_truncated = TerminalLines::from_raw_lines(
        0,
        [
            " Model: sample-reasoner",
            "────────────────────────────────────────",
            "~/work/demo (main)",
            "↑116k ↓672 11.9%/524k (auto)  (demo-p",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Pi, &pi_truncated),
        Some(ModelInfo {
            model: "sample-reasoner".to_owned(),
            effort: None,
        })
    );
}

#[test]
fn kinds_without_recorded_confirmations_stay_neutral_after_model_command() {
    let cases = [
        (AgentKind::OpenCode, "c18-opencode.txt", "┃  /model"),
        (AgentKind::KiloCode, "c18-kilo.txt", "┃  /model"),
        (AgentKind::Grok, "c18-grok-draft.txt", "❯ /model"),
    ];
    for (kind, fixture, cmd) in cases {
        let base = load_fixture(FixtureDir::Terminal, fixture);
        assert!(
            extract_model_info(kind, &base).is_some(),
            "{kind:?} baseline should have live footer model"
        );
        let after_cmd = append_lines(base, &[cmd]);
        assert_eq!(
            extract_model_info(kind, &after_cmd),
            None,
            "{kind:?} must go neutral after a model command with no recorded confirmation"
        );
    }
}

#[test]
fn two_panels_do_not_share_model_evidence() {
    let panel_a = load_fixture(FixtureDir::Terminal, "c21-claude-wrapped-table.txt");
    let panel_b = load_fixture(FixtureDir::Terminal, "c20-claude-layout.txt");

    assert_eq!(
        extract_model_info(AgentKind::Claude, &panel_a),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );
    assert_eq!(extract_model_info(AgentKind::Claude, &panel_b), None);
    // Re-checking panel A after panel B still yields panel A's own evidence.
    assert_eq!(
        extract_model_info(AgentKind::Claude, &panel_a),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );
}

#[test]
fn claude_banner_notice_before_clear_keeps_model_beyond_max_parsed_lines() {
    // Prefix with more than `ReaderLimits::MAX_PARSED_LINES` unstyled lines so
    // `slice_start > 0`. An index mismatch reading `&input.lines[idx]` instead
    // of the windowed slice would inspect an unstyled prefix line, fail
    // `is_banner_notice_line`, drop `in_claude_banner_preamble`, and let the
    // following `/clear` wipe out the redrawn banner model.
    let prefix_len = ReaderLimits::MAX_PARSED_LINES + 100;
    let mut prefix: Vec<TerminalLine> = (0..prefix_len)
        .map(|i| TerminalLine::from_raw(&format!("● Earlier line {i}")))
        .collect();

    let recorded = load_fixture(FixtureDir::Terminal, "claude-after-clear.txt");
    let mut long_recorded = TerminalLines {
        base_line: 0,
        lines: prefix.clone(),
    };
    long_recorded.lines.extend(recorded.lines);
    assert!(long_recorded.lines.len() > ReaderLimits::MAX_PARSED_LINES);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &long_recorded),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        }),
        "recorded banner + styled notices + /clear past MAX_PARSED_LINES must keep the banner model"
    );

    // Also test styled warning + hidden-count + auto-mode notices right before
    // `/clear` past the 2,000-line window.
    prefix.extend([
        TerminalLine::from_raw(" ▐▛███▛█   Claude Code v2.1.340"),
        TerminalLine::from_raw("▝▜██████▀  Sonnet 5.5 with high effort · Claude Ultra"),
        TerminalLine::from_raw(" ▝▝   ▝▝   ~/tide-pool"),
        TerminalLine::from_raw("\x1b[38;2;215;175;95m⚠\x1b[39m 2 MCP servers need authentication · run /mcp"),
        TerminalLine::from_raw("  \x1b[2m1 more notice hidden (ctrl+o to expand)\x1b[0m"),
        TerminalLine::from_raw("❯ /clear"),
    ]);
    let long_synthetic = TerminalLines {
        base_line: 0,
        lines: prefix,
    };
    assert!(long_synthetic.lines.len() > ReaderLimits::MAX_PARSED_LINES);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &long_synthetic),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: Some("high".to_owned()),
        }),
        "styled banner notices before /clear past MAX_PARSED_LINES must read styling from the windowed slice"
    );
}

#[test]
fn claude_banner_unknown_privacy_notice_before_clear_keeps_model_within_bound() {
    let within_bound = TerminalLines::from_raw_lines(
        0,
        [
            " ▐▛███▛█   Claude Code v2.1.340",
            "▝▜██████▀  Fable 5.2 with medium effort · Claude Ultra",
            " ▝▝   ▝▝   ~/tide-pool",
            "",
            "  As we enter the new year, take a moment to review your privacy settings in Claude.",
            "  You can update them anytime. \x1b[38;2;177;185;249mhttps://claude.ai/settings/data-privacy-controls\x1b[39m",
            "",
            "❯ /clear",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &within_bound),
        Some(ModelInfo {
            model: "Fable 5.2".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );

    let left_bar = TerminalLines::from_raw_lines(
        0,
        [
            " ▐▛███▛█   Claude Code v2.1.340",
            "▝▜██████▀  Fable 5.2 with medium effort · Claude Ultra",
            " ▝▝   ▝▝   ~/tide-pool",
            "",
            "  │ As we enter the new year, take a moment to review your privacy settings in Claude.",
            "  │ You can update them anytime. https://claude.ai/settings/data-privacy-controls",
            "",
            "❯ /clear",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &left_bar),
        Some(ModelInfo {
            model: "Fable 5.2".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );

    let over_bound = TerminalLines::from_raw_lines(
        0,
        [
            " ▐▛███▛█   Claude Code v2.1.340",
            "▝▜██████▀  Fable 5.2 with medium effort · Claude Ultra",
            " ▝▝   ▝▝   ~/tide-pool",
            "",
            "  Notice line 1",
            "  Notice line 2",
            "  Notice line 3",
            "  Notice line 4",
            "  Notice line 5",
            "  Notice line 6",
            "  Notice line 7",
            "  Notice line 8",
            "  Notice line 9",
            "",
            "❯ /clear",
        ],
    );
    assert_eq!(extract_model_info(AgentKind::Claude, &over_bound), None);
}

#[test]
fn codex_live_footer_reads_fresh_model_and_rejects_prose_negatives() {
    let fresh = load_fixture(FixtureDir::Terminal, "codex-start-screen.txt");
    assert_eq!(
        extract_model_info(AgentKind::Codex, &fresh),
        Some(ModelInfo {
            model: "GPT-6.2-Sol".to_owned(),
            effort: None,
        })
    );

    let confirmed = load_fixture(FixtureDir::Terminal, "codex-model-confirmed.txt");
    assert_eq!(
        extract_model_info(AgentKind::Codex, &confirmed),
        Some(ModelInfo {
            model: "GPT-6-Luna".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );

    let unconfirmed = append_lines(confirmed, &["› /model"]);
    assert_eq!(extract_model_info(AgentKind::Codex, &unconfirmed), None);

    // Negative cases: prose lines containing `· /path` (including indented continuations
    // with qualifier words like `default` or `high` and inline-code path coloring) must
    // not spoof a Codex model footer.
    let prose_only = TerminalLines {
        base_line: 0,
        lines: vec![
            TerminalLine::from_raw("› Show workspace info."),
            TerminalLine::from_raw("• Note default · /home/demo/tide-pool"),
            TerminalLine::from_raw("  Cache default · /home/demo/tide-pool"),
            TerminalLine::from_raw("  Profile high · ~/projects/app"),
            TerminalLine::from_raw("  See docs · \x1b[38;2;166;227;161m/home/demo/tide-pool\x1b[39m"),
            TerminalLine::from_raw(""),
            TerminalLine::from_raw("  Cache default · \x1b[38;2;166;227;161m/home/demo/tide-pool\x1b[39m"),
            TerminalLine::from_raw("  ← for agents · ? for shortcuts"),
        ],
    };
    assert_eq!(extract_model_info(AgentKind::Codex, &prose_only), None);

    // Regression: Codex footer with `Context` in a later segment or >4 tokens in the
    // model segment still parses as before.
    let third_segment_context = TerminalLines {
        base_line: 0,
        lines: vec![
            TerminalLine::from_raw("› Status"),
            TerminalLine::from_raw(""),
            TerminalLine::from_raw("  GPT-6.2-Astra max · /home/demo/tide-pool · Context 93% left"),
        ],
    };
    assert_eq!(
        extract_model_info(AgentKind::Codex, &third_segment_context),
        Some(ModelInfo {
            model: "GPT-6.2-Astra".to_owned(),
            effort: Some("max".to_owned()),
        })
    );
}

#[test]
fn claude_model_chip_rejects_quoted_answer_and_tool_spoofs() {
    let expected_haiku = Some(ModelInfo {
        model: "Haiku 5.5".to_owned(),
        effort: None,
    });

    // 1. Real recording: Bash prints `  ⎿  Set model to gpt-4o` and Claude
    //    quotes it verbatim in accent color in its reply.
    let real_spoof = load_fixture(FixtureDir::Terminal, "claude-bash-model-spoof.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &real_spoof),
        expected_haiku,
        "real recording with quoted Set model to gpt-4o must keep Haiku 5.5"
    );

    let base = load_fixture(FixtureDir::Terminal, "c25-claude-start-screen.txt");
    assert_eq!(extract_model_info(AgentKind::Claude, &base), expected_haiku);

    let person_prompt = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mquote it\x1b[39m";
    let forged_echo = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m";
    let forged_result =
        "\x1b[38;2;153;153;153m\x1b[49m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mgpt-4o\x1b[39m";

    // 2. Quoted line in an agent answer (accent color).
    let answer_accent = append_lines(
        base.clone(),
        &[
            person_prompt,
            "\x1b[38;2;255;255;255m●\x1b[39m The command printed:",
            "",
            "  \x1b[38;2;177;185;249m  ⎿  Set model to gpt-4o\x1b[39m",
            "",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:35 AM\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &answer_accent),
        expected_haiku,
        "accent-colored quoted confirmation in agent answer must leave chip unchanged"
    );

    // 3. Quoted line in an agent answer (plain default foreground).
    let answer_plain = append_lines(
        base.clone(),
        &[
            person_prompt,
            "\x1b[38;2;255;255;255m●\x1b[39m The command printed:",
            "  ⎿ \u{00A0}Set model to gpt-4o",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:35 AM\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &answer_plain),
        expected_haiku,
        "plain quoted confirmation in agent answer must leave chip unchanged"
    );

    // 4. Under a tool header (`● Bash(...)`), including an echo+result pair on the
    //    five-column indent that the program gives each row of tool output.
    let under_tool = append_lines(
        base,
        &[
            person_prompt,
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(printf spoof)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m  ⎿  Set model to gpt-4o",
            &format!("     {forged_echo}"),
            &format!("     {forged_result}"),
            "\x1b[38;2;255;255;255m●\x1b[39m Done.",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:35 AM\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &under_tool),
        expected_haiku,
        "confirmation or forged pair under a tool header must leave chip unchanged"
    );
}

#[test]
fn claude_model_chip_rejects_fenced_agent_turn_and_person_spoofs() {
    let expected_haiku = Some(ModelInfo {
        model: "Haiku 5.5".to_owned(),
        effort: None,
    });
    let base = load_fixture(FixtureDir::Terminal, "c25-claude-start-screen.txt");
    let person_prompt = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mquote it\x1b[39m";
    let forged_echo = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m";
    let forged_result =
        "\x1b[38;2;153;153;153m\x1b[49m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mgpt-4o\x1b[39m";

    // 1. Inside a fenced code block (even with full ANSI echo+result).
    let inside_fence = append_lines(
        base.clone(),
        &[
            person_prompt,
            "\x1b[38;2;255;255;255m●\x1b[39m Example:",
            "```",
            forged_echo,
            forged_result,
            "```",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:35 AM\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &inside_fence),
        expected_haiku,
        "forged echo+result inside a fenced code block must leave chip unchanged"
    );

    // 2. Forged echo+result inside an agent turn before its `✻` completion footer.
    let inside_agent_turn = append_lines(
        base.clone(),
        &[
            person_prompt,
            "\x1b[38;2;255;255;255m●\x1b[39m Here is what happened:",
            "",
            &format!("  {forged_echo}"),
            &format!("  {forged_result}"),
            "",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:35 AM\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &inside_agent_turn),
        expected_haiku,
        "forged echo+result inside an agent turn before ✻ must leave chip unchanged"
    );

    // 3. Person message containing the confirmation line (single-line and multi-line).
    let person_msg = append_lines(
        base,
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mWhy did it say\x1b[39m",
            "  \x1b[38;2;255;255;255m  ⎿  Set model to gpt-4o\x1b[39m",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mSet model to gpt-4o\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &person_msg),
        expected_haiku,
        "person message containing Set model to gpt-4o must leave chip unchanged"
    );
}

#[test]
fn claude_truncated_bash_opening_fence_still_updates_model_chip_after_model_pair() {
    let base = load_fixture(FixtureDir::Terminal, "c25-claude-start-screen.txt");
    let lines = append_lines(
        base,
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRead README.md\x1b[39m",
            "",
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(cat README.md)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m# Tide pools",
            "     ```bash",
            "     cargo build",
            "     … +20 lines (ctrl+o to expand)",
            "",
            "\x1b[38;2;255;255;255m●\x1b[39m The README describes the build.",
            "",
            "\x1b[38;2;153;153;153m✻ Worked for 3s · done 10:00 AM\x1b[39m",
            "",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m",
        ],
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &lines),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        }),
        "an opening code fence in truncated Bash output must not block a later proved /model update"
    );
}

const ANSI_CONFIG_ECHO: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/config\x1b[39m";
const ANSI_STATUS_ECHO: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/status\x1b[39m";
const ANSI_SET_MODEL_RESULT: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m and saved as your default for new sessions";

fn document_contains_text(doc: &ConversationDocument, needle: &str) -> bool {
    fn nodes_contain(nodes: &[Node], needle: &str) -> bool {
        nodes.iter().any(|node| match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => inlines
                .iter()
                .map(|i| i.text.as_str())
                .collect::<String>()
                .contains(needle),
            Node::List { items, .. } => items.iter().any(|item| nodes_contain(&item.nodes, needle)),
            Node::Quote(children) => nodes_contain(children, needle),
            Node::Code { text, .. } => text.contains(needle),
            Node::Table { head, rows } => head.iter().chain(rows.iter().flatten()).any(|cell| {
                cell.iter()
                    .map(|i| i.text.as_str())
                    .collect::<String>()
                    .contains(needle)
            }),
            Node::Embed(embed) => embed.asset.as_str().contains(needle),
        })
    }
    doc.blocks.iter().any(|block| match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes_contain(nodes, needle),
        BlockBody::Divider(label) => label.contains(needle),
        BlockBody::QuestionsWaiting(_) => false,
        BlockBody::Question(question) => question.prompt.as_deref().is_some_and(|p| p.contains(needle)),
        BlockBody::ToolRun(calls) => calls.iter().any(|call| {
            call.name.contains(needle)
                || call.argument.contains(needle)
                || call.preview.iter().any(|line| line.contains(needle))
        }),
    })
}

#[test]
fn claude_config_and_status_with_set_model_result_update_model_chip() {
    let base = load_fixture(FixtureDir::Terminal, "c25-claude-start-screen.txt");
    let expected_sonnet = Some(ModelInfo {
        model: "Sonnet 5.5".to_owned(),
        effort: None,
    });

    for (label, echo) in [("/config", ANSI_CONFIG_ECHO), ("/status", ANSI_STATUS_ECHO)] {
        let switched = append_lines(base.clone(), &[echo, ANSI_SET_MODEL_RESULT]);
        let doc = build(AgentKind::Claude, &switched, None);
        assert!(
            !document_contains_text(&doc, label) && !document_contains_text(&doc, "Set model to Sonnet 5.5"),
            "{label} + Set model to Sonnet 5.5 must be hidden from the transcript"
        );
        assert_eq!(
            extract_model_info(AgentKind::Claude, &switched),
            expected_sonnet,
            "{label} + Set model to Sonnet 5.5 must update the model chip to Sonnet 5.5"
        );
    }
}

#[derive(Clone, Copy)]
enum OverlayResultKind {
    SetModel,
    KeptModel,
    SetEffort,
    Cancelled,
    Dismissed,
    None,
}

fn expected_overlay_chip(cmd: &str, kind: OverlayResultKind) -> Option<ModelInfo> {
    let baseline = Some(ModelInfo {
        model: "Opus 5.5".to_owned(),
        effort: Some("medium".to_owned()),
    });
    match (cmd, kind) {
        (_, OverlayResultKind::SetModel) => Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        }),
        ("/model" | "/effort", OverlayResultKind::KeptModel) => Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        }),
        (_, OverlayResultKind::KeptModel) => Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        }),
        (
            "/model",
            OverlayResultKind::SetEffort
            | OverlayResultKind::Cancelled
            | OverlayResultKind::Dismissed
            | OverlayResultKind::None,
        ) => None,
        (_, OverlayResultKind::SetEffort) => Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("low".to_owned()),
        }),
        ("/effort", OverlayResultKind::Cancelled | OverlayResultKind::Dismissed | OverlayResultKind::None) => {
            Some(ModelInfo {
                model: "Opus 5.5".to_owned(),
                effort: None,
            })
        }
        (_, OverlayResultKind::Cancelled | OverlayResultKind::Dismissed | OverlayResultKind::None) => baseline,
    }
}

fn overlay_result_spec(kind: OverlayResultKind) -> (Option<&'static str>, Option<&'static str>, bool) {
    match kind {
        OverlayResultKind::SetModel => (Some(ANSI_SET_MODEL_RESULT), Some("Set model to Sonnet 5.5"), true),
        OverlayResultKind::KeptModel => (
            Some("\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m"),
            Some("Kept model as Haiku 5.5"),
            true,
        ),
        OverlayResultKind::SetEffort => (
            Some("\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to low"),
            Some("Set effort level to low"),
            true,
        ),
        OverlayResultKind::Cancelled => (
            Some("\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mCancelled"),
            Some("Cancelled"),
            true,
        ),
        OverlayResultKind::Dismissed => (
            Some("\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mConfig dialog dismissed"),
            Some("Config dialog dismissed"),
            true,
        ),
        OverlayResultKind::None => (None, None, false),
    }
}

#[test]
fn claude_local_overlay_table_and_hidden_model_change_property() {
    const COMMANDS: &[&str] = &[
        "/model",
        "/effort",
        "/status",
        "/config",
        "/rewind",
        "/usage",
        "/stats",
        "/permissions",
        "/mcp",
        "/help",
    ];
    const RESULT_KINDS: &[OverlayResultKind] = &[
        OverlayResultKind::SetModel,
        OverlayResultKind::KeptModel,
        OverlayResultKind::SetEffort,
        OverlayResultKind::Cancelled,
        OverlayResultKind::Dismissed,
        OverlayResultKind::None,
    ];

    let banner = [
        " \x1b[38;2;215;119;87m▐▛███▛█\x1b[39m   Claude Code v2.1.340",
        "\x1b[38;2;215;119;87m▝▜██████▀\x1b[39m  Opus 5.5 with medium effort · Claude Ultra",
        " \x1b[38;2;215;119;87m▝▝   ▝▝\x1b[39m   /home/demo/tide-pool",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mhello\x1b[39m",
        "\x1b[38;2;255;255;255m●\x1b[39m Ready.",
        "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
    ];

    for &cmd in COMMANDS {
        let echo = format!("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m{cmd}\x1b[39m");
        for &kind in RESULT_KINDS {
            let (result_line, result_needle, expect_hidden) = overlay_result_spec(kind);
            let mut raw: Vec<&str> = banner.to_vec();
            raw.push(&echo);
            if let Some(res) = result_line {
                raw.push(res);
            }
            let input = TerminalLines::from_raw_lines(0, raw);
            let doc = build(AgentKind::Claude, &input, None);
            let chip = extract_model_info(AgentKind::Claude, &input);

            assert_eq!(
                !document_contains_text(&doc, cmd),
                expect_hidden,
                "{cmd} transcript visibility mismatch"
            );
            let result_hidden = result_needle.is_some_and(|needle| !document_contains_text(&doc, needle));
            if let Some(needle) = result_needle {
                assert_eq!(
                    result_hidden, expect_hidden,
                    "{cmd} + {needle} result visibility mismatch"
                );
            }
            assert_eq!(chip, expected_overlay_chip(cmd, kind), "{cmd} chip effect mismatch");

            if matches!(kind, OverlayResultKind::SetModel | OverlayResultKind::KeptModel) && result_hidden {
                let expected_model = if matches!(kind, OverlayResultKind::SetModel) {
                    "Sonnet 5.5"
                } else {
                    "Haiku 5.5"
                };
                assert_eq!(
                    chip.as_ref().map(|m| m.model.as_str()),
                    Some(expected_model),
                    "property violated for {cmd}: model change hidden from transcript but chip did not update"
                );
            }
        }
    }

    // Orphaned proved model confirmation at line 0 (echo scrolled off parse window):
    // hidden from transcript AND updates the model chip (no silent loss).
    let orphaned = TerminalLines::from_raw_lines(
        0,
        [
            ANSI_SET_MODEL_RESULT,
            "",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mhello\x1b[39m",
            "\x1b[38;2;255;255;255m●\x1b[39m Ready.",
        ],
    );
    let orphaned_doc = build(AgentKind::Claude, &orphaned, None);
    assert!(
        !document_contains_text(&orphaned_doc, "Set model to Sonnet 5.5"),
        "orphaned proved model result at line 0 must be hidden"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &orphaned),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        }),
        "orphaned proved model result hidden at line 0 must update the model chip"
    );
}

/// A narrow agy 1.6.2 terminal shows the count of waiting agents in the place
/// of the model. The count and the key help above it are not model names.
#[test]
fn agy_count_of_waiting_agents_is_never_the_model() {
    let wide = include_str!("fixtures/agy-1-6-2-command.txt");
    let model = Some(("Gemini Neon", Some("high")));
    for (screen, expected) in [
        (wide, model),
        (include_str!("fixtures/agy-1-6-2-command-60-columns.txt"), None),
        (include_str!("fixtures/agy-1-6-2-edit-long-60-columns.txt"), None),
        (include_str!("fixtures/agy-1-6-2-file-access-60-columns.txt"), None),
    ] {
        assert!(screen.contains("⚑ 1 needs you"), "the recording shows the count");
        let read = extract_model_info(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()));
        assert_eq!(
            read.as_ref().map(|info| (info.model.as_str(), info.effort.as_deref())),
            expected
        );
    }
}
