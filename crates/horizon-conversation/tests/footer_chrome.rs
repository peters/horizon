//! Exhaustive regression tests verifying that terminal UI chrome (footer hints,
//! mode lines, context meters, key legends, input box borders, and non-status
//! timing lines) stays out of conversation blocks across every real recording
//! of all seven agent kinds, while the same text inside code blocks, quotes,
//! and prose stays intact.
//!
//! Adding a new file to `crates/horizon-conversation/tests/fixtures/terminal/`
//! or `scripts/conversation-smoke/fixtures/` without adding a row to
//! `ALL_FIXTURES` fails the test suite.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureDir {
    Terminal,
    Smoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureOrigin {
    /// Real recorded screen from an agent (with synthetic/redacted demo text).
    RealRecording,
    /// Real recorded fresh agent start screen with zero turns (no conversation form).
    RealStartScreen,
    /// Hand-crafted synthetic unit fixture.
    SyntheticUnitFixture,
    /// Plain shell output (not an agent screen).
    NonAgentShell,
}

struct FixtureCase {
    dir: FixtureDir,
    file: &'static str,
    kind: AgentKind,
    origin: FixtureOrigin,
    /// Chrome line substrings present in the recording that must stay out of blocks.
    forbidden_chrome: &'static [&'static str],
    /// Expected live status line (proving status lines keep working).
    expected_status: Option<&'static str>,
}

const ALL_FIXTURES: &[FixtureCase] = &[
    // --- Claude: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c17-input-draft.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "auto mode on (shift+tab to cycle)",
            "Now using usage credits /rc",
            "onto another line of the input box",
        ],
        expected_status: Some("Crunched for 1s · done 6:18 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c17-notices.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "auto mode on · 3 background tasks",
            "Now using usage credits /rc",
            "e? https://example.com/billing/0000-AAAA-BBBB",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-claude-layout.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["auto mode on (shift+tab to cycle)", "← 1 agent", "ctrl+o to expand"],
        expected_status: Some("Cooked for 10s · done 8:56 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c21-claude-wrapped-table.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.337",
            "Opus 5.5 with medium effort",
            "auto mode on (shift+tab to cycle)",
            "esc to interrupt",
            "tmux focus-events off",
        ],
        expected_status: Some("Unraveling… (7s · ↓ 275 tokens)"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-claude-inline.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c25-claude-start-screen.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealStartScreen,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "auto mode on (shift+tab to cycle)",
            "You've used 79% of your weekly limit",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c26-claude-plain-answer.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Claude Code v2.1.340", "auto mode on (shift+tab to cycle)"],
        expected_status: Some("Brewed for 2s · done 10:32 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c27-claude-perm-bash-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Claude Code v2.1.340", "Tab to amend", "Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c28-claude-perm-edit-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Claude Code v2.1.340", "Tab to amend", "Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c29-claude-scrollback-redraw.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Claude Code v2.1.340", "manual mode on · ? for shortcuts"],
        expected_status: Some("Churned for 3s · done 10:37 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-plain-answer-links.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Ask Codex to do anything",
            "for agents · ? for shortcuts",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-subsecond-footer.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.175.0)",
            "Worked for <1s",
            "Ask Codex to do anything",
            "for agents · ? for shortcuts",
        ],
        expected_status: None,
    },
    // Claude question recordings (question key legends and box chrome stay out of prose blocks).
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q1-single-two-options.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q2-single-four-options.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q3-multi-select.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q4-two-questions.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · Tab/Arrow keys to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q5-cut-in-middle.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q6-multi-long-question.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q7-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q8-answered-tab.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · Tab/Arrow keys to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q9-border-under-footer.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q10-first-shore.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · Tab/Arrow keys to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q11-last-color.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · Tab/Arrow keys to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q12-review-color.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q13-last-colors.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · Tab/Arrow keys to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q14-review-colors.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q15-review-text.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q16-only-shapes.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Enter to select · ↑/↓ to navigate · Esc to cancel"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "q17-review-shapes.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    // --- Claude: synthetic unit fixtures ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c1-conversation.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c3-lists-and-tables.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-1-two-rules.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-2-three-rules-label.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-3-status-present.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-4-status-absent.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c13-box-5-top-rule-only.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-code-calls.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-call-more.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-list-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-ends-with-type-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-blank.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-shown-again.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-marker-shown.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-agent-unclosed-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-person-ends-with-call.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-person-two-paragraphs.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-blank.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-shown-again.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c14-tool-marker-shown.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c15-agent-quote.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-sent-images.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-ask-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Ask · Tide zone", "↑/↓ to navigate"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-ask-after.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["⏸ manual mode on · ? for shortcuts"],
        expected_status: Some("Cogitated for 2s · done 10:39 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-status-overlay.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["←/→ to switch · Esc to close", "System diagnostics"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-picker-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Select model",
            "More models",
            "Settings dialog dismissed",
            "Enter to save · Esc to cancel",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-picker-expanded.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Select model",
            "More models",
            "Enter to collapse · Esc to cancel",
            "Fable 5.1",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-overlays-dismissed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "⏸ manual mode on · ? for shortcuts",
            "Settings dialog dismissed",
            "Kept model as Haiku 5.5",
            "Set model to Haiku 5.5",
        ],
        expected_status: Some("Cogitated for 2s · done 10:39 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-next.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-multi-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-open.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-tab2.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-after-left.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-down-tab1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-question-mq-review.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["to navigate · ←/→ to switch"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-perm-plan-approval.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Would you like to proceed?", "ctrl+g to edit in Vim"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-perm-webfetch.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Do you want to allow Claude to fetch this content?",
            "ctrl+x r to report unwanted prompt",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-start-notices.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealStartScreen,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-plain-turn1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Sautéed for 14s · done 1:13 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirmed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Kept model as Haiku 5.5",
            "Set model to Sonnet 5.5",
            "Enter to collapse · Esc to cancel",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-scrollback-turn1.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "accept edits on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 4s · done 1:27 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-long-33turns.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "accept edits on (shift+tab to cycle)",
        ],
        expected_status: Some("Churned for 1s · done 1:31 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-after-compact.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Earlier messages are saved in",
            "Compacted (ctrl+o to see full summary)",
            "accept edits on (shift+tab to cycle)",
        ],
        expected_status: Some("Churned for 1s · done 1:31 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-after-clear.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "MARKER_16",
            "accept edits on (shift+tab to cycle)",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resumed.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "MCP servers need authentication",
            "Fable 5.2 is here",
            "more notice hidden",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 1:33 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirm-dialog.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Switch model?",
            "Enter to confirm · Esc to cancel",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-confirmed-expanded.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "auto mode on (shift+tab to cycle)",
            "Set model to Sonnet 5.5",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-model-session-only.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "plan mode on (shift+tab to cycle)",
            "Set model to Sonnet 5.5",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-rewind-overlay.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Restore the code and/or conversation",
            "Enter to continue · Esc to cancel",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-long-60turns.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 5:42 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-effort-confirm-and-dismiss.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Cooked for 1s · done 10:32 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-bash-model-spoof.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 2s · done 10:35 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-repaint-seam.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 2s · done 10:35 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-partial-banner-repaint.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Crunched for 1s · done 12:51 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-orphan-echo-seam.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 12:54 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r6-conv-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Cooked for 1s · done 2:28 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r6-conv-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Cooked for 1s · done 2:28 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-conv-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 2:32 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-conv-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 2:32 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-62.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 2:32 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-120.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Worked for 1s · done 2:32 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-resize-r18-term-62-orphan-wrap.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Claude Code v2.1.340",
            "Fable 5.2 is here",
            "more notice hidden",
            "Auto mode lets Claude",
            "Config dialog dismissed",
            "Settings dialog dismissed",
            "Set effort level to low",
            "auto mode on (shift+tab to cycle)",
        ],
        expected_status: Some("Cogitated for 1s · done 2:46 PM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "status-and-premarker.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    // --- Non-agent shell fixture ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c5-shell.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::NonAgentShell,
        forbidden_chrome: &[],
        expected_status: None,
    },
    // --- Codex: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-codex.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["OpenAI Codex", "? for shortcuts · 84% context left"],
        expected_status: Some("Working (4s • esc to interrupt)"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-codex-draft.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Unsent sample draft", "100% context left"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-codex-layout.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Worked for 12s • 8:52 PM",
            "this is a draft that I have not sent yet",
            "GPT-6.2-Astra max ultrafast",
            "Context 93% left",
            "weekly 27% left",
            "2 warnings · f2 to view",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-codex-inline.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Worked for 6s • 22:55"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-start-screen.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealStartScreen,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "GPT-6.2-Sol default",
            "? for shortcuts",
            "2 warnings · f2 to view",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-tool-rows.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Worked for 4s • 01:02",
            "Worked for 10s • 01:02",
            "Ask Codex to do anything",
            "GPT-6.2-Sol default",
            "? for shortcuts",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-perm-command-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Worked for 10s • 01:02",
            "Press enter to confirm or esc to cancel",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-model-picker-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Select Model and Effort",
            "enter select · esc back",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-effort-picker-open.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Select Reasoning Level for GPT-6-Luna",
            "enter default · s session · esc back",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-model-confirmed.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Ask Codex to do anything",
            "GPT-6-Luna medium",
            "? for shortcuts",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-streaming-busy.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "OpenAI Codex (v0.174.0)",
            "Ask Codex to do anything",
            "GPT-6-Luna medium",
            "← for agents · esc to interrupt",
        ],
        expected_status: Some("Working…"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-a-before-reply.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "plan mode on",
            "shift+tab to cycle",
            "Write a 50-line essay about coastal kelp forests.",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-b-streaming.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["plan mode on", "shift+tab to cycle", "esc to interrupt"],
        expected_status: Some("Working…"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-c-tool.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["auto mode on", "shift+tab to cycle"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "claude-stop-d-queued.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "auto mode on",
            "shift+tab to cycle",
            "Write a 35-line rhyming poem about tide pools.",
        ],
        expected_status: Some("Baked for 1s · done 5:37 AM"),
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-stop-a-before-reply.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Ask Codex to do anything", "GPT-6-Luna low", "? for shortcuts"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "codex-stop-a-next.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Ask Codex to do anything", "GPT-6-Luna low", "? for shortcuts"],
        expected_status: None,
    },
    // --- Agy: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-agy.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Thought for 5s, checking files",
            "? for shortcuts",
            "plan · Gemini 4 Neon · high · AI Credits: 100",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-agy-draft.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Unsent sample draft",
            "? for shortcuts",
            "plan · Gemini 4 Neon · high · AI Credits: 100",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-agy-layout.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Thought for 14s, 1.4k tokens",
            "ctrl+o to expand",
            "? for shortcuts",
            "auto · Gemini 4 Neon · high · AI Credits: 13811",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c22-agy-tip-interrupted.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Antigravity CLI 1.5.24",
            "Thought for 5.3s",
            "Auto is now the default agent mode",
            "Press Shift+Tab to switch agent modes",
            "esc to dismiss",
            "? for shortcuts",
            "auto · Gemini 4 Neon · high · AI Credits: 13705",
        ],
        expected_status: None,
    },
    // --- OpenCode: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-opencode.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Build · example · 90ms",
            "Unsent sample draft",
            "Build · Big Pickle OpenCode Zen",
            "ctrl+p commands",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-opencode-wide.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Build · example · 90ms",
            "Unsent sample draft",
            "Build · Big Pickle OpenCode Zen",
            "ctrl+p commands",
            "Getting started",
            "OpenCode 1.18.27",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c20-opencode-layout.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "+ Thought: 89ms",
            "Build · Big Pickle · 8.2s",
            "Build · Big Pickle OpenCode",
            "22.3K (11%)  ctrl+p commands",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c23-opencode-inline.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["+ Thought: 515ms"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c24-opencode-loop.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    // --- KiloCode: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-kilo.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Code · example · 90ms",
            "Unsent sample draft",
            "Code  · Auto Free Kilo Gateway",
            "ctrl+p commands",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-kilo-wide.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Code · example · 90ms",
            "Unsent sample draft",
            "Code  · Auto Free Kilo Gateway",
            "ctrl+p commands",
            "Kilo 7.8.40",
            "Code Indexing",
        ],
        expected_status: None,
    },
    // --- Pi: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-article.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-dark.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-draft.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[
            "Unsent sample draft for the editor",
            "Sample folder",
            "sample-model · 10%",
        ],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-light.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-tool-dark.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-pi-tool-light.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &[],
        expected_status: None,
    },
    // --- Grok: real recordings ---
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-grok.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["? for shortcuts · ⇣ 1.2k tokens"],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Terminal,
        file: "c18-grok-draft.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::RealRecording,
        forbidden_chrome: &["Unsent sample draft", "sample model"],
        expected_status: None,
    },
    // --- Smoke replay fixtures (synthetic) ---
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "agy.txt",
        kind: AgentKind::Agy,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "claude-call-text.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "claude-images.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-long.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-multiple.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-one.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "question-several.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "suggestion.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "wide-conversation.txt",
        kind: AgentKind::Claude,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex-dividers.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "codex-review-divider.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "terminal-activity.txt",
        kind: AgentKind::Codex,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[
            "Making room to continue.",
            "Messages to be submitted",
            "Include the beach.",
        ],
        expected_status: Some("Compacting context (6s • esc to interrupt)"),
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "grok.txt",
        kind: AgentKind::Grok,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "kilocode.txt",
        kind: AgentKind::KiloCode,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "opencode.txt",
        kind: AgentKind::OpenCode,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
    },
    FixtureCase {
        dir: FixtureDir::Smoke,
        file: "pi.txt",
        kind: AgentKind::Pi,
        origin: FixtureOrigin::SyntheticUnitFixture,
        forbidden_chrome: &[],
        expected_status: None,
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

fn collect_node_texts(nodes: &[Node], out: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                out.push(inlines.iter().map(|i| i.text.as_str()).collect());
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_node_texts(&item.nodes, out);
                }
            }
            Node::Quote(children) => collect_node_texts(children, out),
            Node::Code { text, .. } => out.push(text.clone()),
            Node::Table { head, rows } => {
                for cell in head {
                    out.push(cell.iter().map(|i| i.text.as_str()).collect());
                }
                for row in rows {
                    for cell in row {
                        out.push(cell.iter().map(|i| i.text.as_str()).collect());
                    }
                }
            }
            Node::Embed(embed) => out.push(embed.fallback.clone()),
        }
    }
}

fn collect_document_texts(doc: &ConversationDocument) -> Vec<String> {
    let mut out = Vec::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => collect_node_texts(nodes, &mut out),
            BlockBody::ToolRun(calls) => {
                for call in calls {
                    out.push(call.name.clone());
                    out.push(call.argument.clone());
                    out.extend(call.preview.iter().cloned());
                }
            }
            BlockBody::Question(q) => {
                out.push(q.title.clone());
                if let Some(prompt) = &q.prompt {
                    out.push(prompt.clone());
                }
                for opt in &q.options {
                    out.push(opt.label.clone());
                    if let Some(desc) = &opt.description {
                        out.push(desc.clone());
                    }
                }
            }
            BlockBody::Divider(label) => {
                out.push(label.clone());
            }
            BlockBody::QuestionsWaiting(count) => {
                out.push(horizon_conversation::questions_waiting_label(*count));
            }
        }
    }
    out
}

fn build_from_lines(kind: AgentKind, lines: &[&str]) -> ConversationDocument {
    let input = TerminalLines::from_raw_lines(0, lines.iter().copied());
    let doc = build(kind, &input, None);
    assert_eq!(doc.validate(), Ok(()), "built document must validate");
    doc
}

#[test]
fn every_fixture_has_a_table_row_and_real_recordings_keep_chrome_out_of_blocks() {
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
        if !matches!(
            case.origin,
            FixtureOrigin::RealRecording | FixtureOrigin::RealStartScreen
        ) {
            continue;
        }
        let input = load_fixture(case.dir, case.file);
        let doc = build(case.kind, &input, None);
        assert_eq!(
            doc.validate(),
            Ok(()),
            "document validation failed for {:?}/{}",
            case.dir,
            case.file
        );
        if case.origin == FixtureOrigin::RealStartScreen {
            assert!(
                !doc.has_conversation_form,
                "real start screen {} ({:?}) must have no conversation form",
                case.file, case.kind
            );
        } else {
            assert!(
                doc.has_conversation_form,
                "real recording {} ({:?}) must retain conversation form",
                case.file, case.kind
            );
        }
        assert_eq!(
            doc.status.as_ref().map(|s| s.text.as_str()),
            case.expected_status,
            "status mismatch for {} ({:?})",
            case.file,
            case.kind
        );

        let all_texts = collect_document_texts(&doc);
        for &chrome in case.forbidden_chrome {
            assert!(
                !all_texts.iter().any(|text| text.contains(chrome)),
                "chrome text {chrome:?} leaked into blocks of {} ({:?}): {all_texts:?}",
                case.file,
                case.kind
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
        assert!(
            ALL_FIXTURES
                .iter()
                .any(|case| case.kind == kind && case.origin == FixtureOrigin::RealRecording),
            "{kind:?} must have at least one RealRecording row"
        );
    }
}

#[test]
fn codex_timing_and_footer_text_stays_inside_code_quote_and_prose() {
    let screen = [
        "› Show how Codex formats timing and footer lines.",
        "",
        "• Here is the literal text inside a code block, a quote, and prose:",
        "",
        "  \x1b[38;2;198;120;221mlet\x1b[0m \x1b[38;2;224;108;117mtiming\x1b[0m = \x1b[38;2;152;195;121m\"Worked for 6s • 22:55\"\x1b[0m;",
        "  \x1b[38;2;198;120;221mlet\x1b[0m \x1b[38;2;224;108;117mfooter\x1b[0m = \x1b[38;2;152;195;121m\"? for shortcuts · 84% context left\"\x1b[0m;",
        "",
        "  ```text",
        "\x1b[2m  Worked for 6s • 22:55",
        "  ? for shortcuts · 84% context left",
        "  ```",
        "",
        "  │ Worked for 6s • 22:55",
        "  > ? for shortcuts · 84% context left",
        "",
        "  Worked for 6s • 22:55",
        "  ? for shortcuts · 84% context left",
        "",
        "\x1b[2m  Worked for 6s • 22:55",
        "  This sentence immediately follows on the next line.",
        "",
        "\x1b[2m  Worked for 6s • 22:55",
    ];

    let doc = build_from_lines(AgentKind::Codex, &screen);
    let agent_nodes = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block must exist");

    let has_code_timing = agent_nodes.iter().any(|n| {
        matches!(
            n,
            Node::Code { text, .. }
                if text.contains("Worked for 6s • 22:55")
                    && text.contains("? for shortcuts · 84% context left")
        )
    });
    assert!(
        has_code_timing,
        "code block must keep timing and shortcut lines: {agent_nodes:?}"
    );

    let quote_texts: Vec<String> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Quote(children) => {
                let mut t = Vec::new();
                collect_node_texts(children, &mut t);
                Some(t.join("\n"))
            }
            _ => None,
        })
        .collect();
    assert!(
        quote_texts.iter().any(|t| t.contains("Worked for 6s • 22:55")),
        "quote must keep timing line: {quote_texts:?}"
    );
    assert!(
        quote_texts
            .iter()
            .any(|t| t.contains("? for shortcuts · 84% context left")),
        "quote must keep shortcut line: {quote_texts:?}"
    );

    let para_texts: Vec<String> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(inlines) => Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect();
    let has_fenced_dim_timing = agent_nodes.iter().any(|n| {
        matches!(
            n,
            Node::Code { text, .. }
                if text.contains("Worked for 6s • 22:55\n? for shortcuts · 84% context left")
        )
    });
    assert!(
        has_fenced_dim_timing,
        "fenced literal block must keep dim timing line inside Code node: {agent_nodes:?}"
    );
    assert!(
        para_texts
            .iter()
            .any(|t| t.contains("Worked for 6s • 22:55") && t.contains("? for shortcuts · 84% context left")),
        "unstyled prose must keep timing and shortcut lines: {para_texts:?}"
    );
    assert!(
        para_texts
            .iter()
            .any(|t| t.contains("Worked for 6s • 22:55") && t.contains("This sentence immediately follows")),
        "mid-paragraph dim line must stay in prose: {para_texts:?}"
    );
    assert!(
        para_texts.last().is_none_or(|t| t != "Worked for 6s • 22:55"),
        "trailing isolated dim timing chrome line must be dropped: {para_texts:?}"
    );
}

#[test]
fn codex_worked_timing_footer_forms_are_stripped() {
    let valid_footers = [
        "\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s · 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s • 03:38\x1b[0m",
        "\x1b[2m  Worked for <1s · 03:38\x1b[0m",
        "\x1b[2m  Worked for <1s • Dec 10 at 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s • Dec 10, 2025 at 15:38\x1b[0m",
        "\x1b[2m  Worked for <1s\x1b[0m",
        "\x1b[2m  Worked for 4s • 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for 59s • 23:59\x1b[0m",
        "\x1b[2m  Worked for 1m 0s • 10:57 PM\x1b[0m",
        "\x1b[2m  Worked for 2m 24s • 04:58\x1b[0m",
        "\x1b[2m  Worked for 1m 05s\x1b[0m",
        "\x1b[2m  Worked for 1h 0m 0s • 12:00 AM\x1b[0m",
        "\x1b[2m  Worked for 1h 02m 03s • 00:47\x1b[0m",
        "\x1b[2m  Worked for 1h 2m 3s\x1b[0m",
        "\x1b[2m▸ Worked for <1s • 8:52 PM\x1b[0m",
        "\x1b[2m○ Thought for <1s\x1b[0m",
    ];

    for footer in valid_footers {
        let screen = [
            "\x1b[1;2m› \x1b[0mCheck the tide table.",
            "",
            "\x1b[2m• \x1b[0mAll tides are up to date.",
            "",
            footer,
        ];
        let doc = build_from_lines(AgentKind::Codex, &screen);
        let agent_texts: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .flat_map(|nodes| {
                let mut out = Vec::new();
                collect_node_texts(nodes, &mut out);
                out
            })
            .collect();
        assert_eq!(
            agent_texts,
            vec!["All tides are up to date."],
            "footer must be stripped completely: {footer:?}"
        );
        assert!(
            doc.status.is_none(),
            "completed timing footer must not leave an active status: {footer:?}"
        );
    }

    // Live running status with 0s duration stays a live status, not stripped prose.
    let live_screen = [
        "\x1b[1;2m› \x1b[0mCheck the tide table.",
        "",
        "\x1b[1m•\x1b[0m \x1b[2mWorking (0s • esc to interrupt)\x1b[0m",
    ];
    let live_doc = build_from_lines(AgentKind::Codex, &live_screen);
    assert!(
        live_doc.status.as_ref().is_some_and(|s| s.text.contains("Working (0s")),
        "live Codex working row must remain active status: {:?}",
        live_doc.status
    );
}

#[test]
fn codex_worked_timing_prose_counterexamples_stay_visible() {
    let prose_screen = [
        "\x1b[1;2m› \x1b[0mReport how long the check took.",
        "",
        "\x1b[2m• \x1b[0mWorked for <1s on this",
        "",
        "\x1b[2m  Worked for <1s on this\x1b[0m",
        "",
        "  Worked for <1s • 3:38 AM",
        "",
        "\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m",
        "  Followed immediately by another prose row.",
        "",
        "\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m",
    ];
    let prose_doc = build_from_lines(AgentKind::Codex, &prose_screen);
    let para_texts: Vec<String> = prose_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flat_map(|nodes| {
            nodes.iter().filter_map(|n| match n {
                Node::Paragraph(inlines) => Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>()),
                _ => None,
            })
        })
        .collect();
    assert!(
        para_texts.iter().any(|t| t == "Worked for <1s on this"),
        "normal prose row `Worked for <1s on this` must stay text: {para_texts:?}"
    );
    assert_eq!(
        para_texts
            .iter()
            .filter(|t| t.as_str() == "Worked for <1s on this")
            .count(),
        2,
        "both normal and isolated-dim prose `Worked for <1s on this` must stay text: {para_texts:?}"
    );
    assert!(
        para_texts.iter().any(|t| t == "Worked for <1s • 3:38 AM"),
        "unstyled prose row must stay text: {para_texts:?}"
    );
    assert!(
        para_texts
            .iter()
            .any(|t| t.contains("Worked for <1s • 3:38 AM") && t.contains("Followed immediately")),
        "non-isolated dim row must stay text: {para_texts:?}"
    );
    assert!(
        para_texts.last().is_none_or(|t| t != "Worked for <1s • 3:38 AM"),
        "trailing isolated dim `<1s` footer must be stripped: {para_texts:?}"
    );
}

#[test]
fn codex_timing_footer_after_wrapped_continuation_stays_stripped() {
    let footers = [
        "\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s\x1b[0m",
        "\x1b[2m  Worked for 1h 02m 03s • Dec 10, 2025 at 15:38\x1b[0m",
    ];
    for width in [40usize, 60, 120] {
        let prompt = "Check the tide table.";
        let pad = " ".repeat(width.saturating_sub(2 + prompt.len()));
        let person_row = format!("\x1b[0;1;2;48;2;55;57;62m› \x1b[0;48;2;55;57;62m{prompt}{pad}\x1b[0m");
        let filler = "a".repeat(width.saturating_sub(14));
        let prose_row0 = format!("\x1b[2m• \x1b[0mTide check {filler}");
        let prose_row1 = "  | next: verify buoy log";
        for footer in footers {
            let screen = [person_row.as_str(), "", prose_row0.as_str(), prose_row1, "", footer];
            let doc = build_from_lines(AgentKind::Codex, &screen);
            let agent_texts: Vec<String> = doc
                .blocks
                .iter()
                .filter_map(|b| match &b.body {
                    BlockBody::Agent(nodes) => Some(nodes),
                    _ => None,
                })
                .flat_map(|nodes| {
                    let mut out = Vec::new();
                    collect_node_texts(nodes, &mut out);
                    out
                })
                .collect();
            assert_eq!(
                agent_texts.len(),
                1,
                "wrapped prose followed by footer must stay one paragraph at width {width}: {agent_texts:?}"
            );
            assert!(
                agent_texts[0].contains("| next: verify buoy log"),
                "wrapped continuation starting with `| ` must stay in parent paragraph at width {width}: {agent_texts:?}"
            );
            assert!(
                !agent_texts[0].contains("Worked for"),
                "timing footer after wrapped continuation must be stripped at width {width}: {agent_texts:?}"
            );
            assert!(
                doc.status.is_none(),
                "completed timing footer after wrapped continuation must not set active status: {:?}",
                doc.status
            );
        }
    }
}

#[test]
fn codex_wrapped_continuation_starting_with_timing_chrome_stays_prose() {
    let prompt_pad = " ".repeat(60usize.saturating_sub(2 + "Quote the footer.".len()));
    let person_row = format!("\x1b[0;1;2;48;2;55;57;62m› \x1b[0;48;2;55;57;62mQuote the footer.{prompt_pad}\x1b[0m");
    let cases = [
        ("\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m", "Worked for <1s • 3:38 AM"),
        ("  ▸ Worked for <1s • 8:52 PM", "▸ Worked for <1s • 8:52 PM"),
    ];
    for (cont_row, expected_substr) in cases {
        let screen = [
            person_row.as_str(),
            "",
            "\x1b[2m• \x1b[0mThe agent printed a full-width sentence before the glyph",
            cont_row,
            "",
            "\x1b[2m  Worked for <1s • 3:39 AM\x1b[0m",
        ];
        let doc = build_from_lines(AgentKind::Codex, &screen);
        let agent_texts: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .flat_map(|nodes| {
                let mut out = Vec::new();
                collect_node_texts(nodes, &mut out);
                out
            })
            .collect();
        assert_eq!(
            agent_texts.len(),
            1,
            "wrapped continuation starting with timing text must stay in parent paragraph: {agent_texts:?}"
        );
        assert!(
            agent_texts[0].contains(expected_substr),
            "wrapped continuation text `{expected_substr}` must not be stripped as chrome: {agent_texts:?}"
        );
        assert!(
            !agent_texts[0].contains("3:39 AM"),
            "trailing isolated dim footer must still be stripped: {agent_texts:?}"
        );
    }
}

#[test]
fn codex_narrow_width_footer_single_logical_line_strips_and_hard_wrapped_fails_closed() {
    let prompt = "Check tide.";
    let pad = " ".repeat(40usize.saturating_sub(2 + prompt.len()));
    let person_row = format!("\x1b[0;1;2;48;2;55;57;62m› \x1b[0;48;2;55;57;62m{prompt}{pad}\x1b[0m");

    // Soft-wrapped terminal rows are rejoined into one logical line before the reader sees them:
    // even when longer than the 40-column turn width, the single isolated dim footer strips cleanly.
    let soft_rejoined = [
        person_row.as_str(),
        "",
        "\x1b[2m• \x1b[0mAll tides are up to date.",
        "",
        "\x1b[2m  Worked for 1h 02m 03s • Dec 10, 2025 at 15:38\x1b[0m",
    ];
    let doc = build_from_lines(AgentKind::Codex, &soft_rejoined);
    let mut texts = Vec::new();
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            collect_node_texts(nodes, &mut texts);
        }
    }
    assert_eq!(texts, vec!["All tides are up to date."]);

    // If a TUI hard-wraps a dim footer across two rows with no blank line, neither row is isolated,
    // so the reader fails closed and keeps both rows together as one wrapped paragraph.
    let hard_wrapped = [
        person_row.as_str(),
        "",
        "\x1b[2m• \x1b[0mAll tides are up to date.",
        "",
        "\x1b[2m  Worked for 1h 02m 03s • Dec 10,\x1b[0m",
        "\x1b[2m  2025 at 15:38\x1b[0m",
    ];
    let doc_hard = build_from_lines(AgentKind::Codex, &hard_wrapped);
    let mut hard_texts = Vec::new();
    for block in &doc_hard.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            collect_node_texts(nodes, &mut hard_texts);
        }
    }
    assert_eq!(
        hard_texts.len(),
        2,
        "hard-wrapped footer must stay one joined paragraph: {hard_texts:?}"
    );
    assert!(
        hard_texts[1].contains("Worked for 1h 02m 03s") && hard_texts[1].contains("2025 at 15:38"),
        "hard-wrapped dim footer must fail closed without half-stripping: {hard_texts:?}"
    );
}

#[test]
fn claude_footer_and_mode_text_stays_inside_code_quote_and_prose() {
    let screen = [
        "❯ Quote the footer hints.",
        "",
        "● Examples of footer text in code, quote, and prose:",
        "",
        "  \x1b[38;2;198;120;221mlet\x1b[0m \x1b[38;2;224;108;117mhint\x1b[0m = \x1b[38;2;152;195;121m\"? for shortcuts · 91% context left\"\x1b[0m;",
        "  \x1b[38;2;198;120;221mlet\x1b[0m \x1b[38;2;224;108;117mmode\x1b[0m = \x1b[38;2;152;195;121m\"⏵⏵ auto mode on (shift+tab to cycle)\"\x1b[0m;",
        "",
        "  ▎ ? for shortcuts · 91% context left",
        "  ▎ ⏵⏵ auto mode on (shift+tab to cycle)",
        "",
        "  The footer shows ? for shortcuts · 91% context left and ⏵⏵ auto mode on (shift+tab to cycle).",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle)",
        "  ? for shortcuts · 91% context left",
    ];

    let doc = build_from_lines(AgentKind::Claude, &screen);
    let agent_nodes = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block must exist");

    assert!(
        agent_nodes.iter().any(|n| matches!(
            n,
            Node::Code { text, .. }
                if text.contains("? for shortcuts · 91% context left")
                    && text.contains("auto mode on (shift+tab to cycle)")
        )),
        "code block must keep Claude footer strings: {agent_nodes:?}"
    );
    let quote_texts: Vec<String> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Quote(children) => {
                let mut t = Vec::new();
                collect_node_texts(children, &mut t);
                Some(t.join("\n"))
            }
            _ => None,
        })
        .collect();
    assert!(
        quote_texts.iter().any(
            |t| t.contains("? for shortcuts · 91% context left") && t.contains("auto mode on (shift+tab to cycle)")
        ),
        "quote must keep Claude footer strings: {quote_texts:?}"
    );
    let para_texts: Vec<String> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(inlines) => Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect();
    assert!(
        para_texts
            .iter()
            .any(|t| t.contains("The footer shows ? for shortcuts · 91% context left")),
        "prose must keep Claude footer strings: {para_texts:?}"
    );
    assert!(
        !para_texts
            .iter()
            .any(|t| t.trim() == "⏵⏵ auto mode on (shift+tab to cycle)"
                || t.trim() == "? for shortcuts · 91% context left"),
        "real trailing Claude footer must still be dropped: {para_texts:?}"
    );
}

#[test]
fn other_agent_footer_text_stays_inside_code_quote_and_prose() {
    // Agy
    let agy_screen = [
        "> Show footer examples.",
        "",
        "  ```text",
        "  ? for shortcuts  plan · Gemini 4 Neon · high · AI Credits: 100",
        "  ```",
        "",
        "  > ? for shortcuts  plan · Gemini 4 Neon · high · AI Credits: 100",
        "",
        "  Prose mentioning ? for shortcuts and AI Credits: 100 stays.",
        "",
        "────────────────────────────────────────────────────────────────────────────────",
        ">",
        "────────────────────────────────────────────────────────────────────────────────",
        "? for shortcuts                            plan · Gemini 4 Neon · high · AI Credits: 100",
    ];
    let agy_doc = build_from_lines(AgentKind::Agy, &agy_screen);
    let agy_texts = collect_document_texts(&agy_doc);
    assert!(
        agy_texts
            .iter()
            .any(|t| t.contains("AI Credits: 100") && t.contains("Prose mentioning"))
    );
    assert!(
        !agy_texts
            .iter()
            .any(|t| t.trim().starts_with("? for shortcuts                            plan"))
    );

    // Grok
    let grok_screen = [
        "❯ Show footer examples.",
        "",
        "```text",
        "? for shortcuts · ⇣ 1.2k tokens",
        "```",
        "",
        "  > ? for shortcuts · ⇣ 1.2k tokens",
        "",
        "Prose mentioning ? for shortcuts · ⇣ 1.2k tokens stays.",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ? for shortcuts · ⇣ 1.2k tokens",
    ];
    let grok_doc = build_from_lines(AgentKind::Grok, &grok_screen);
    let grok_texts = collect_document_texts(&grok_doc);
    assert!(
        grok_texts
            .iter()
            .any(|t| t.contains("Prose mentioning ? for shortcuts · ⇣ 1.2k tokens stays."))
    );
    assert_eq!(
        grok_texts
            .iter()
            .filter(|t| t.contains("? for shortcuts · ⇣ 1.2k tokens"))
            .count(),
        3,
        "only fenced text, quote, and prose instances should remain, not the trailing footer: {grok_texts:?}"
    );

    // OpenCode
    let opencode_screen = [
        "  ┃  Show footer examples.",
        "  ┃",
        "",
        "     ```text",
        "     ▣  Build · Big Pickle · 8.2s",
        "     ctrl+p commands",
        "     ```",
        "",
        "     │ ▣  Build · Big Pickle · 8.2s",
        "",
        "     Prose mentioning ctrl+p commands stays.",
        "",
        "     ▣  Build · Big Pickle · 8.2s",
        "",
        "  ┃",
        "  ┃  Build · Big Pickle OpenCode",
        "  ╹▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀",
        "   /home/demo/opencode                     22.3K (11%)  ctrl+p commands",
    ];
    let opencode_doc = build_from_lines(AgentKind::OpenCode, &opencode_screen);
    let opencode_texts = collect_document_texts(&opencode_doc);
    assert!(
        opencode_texts
            .iter()
            .any(|t| t.contains("Prose mentioning ctrl+p commands stays."))
    );
    assert!(!opencode_texts.iter().any(|t| t.contains("22.3K (11%)")));
}

#[test]
fn real_codex_streaming_busy_footer_and_idle_prose_negative() {
    let busy_input = load_fixture(FixtureDir::Terminal, "codex-streaming-busy.txt");
    let busy_doc = build(AgentKind::Codex, &busy_input, None);
    let status = busy_doc
        .status
        .as_ref()
        .expect("streaming Codex recording must report active busy status");
    assert_eq!(status.text, "Working…");
    assert!(status.is_active_work());

    // Negative test: an idle Codex answer whose prose literally quotes
    // `← for agents · esc to interrupt` on a continuation line must keep that
    // text and stay idle (the footer detector must not fire on body lines).
    let idle_prose_screen = [
        "› What does the Codex footer say while busy?",
        "",
        "• While streaming, the footer reads:",
        "  ← for agents · esc to interrupt",
        "",
        "• Once the turn finishes, it switches back to shortcuts.",
        "",
        "› ",
        "  GPT-6.2-Sol default · /home/demo/tide-pool",
        "  ← for agents · ? for shortcuts",
    ];
    let idle_doc = build_from_lines(AgentKind::Codex, &idle_prose_screen);
    assert!(
        idle_doc.status.is_none(),
        "idle Codex session quoting interrupt hint in prose must not be busy: {:?}",
        idle_doc.status
    );
    let texts = collect_document_texts(&idle_doc);
    assert!(
        texts.iter().any(|t| t.contains("← for agents · esc to interrupt")),
        "prose quoting interrupt hint must be preserved: {texts:?}"
    );

    // Negative test: a wrapped user draft in the composer mentioning `esc to interrupt`
    // must not trigger busy mode.
    let wrapped_draft_screen = [
        "› What does the footer say?",
        "",
        "• It shows a shortcut hint.",
        "",
        "› Explain what",
        "  esc to interrupt does in Codex",
        "",
        "  GPT-6.2-Sol default · /home/demo/tide-pool",
        "  ← for agents · ? for shortcuts",
    ];
    let draft_doc = build_from_lines(AgentKind::Codex, &wrapped_draft_screen);
    assert!(
        draft_doc.status.is_none(),
        "wrapped user draft mentioning esc to interrupt must not trigger busy mode: {:?}",
        draft_doc.status
    );
}

#[test]
fn codex_live_tail_status_allows_long_and_punctuated_headers() {
    let cases = [
        (
            "• Inspecting retry configuration loading (12s • esc to interrupt)",
            "Inspecting retry configuration loading (12s • esc to interrupt)",
        ),
        (
            "• Reading config.toml, Cargo.toml: retry policy (1m 12s • esc to interrupt)",
            "Reading config.toml, Cargo.toml: retry policy (1m 12s • esc to interrupt)",
        ),
        (
            "• Checking parse(config) (5s • esc to interrupt)",
            "Checking parse(config) (5s • esc to interrupt)",
        ),
        (
            "\x1b[38;2;99;168;248m•\x1b[0m Inspecting retry configuration loading (12s • esc to interrupt)",
            "Inspecting retry configuration loading (12s • esc to interrupt)",
        ),
        (
            "\x1b[2m•\x1b[0m Working (12s • esc to interrupt)",
            "Working (12s • esc to interrupt)",
        ),
    ];
    for (status_line, expected_text) in cases {
        let screen = [
            "› Check the retry settings.",
            "",
            "\x1b[2m• \x1b[0mLooking at the retry configuration.",
            "",
            status_line,
            "",
            "› ",
            "",
            "  ? for shortcuts · 84% context left",
        ];
        let doc = build_from_lines(AgentKind::Codex, &screen);
        let status = doc
            .status
            .as_ref()
            .unwrap_or_else(|| panic!("expected active status for `{status_line}`"));
        assert!(
            status.is_active_work(),
            "status for `{status_line}` must be active work: {status:?}"
        );
        assert_eq!(status.text, expected_text);
        let texts = collect_document_texts(&doc);
        assert!(
            !texts.iter().any(|t| t.contains("esc to interrupt")),
            "live status line `{status_line}` must not leak into agent prose: {texts:?}"
        );
    }
}

#[test]
fn real_codex_explored_and_bold_tool_rows_with_prose_negatives() {
    let input = load_fixture(FixtureDir::Terminal, "codex-tool-rows.txt");
    let doc = build(AgentKind::Codex, &input, None);

    let tool_calls: Vec<(String, Vec<String>)> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(
                calls
                    .iter()
                    .map(|c| (c.name.clone(), c.preview.clone()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        tool_calls.iter().any(|(name, preview)| {
            name == "Explored"
                && preview.iter().any(|p| p.contains("Read README.md"))
                && preview.iter().any(|p| p.contains("List ls -la"))
        }),
        "Explored group with Read/List lines must be parsed as a tool row: {tool_calls:?}"
    );
    assert!(
        tool_calls.iter().any(|(name, _)| name == "Ran"),
        "Ran command must be parsed as a tool row: {tool_calls:?}"
    );

    // Ensure Explored's `└ Read` / `List` lines never turned into a code block in agent prose.
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Code { text, .. } = node {
                    assert!(
                        !text.contains("Read README.md") && !text.contains("List ls -la"),
                        "Explored tool rows must not leak as a code block: {text:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn codex_bold_verb_prose_replies_stay_prose() {
    // Positive + negative test for styled tool headers vs ordinary prose:
    // - real Codex styled tool headers (colored non-dim bullet + default-fg bold verb + colored arg) -> tool calls
    // - `• **Updated** the config...` (Codex markdown bold verb, colored or monochrome) -> prose (kept!)
    // - `• **Created** `notes.txt`...` (markdown bold verb + colored inline code) -> prose (kept!)
    // - `• Created scratch.txt containing low tide.` -> unbolded prose (kept!)
    // - `• **Read the whole guide carefully.**` -> all-bold prose (kept!)
    let mixed_screen = [
        "› Update the files.",
        "",
        "\x1b[1m\x1b[38;2;224;230;241m•\x1b[0m \x1b[1mRunning\x1b[0m \x1b[38;2;137;180;250mecho\x1b[38;2;205;214;244m \x1b[38;2;166;227;161m\"ok\"\x1b[39m",
        "",
        "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mEdited\x1b[0m \x1b[38;2;137;180;250msrc/lib.rs\x1b[39m",
        "",
        "\x1b[2m• \x1b[0m\x1b[1m\x1b[38;2;243;139;168mUpdated\x1b[0m the config to use the new default.",
        "",
        "\x1b[2m• \x1b[0m\x1b[1mUpdated\x1b[0m the parser settings for the workspace.",
        "",
        "\x1b[2m• \x1b[0m\x1b[1m\x1b[38;2;243;139;168mCreated\x1b[0m \x1b[38;2;166;227;161mnotes.txt\x1b[39m with the tide table.",
        "",
        "\x1b[2m• \x1b[0mCreated \x1b[38;2;166;227;161mscratch.txt\x1b[39m containing low tide.",
        "",
        "\x1b[2m• \x1b[0m\x1b[1mRead the whole guide carefully.\x1b[0m",
        "",
        "› ",
        "",
        "  GPT-6.2-Sol default · /home/demo/tide-pool",
        "  ← for agents · ? for shortcuts",
    ];
    let mixed_doc = build_from_lines(AgentKind::Codex, &mixed_screen);
    let mixed_tools: Vec<&str> = mixed_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(mixed_tools, vec!["Running", "Edited"]);

    let mixed_texts = collect_document_texts(&mixed_doc);
    assert!(
        mixed_texts
            .iter()
            .any(|t| t.contains("Updated the config to use the new default.")),
        "Codex reply starting with colored markdown bold verb must stay agent prose: {mixed_texts:?}"
    );
    assert!(
        mixed_texts
            .iter()
            .any(|t| t.contains("Updated the parser settings for the workspace.")),
        "Codex reply starting with monochrome bold verb must stay agent prose: {mixed_texts:?}"
    );
    assert!(
        mixed_texts
            .iter()
            .any(|t| t.contains("Created notes.txt with the tide table.")),
        "Codex reply with bold verb and colored inline code must stay agent prose: {mixed_texts:?}"
    );
    assert!(
        mixed_texts
            .iter()
            .any(|t| t.contains("Created scratch.txt containing low tide.")),
        "unbolded prose starting with a tool verb must stay agent prose: {mixed_texts:?}"
    );
    assert!(
        mixed_texts
            .iter()
            .any(|t| t.contains("Read the whole guide carefully.")),
        "all-bold prose sentence starting with a tool verb must stay agent prose: {mixed_texts:?}"
    );
}

#[test]
fn codex_colored_tree_code_block_is_not_treated_as_result_hook() {
    // Negative test for `└` code-block exclusion: a syntax-colored directory tree
    // inside an agent reply (`├──` / `└──`) must stay a code block, not be treated
    // as a Codex tool result hook.
    let tree_code_screen = [
        "› Show the layout.",
        "",
        "\x1b[2m• \x1b[0mHere is the directory tree:",
        "",
        "  \x1b[38;2;137;180;250m├──\x1b[39m \x1b[38;2;166;227;161msrc/\x1b[39m",
        "  \x1b[38;2;137;180;250m└──\x1b[39m \x1b[38;2;166;227;161mmain.rs\x1b[39m",
        "    \x1b[38;2;203;166;247mfn\x1b[39m \x1b[38;2;137;180;250mmain\x1b[39m()",
        "",
        "› ",
        "",
        "  GPT-6.2-Sol default · /home/demo/tide-pool",
        "  ← for agents · ? for shortcuts",
    ];
    let tree_doc = build_from_lines(AgentKind::Codex, &tree_code_screen);
    let code_blocks: Vec<&str> = tree_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes.iter().filter_map(|n| match n {
                Node::Code { text, .. } => Some(text.as_str()),
                _ => None,
            })),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        code_blocks
            .iter()
            .any(|c| c.contains("└── main.rs") && c.contains("fn main()")),
        "colored code block containing └── tree glyph must stay a code block: {code_blocks:?}"
    );
}

#[test]
fn claude_streaming_prose_with_interrupt_footer_and_no_spinner_is_active_work() {
    // Real Claude Code screen shape once prose streaming starts: the spinner row
    // disappears while the footer below the input box still reads `esc to interrupt`.
    let streaming_screens: [&[&str]; 2] = [
        &[
            "❯ Explain how the retry loop handles jitter.",
            "",
            "● The retry loop computes an exponential delay with bounded jitter",
            "  so concurrent clients do not wake at the exact same millisecond.",
            "",
            "──────────────────────────────────────────────────────────────────────",
            "❯ ",
            "──────────────────────────────────────────────────────────────────────",
            "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt",
        ],
        &[
            "❯ Summarize the parser checks.",
            "",
            "● All fourteen parser checks pass with stable block IDs.",
            "",
            "──────────────────────────────────────────────────────────────────────",
            "❯ ",
            "──────────────────────────────────────────────────────────────────────",
            "  esc to interrupt",
        ],
    ];
    for screen in streaming_screens {
        let doc = build_from_lines(AgentKind::Claude, screen);
        let status = doc
            .status
            .as_ref()
            .expect("Claude screen with `esc to interrupt` footer and no spinner must carry active status");
        assert!(
            status.is_active_work(),
            "Claude footer `esc to interrupt` must mark active work: {status:?}"
        );
    }

    // Negative test: a wrapped user draft inside Claude's input box mentioning
    // `esc to interrupt` with an idle footer must NOT trigger active work.
    let wrapped_draft_screen = [
        "❯ What does the footer say?",
        "",
        "● It shows a shortcut hint.",
        "",
        "──────────────────────────────────────────────────────────────────────",
        "❯ Explain what",
        "  esc to interrupt does in Claude Code",
        "──────────────────────────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle) · ? for shortcuts",
    ];
    let draft_doc = build_from_lines(AgentKind::Claude, &wrapped_draft_screen);
    assert!(
        draft_doc.status.is_none(),
        "wrapped user draft mentioning `esc to interrupt` must not trigger busy mode: {:?}",
        draft_doc.status
    );

    // Negative test: idle Claude prose quoting `esc to interrupt` must stay idle.
    let idle_prose_screen = [
        "❯ What does the Claude footer say while busy?",
        "",
        "● While streaming, the footer reads:",
        "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt",
        "",
        "──────────────────────────────────────────────────────────────────────",
        "❯ ",
        "──────────────────────────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle)",
    ];
    let idle_doc = build_from_lines(AgentKind::Claude, &idle_prose_screen);
    assert!(
        idle_doc.status.is_none(),
        "idle Claude prose quoting `esc to interrupt` must not trigger busy mode: {:?}",
        idle_doc.status
    );
}
