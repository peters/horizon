//! Snapshot, property, delta, limit, and timing tests for
//! `horizon_conversation::document`.

mod common;
#[path = "common/pi_band.rs"]
mod pi_band;

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::{build, build_from_raw};
use horizon_conversation::markdown;
use horizon_conversation::reader::layout::{CODE_MARK, QUOTE_BAR};
use horizon_conversation::reader::{
    RawBlock, RawBlockContent, RawDocument, RawParagraph, RawQuestionForm, RawQuestionOption, RawQuestionReview,
    RawQuestionState, RawQuestionTab, RawReviewAnswer, RawStatus, ReaderLimits, TerminalLines, read,
};
use horizon_conversation::{
    AgentKind, BlockBody, BlockId, ConversationDocument, DocumentLimits, InlineStyle, Node, QuestionFocus, TokenClass,
    changed_blocks,
};
use pi_band::{PERSON, band};
use proptest::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct ManifestEntry {
    file: String,
    expected: String,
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

fn load_terminal_lines(file: &str, base_line: u64, view_state_cols: Option<usize>) -> TerminalLines {
    let path = fixtures_root().join("terminal").join(file);
    let raw_text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", path.display()));
    let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    if let Some(cols) = view_state_cols {
        TerminalLines::from_raw_lines_cols(base_line, cols, raw_lines)
    } else {
        TerminalLines::from_raw_lines(base_line, raw_lines)
    }
}

fn parse_agent_kind(name: &str) -> Option<AgentKind> {
    match name {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "agy" => Some(AgentKind::Agy),
        "pi" => Some(AgentKind::Pi),
        "grok" => Some(AgentKind::Grok),
        _ => None,
    }
}

#[test]
fn document_snapshots_match_all_fixtures() {
    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON");

    let snapshots_dir = fixtures_root().join("documents");
    let update = std::env::var_os("UPDATE_DOCUMENT_SNAPSHOTS").is_some();
    if update {
        fs::create_dir_all(&snapshots_dir).expect("create snapshots dir");
    }

    let mut passed = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for entry in &entries {
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let doc = match parse_agent_kind(&entry.agent_kind) {
            Some(kind) => build(kind, &input, None),
            None => build_from_raw(&RawDocument::no_conversation_form(), None),
        };
        assert_eq!(
            doc.validate(),
            Ok(()),
            "document for {} ({}) failed validation",
            entry.file,
            entry.expected
        );

        let actual_json = format!(
            "{}\n",
            serde_json::to_string_pretty(&doc).expect("serialize ConversationDocument")
        );
        let snapshot_path = snapshots_dir.join(&entry.expected);
        if update {
            fs::write(&snapshot_path, &actual_json)
                .unwrap_or_else(|err| panic!("failed to write {}: {err}", snapshot_path.display()));
            passed += 1;
            continue;
        }

        let expected_json = match fs::read_to_string(&snapshot_path) {
            Ok(text) => text,
            Err(err) => {
                failures.push(format!("missing snapshot {}: {err}", snapshot_path.display()));
                continue;
            }
        };

        if actual_json == expected_json {
            passed += 1;
        } else {
            failures.push(format!(
                "snapshot mismatch for {} (kind={}, snapshot={}):\n--- expected ---\n{}\n--- actual ---\n{}",
                entry.file, entry.agent_kind, entry.expected, expected_json, actual_json
            ));
        }
    }

    eprintln!("document_snapshots: passed={passed}, total={}", entries.len());
    assert!(
        failures.is_empty(),
        "{} snapshot(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert_eq!(passed, entries.len(), "every manifest fixture must pass");
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

const PROMPT_LINK_AND_TOOL_HINT: &str =
    "Keeps the prompt link (CONV-133) and strips the muted ^t hint from the tool result preview";
const PROMPT_LINK_AND_CODE: &str =
    "Keeps the prompt link (CONV-133) and the first comment in the four-line Python code block (CONV-91)";

const MUTED_WORDS_NOT_CODE: &str = "Keeps muted gray words in a prose row as plain text, not inline code (CONV-142)";

const SINGLE_SELECT_CURSOR: &str = "Gives the option row that has the terminal cursor in a single-select question";

const NO_PROOF_OF_A_CLEAR: &str = "The text `/clear` is no clear, so it and the turns above it stay (CONV-334)";
const PROMPT_ADDRESS: &str = "A complete HTTPS address in a prompt is a link (CONV-133)";
const PERSON_INDENTATION: &str = "Keeps the indentation of an indented row in the message of the person";

/// Every manifest entry whose `ConversationDocument` intentionally differs from
/// `main`, paired with the specific reviewed reason.
const INTENDED_DIFFS_FROM_MAIN: &[(&str, &str)] = &[
    ("claude-model-confirmed.json", PROMPT_ADDRESS),
    ("claude-plain-turn1.json", PROMPT_ADDRESS),
    ("claude-after-clear.json", NO_PROOF_OF_A_CLEAR),
    ("claude-resumed.json", NO_PROOF_OF_A_CLEAR),
    (
        "c22-agy-tip-interrupted.json",
        "Agy keeps its visible work label before the command and drops the command parentheses (CONV-172, CONV-346)",
    ),
    ("claude-question-ask-after.json", PERSON_INDENTATION),
    ("claude-model-picker-open.json", PERSON_INDENTATION),
    ("claude-overlays-dismissed.json", PERSON_INDENTATION),
    ("q1-single-two-options.json", SINGLE_SELECT_CURSOR),
    ("q2-single-four-options.json", SINGLE_SELECT_CURSOR),
    ("q4-two-questions.json", SINGLE_SELECT_CURSOR),
    ("q10-first-shore.json", SINGLE_SELECT_CURSOR),
    ("q11-last-color.json", SINGLE_SELECT_CURSOR),
    ("claude-question-multi-open.json", SINGLE_SELECT_CURSOR),
    ("claude-question-multi-next.json", SINGLE_SELECT_CURSOR),
    ("claude-question-mq-open.json", SINGLE_SELECT_CURSOR),
    ("claude-question-mq-tab2.json", SINGLE_SELECT_CURSOR),
    ("claude-question-mq-after-left.json", SINGLE_SELECT_CURSOR),
    ("claude-question-mq-down-tab1.json", SINGLE_SELECT_CURSOR),
    (
        "c21-claude-wrapped-table.json",
        "Joins the prompt row that Claude Code wrapped above a table with wide records",
    ),
    (
        "c28-claude-perm-edit-open.json",
        "Shows the partly colored assignment as code",
    ),
    (
        "claude-question-ask-open.json",
        "Shows the partly colored call below the text as code",
    ),
    (
        "claude-after-compact.json",
        "Hides the repainted `/model` echo that repeats on the row above the echo with the `Set model to` result",
    ),
    (
        "claude-long-33turns.json",
        "Hides the repainted `/model` echo that repeats on the row above the echo with the `Set model to` result",
    ),
    (
        "claude-perm-plan-approval.json",
        "Hides the repainted `/model` echo that repeats on the row above the echo with the `Set model to` result",
    ),
    (
        "claude-perm-webfetch.json",
        "Hides the repainted `/model` echo that repeats on the row above the echo with the `Set model to` result",
    ),
    (
        "claude-scrollback-turn1.json",
        "Hides the repainted `/model` echo that repeats on the row above the echo with the `Set model to` result",
    ),
    (
        "claude-model-confirmed-expanded.json",
        "Deduplicates Turn 3 orphan-suffix replay after expanded /model -> More models -> Switch model? confirmation",
    ),
    (
        "claude-model-session-only.json",
        "Removes standalone non-person orphan tool row, deduplicates multi-turn overlay redraw after session-only (s) model switch, strips 'for this session only', and reads `Updated plan` with a tool marker as a tool call",
    ),
    (
        "claude-rewind-overlay.json",
        "Deduplicates continuation-boundary redraw replay across orphaned Kept model as seam and classifies Rewind overlay as PermissionPromptKind::AgentOverlay",
    ),
    (
        "claude-long-60turns.json",
        "Strips scrolled-off start-screen notices (<model> ... Switch with /model. + hidden notice count) above Turn 1 instead of emitting a leaked code block",
    ),
    (
        "claude-stop-a-before-reply.json",
        "Deduplicates multi-turn overlay redraw and truncated plan-mode redraw across orphaned Kept model as seam, and strips leaked Set model result from tool preview",
    ),
    (
        "claude-stop-b-streaming.json",
        "Deduplicates multi-turn overlay redraw and truncated plan-mode redraw across orphaned Kept model as seam, and strips leaked Set model result from tool preview",
    ),
    (
        "claude-stop-c-tool.json",
        "Deduplicates Turn 1 prompt redraw separated by a hidden-notice seam instead of keeping the stale copy with leaked notice chrome",
    ),
    (
        "claude-stop-d-queued.json",
        "Deduplicates Turn 1 prompt redraw separated by a hidden-notice seam instead of keeping the stale copy with leaked notice chrome",
    ),
    (
        "claude-effort-confirm-and-dismiss.json",
        "Hides /effort cancelled and confirmed paired local command echoes with plain default foreground result rows alongside /config and /status",
    ),
    (
        "claude-bash-model-spoof.json",
        "Hides paired /effort, /config, /status, and /model echoes while keeping both SAME_MSG_TWICE turns and the Bash tool + quoted Set model to gpt-4o reply intact",
    ),
    (
        "claude-resize-repaint-seam.json",
        "Hides paired /effort (including wrapped continuation) and strips orphaned dismissed/cancelled hook remnants at the resize seam so existing multi-turn replay dedup matches shared completion statuses and the cut-off Bash turn",
    ),
    (
        "claude-partial-banner-repaint.json",
        "Strips proved partial logo banner row 2 and notices at the /model confirm repaint seam so existing multi-turn replay dedup removes the doubled T1_ALPHA and T2_BRAVO turns",
    ),
    (
        "claude-resize-orphan-echo-seam.json",
        "Strips the partial logo banner seam and collapses the proved bare /model orphan echo at the resize multi-turn replay seam so all 16 prompts appear once without doubled turns",
    ),
    (
        "claude-resize-r6-conv-62.json",
        "Hides wrapped 61-col /model, /effort, /config, and /status pairs (including wrapped prompt bands and col-0 soft-wrapped result tails) with fewer person turns than main",
    ),
    (
        "claude-resize-r6-conv-120.json",
        "Hides /effort cancelled and confirmed paired local command echoes across 120-col resize snapshot with zero leaked /effort bubbles",
    ),
    (
        "claude-resize-r18-conv-62.json",
        "Hides all wrapped 61-col /model and /effort pairs across 18-turn narrow resize snapshot with strictly fewer person turns than main and zero fake /model bubbles",
    ),
    (
        "claude-resize-r18-conv-120.json",
        "Hides paired /effort and /model echoes across 18-turn 120-col resize snapshot with strictly fewer person turns than main",
    ),
    (
        "claude-resize-r18-term-62.json",
        "Hides all wrapped 61-col /model and /effort pairs across 18-turn narrow terminal-view resize snapshot with strictly fewer person turns than main",
    ),
    (
        "claude-resize-r18-term-120.json",
        "Hides paired /effort and /model echoes across 18-turn 120-col terminal-view resize snapshot with strictly fewer person turns than main",
    ),
    (
        "claude-resize-r18-term-62-orphan-wrap.json",
        "Hides wrapped 61-col /model and /effort pairs, strips wrapped continuation lines of orphaned model confirmations, and strips program-appended (ctrl+o to expand) key hints from tool previews",
    ),
    ("codex-effort-picker-open.json", PROMPT_LINK_AND_TOOL_HINT),
    ("codex-model-confirmed.json", PROMPT_LINK_AND_TOOL_HINT),
    (
        "codex-model-picker-open.json",
        "Strips program-appended muted key hint (^t to view transcript) from tool result preview lines",
    ),
    ("codex-perm-command-open.json", PROMPT_LINK_AND_TOOL_HINT),
    (
        "codex-plain-answer-links.json",
        "Keeps the matching HTTPS link in the submitted prompt (CONV-133)",
    ),
    ("codex-streaming-busy.json", PROMPT_LINK_AND_TOOL_HINT),
    ("codex-tool-rows.json", PROMPT_LINK_AND_TOOL_HINT),
    ("codex-stop-a-before-reply.json", PROMPT_LINK_AND_CODE),
    ("codex-stop-a-next.json", PROMPT_LINK_AND_CODE),
    ("c26-claude-plain-answer.json", MUTED_WORDS_NOT_CODE),
    ("c27-claude-perm-bash-open.json", MUTED_WORDS_NOT_CODE),
    ("c29-claude-scrollback-redraw.json", MUTED_WORDS_NOT_CODE),
    ("claude-model-picker-expanded.json", MUTED_WORDS_NOT_CODE),
    ("claude-status-overlay.json", MUTED_WORDS_NOT_CODE),
    (
        "q13-last-colors.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q16-only-shapes.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q3-multi-select.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q6-multi-long-question.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q8-answered-tab.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q9-border-under-footer.json",
        "Adds the option under the terminal cursor of a multi-select question",
    ),
    (
        "q12-review-color.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "q14-review-colors.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "q15-review-text.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "q17-review-shapes.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "q7-review.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "claude-question-multi-review.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
    (
        "claude-question-mq-review.json",
        "Shows each answer one time, in its review row and not again in the first choice",
    ),
];

/// Standard FIPS 180-4 SHA-256 digest formatted as lowercase hex, used to compare
/// exact serialized `ConversationDocument` JSON against the pinned `main` baseline
/// without adding a dev-dependency.
#[allow(clippy::many_single_char_names)]
fn sha256_hex(input: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, bytes) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

fn fixture_color_depth(raw_text: &str) -> &'static str {
    if raw_text.contains("38;2;") || raw_text.contains("48;2;") {
        "truecolor"
    } else if raw_text.contains("38;5;") || raw_text.contains("48;5;") {
        "256"
    } else if raw_text.contains("\\x1b[") {
        "16"
    } else {
        "plain"
    }
}

/// Differential no-regression test over EVERY fixture in `manifest.json` across
/// all four color depths (`truecolor`, `256`, `16`, `plain`): the exact serialized
/// `ConversationDocument` on this branch must equal the document produced by
/// `main`'s reader (pinned in `fixtures/main_baseline_sha256.json`) for every
/// fixture except the explicit, reviewed list of intended bug-fix differences.
#[test]
fn differential_all_manifest_fixtures_match_main_except_reviewed_list() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON");

    let baseline_path = fixtures_root().join("main_baseline_sha256.json");
    let baseline_text = fs::read_to_string(&baseline_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", baseline_path.display()));
    let baseline: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&baseline_text).expect("main_baseline_sha256.json must be valid JSON");

    assert_eq!(
        baseline.len(),
        entries.len(),
        "main baseline must cover every manifest entry with no missing or stale keys"
    );

    let snapshots_dir = fixtures_root().join("documents");
    let mut depth_counts = std::collections::BTreeMap::<&'static str, usize>::new();
    let mut seen_intended = std::collections::BTreeSet::<String>::new();
    let mut regressions: Vec<String> = Vec::new();

    for entry in &entries {
        let raw_path = fixtures_root().join("terminal").join(&entry.file);
        let raw_text =
            fs::read_to_string(&raw_path).unwrap_or_else(|err| panic!("failed to read {}: {err}", raw_path.display()));
        let depth = fixture_color_depth(&raw_text);
        *depth_counts.entry(depth).or_default() += 1;

        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let doc = match parse_agent_kind(&entry.agent_kind) {
            Some(kind) => build(kind, &input, None),
            None => build_from_raw(&RawDocument::no_conversation_form(), None),
        };
        let actual_json = format!(
            "{}\n",
            serde_json::to_string_pretty(&doc).expect("serialize ConversationDocument")
        );
        let actual_sha = sha256_hex(actual_json.as_bytes());
        let main_sha = baseline
            .get(&entry.expected)
            .unwrap_or_else(|| panic!("missing main baseline entry for {}", entry.expected));

        if let Some((_, reason)) = INTENDED_DIFFS_FROM_MAIN
            .iter()
            .find(|(name, _)| *name == entry.expected)
        {
            seen_intended.insert(entry.expected.clone());
            assert_ne!(
                actual_sha, *main_sha,
                "stale INTENDED_DIFFS_FROM_MAIN entry {} (reason: {reason}): document now equals main",
                entry.expected
            );
            let reviewed_json = fs::read_to_string(snapshots_dir.join(&entry.expected))
                .unwrap_or_else(|err| panic!("missing reviewed snapshot {}: {err}", entry.expected));
            assert_eq!(
                actual_json, reviewed_json,
                "intended diff {} drifted from reviewed golden",
                entry.expected
            );
        } else if actual_sha != *main_sha {
            regressions.push(format!(
                "{} (file={}, agent={}, depth={depth}): sha256 {actual_sha} != main {main_sha}",
                entry.expected, entry.file, entry.agent_kind
            ));
        }
    }

    for depth in ["truecolor", "256", "16", "plain"] {
        assert!(
            depth_counts.get(depth).copied().unwrap_or(0) > 0,
            "manifest differential test must cover {depth} fixtures; counts={depth_counts:?}"
        );
    }
    assert_eq!(
        seen_intended.len(),
        INTENDED_DIFFS_FROM_MAIN.len(),
        "every INTENDED_DIFFS_FROM_MAIN entry must exist in manifest.json"
    );
    assert!(
        regressions.is_empty(),
        "unintended differences from main ({}):\n{}",
        regressions.len(),
        regressions.join("\n")
    );
}

fn assert_family_delta<S: AsRef<str>>(
    label: &str,
    kind: AgentKind,
    base_lines: Vec<S>,
    updated_lines: Vec<S>,
    tail_id: u64,
) {
    let base_input = TerminalLines::from_raw_lines(50, base_lines);
    let doc1 = build(kind, &base_input, None);
    assert_eq!(doc1.revision, 1, "{label}: initial revision");
    assert_eq!(doc1.validate(), Ok(()), "{label}: initial validate");
    assert_eq!(doc1.blocks.len(), 4, "{label}: initial block count");

    let doc2 = build(kind, &base_input, Some(&doc1));
    assert_eq!(doc2.revision, 1, "{label}: unchanged revision");
    assert!(changed_blocks(&doc1, &doc2).is_empty(), "{label}: unchanged delta");

    let updated_input = TerminalLines::from_raw_lines(50, updated_lines);
    let doc3 = build(kind, &updated_input, Some(&doc2));
    assert_eq!(doc3.revision, 2, "{label}: updated revision");
    assert_eq!(doc3.validate(), Ok(()), "{label}: updated validate");
    assert_eq!(doc3.blocks[..3], doc2.blocks[..3], "{label}: prefix blocks unchanged");

    let delta = changed_blocks(&doc2, &doc3);
    assert!(delta.remove.is_empty(), "{label}: no removals");
    assert_eq!(delta.upsert.len(), 1, "{label}: single tail upsert");
    assert_eq!(delta.upsert[0].id, BlockId::new(tail_id), "{label}: tail block id");
    assert_eq!(delta.upsert[0], doc3.blocks[3], "{label}: upsert equals tail block");
}

#[test]
fn appending_output_to_last_answer_produces_single_block_delta_and_bumps_revision() {
    let claude_base = vec![
        "❯ First question",
        "● First answer paragraph.",
        "",
        "❯ Second question",
        "● Second answer streaming",
    ];
    let mut claude_updated = claude_base.clone();
    claude_updated[4] = "● Second answer streaming with more text.";
    claude_updated.push("  Continued on next line.");
    assert_family_delta("claude", AgentKind::Claude, claude_base, claude_updated, 54);

    let codex_base = vec![
        "› First question",
        "• First answer paragraph.",
        "",
        "› Second question",
        "• Second answer streaming",
    ];
    let mut codex_updated = codex_base.clone();
    codex_updated[4] = "• Second answer streaming with more text.";
    codex_updated.push("  Continued on next line.");
    assert_family_delta("line-format (codex)", AgentKind::Codex, codex_base, codex_updated, 54);

    let pi_base = vec![
        band(PERSON, "First question"),
        band(PERSON, ""),
        " First answer paragraph.".to_owned(),
        String::new(),
        band(PERSON, "Second question"),
        band(PERSON, ""),
        " Second answer streaming".to_owned(),
    ];
    let mut pi_updated = pi_base.clone();
    pi_updated[6] = " Second answer streaming with more text.".to_owned();
    pi_updated.push(" Continued on next line.".to_owned());
    assert_family_delta("bands (pi)", AgentKind::Pi, pi_base, pi_updated, 56);
}

#[test]
fn spinner_glyph_change_does_not_bump_revision() {
    let first = TerminalLines::from_raw_lines(0, ["❯ Hello", "· Thinking…"]);
    let second = TerminalLines::from_raw_lines(0, ["❯ Hello", "✻ Thinking…"]);

    let doc1 = build(AgentKind::Claude, &first, None);
    let doc2 = build(AgentKind::Claude, &second, Some(&doc1));
    assert_eq!(doc1.status.as_ref().map(|s| s.text.as_str()), Some("Thinking…"));
    assert_eq!(doc1.revision, 1);
    assert_eq!(doc2.revision, 1);
    assert!(changed_blocks(&doc1, &doc2).is_empty());
}

#[test]
fn structured_agent_elements_build_expected_nodes() {
    let raw = RawDocument {
        has_conversation_form: true,
        blocks: vec![
            RawBlock {
                id: 1,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain("# not heading\n**not bold**")],
                },
            },
            RawBlock {
                id: 4,
                content: RawBlockContent::Agent {
                    is_monospace: false,
                    paragraphs: vec![
                        RawParagraph::plain("- [x] Done task\n- [ ] Open task"),
                        RawParagraph::plain("Next list:"),
                        RawParagraph::plain("- Outer\n  - Inner A\n  - Inner B"),
                        RawParagraph::plain(format!("{CODE_MARK}```rust\n{CODE_MARK}fn main() {{}}\n{CODE_MARK}```")),
                        RawParagraph::plain(format!("{CODE_MARK}fn no_lang() {{}}")),
                    ],
                },
            },
            RawBlock {
                id: 20,
                content: RawBlockContent::Tool {
                    name: "Read".to_owned(),
                    argument: "src/lib.rs".to_owned(),
                    preview: "src/lib.rs".to_owned(),
                },
            },
            RawBlock {
                id: 21,
                content: RawBlockContent::Result {
                    plain_lines: vec![format!("{CODE_MARK}line 1"), "line 2".to_owned()],
                    raw_lines: vec!["line 1".to_owned(), "line 2".to_owned()],
                },
            },
            RawBlock {
                id: 25,
                content: RawBlockContent::Tool {
                    name: "Bash".to_owned(),
                    argument: "cargo test".to_owned(),
                    preview: "cargo test".to_owned(),
                },
            },
        ],
        status: Some(RawStatus {
            symbol: "✻".to_owned(),
            text: "Working…".to_owned(),
        }),
        ..RawDocument::default()
    };

    let doc = build_from_raw(&raw, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(doc.blocks.len(), 3);

    // Person block keeps literal Markdown as plain text with line break.
    match &doc.blocks[0].body {
        BlockBody::Person(nodes) => {
            assert_eq!(nodes.len(), 1);
            let Node::Paragraph(inlines) = &nodes[0] else {
                panic!("expected plain paragraph");
            };
            assert_eq!(inlines.len(), 1);
            assert_eq!(inlines[0].text, "# not heading\n**not bold**");
            assert_eq!(inlines[0].style, InlineStyle::NONE);
            assert_eq!(inlines[0].link, None);
        }
        other => panic!("expected Person block, got {other:?}"),
    }

    // Agent block has task list, prose separator, nested bullet list, and merged code block.
    match &doc.blocks[1].body {
        BlockBody::Agent(nodes) => {
            assert!(
                matches!(&nodes[0], Node::List { items, .. } if items.len() == 2 && items[0].task == Some(true) && items[1].task == Some(false))
            );
            assert!(matches!(&nodes[1], Node::Paragraph(_)));
            assert!(matches!(&nodes[2], Node::List { items, .. } if items.len() == 1 && items[0].nodes.len() == 2));
            // Consecutive CODE_MARK paragraphs merge into ONE fenced code block.
            match &nodes[3] {
                Node::Code { language, text, tokens } => {
                    assert_eq!(language.as_deref(), Some("rust"));
                    assert!(text.contains("fn main() {}"));
                    assert!(text.contains("fn no_lang() {}"));
                    assert!(!tokens.is_empty());
                }
                other => panic!("expected merged Code node, got {other:?}"),
            }
        }
        other => panic!("expected Agent block, got {other:?}"),
    }

    // Consecutive Tool/Result/Tool blocks merge into ONE ToolRun with first id.
    assert_eq!(doc.blocks[2].id, BlockId::new(20));
    match &doc.blocks[2].body {
        BlockBody::ToolRun(calls) => {
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].name, "Read");
            assert_eq!(calls[0].preview, vec!["line 1", "line 2"]);
            assert_eq!(calls[1].name, "Bash");
            assert!(calls[1].preview.is_empty());
        }
        other => panic!("expected ToolRun block, got {other:?}"),
    }
}

#[test]
fn osc8_links_filter_to_https_only() {
    let lines = vec![
        "❯ show links".to_owned(),
        "● Check \x1b]8;;https://example.com/docs\x1b\\docs\x1b]8;;\x1b\\ and \x1b]8;;javascript:alert(1)\x1b\\bad\x1b]8;;\x1b\\ and \x1b]8;;file:///etc/passwd\x1b\\local\x1b]8;;\x1b\\.".to_owned(),
    ];
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines), None);
    assert_eq!(doc.validate(), Ok(()));

    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("expected agent block");
    };
    let Node::Paragraph(inlines) = &nodes[0] else {
        panic!("expected paragraph");
    };
    let targets: Vec<(&str, Option<&str>)> = inlines.iter().map(|i| (i.text.as_str(), i.link.as_deref())).collect();
    assert!(
        targets
            .iter()
            .any(|&(t, l)| t == "docs" && l == Some("https://example.com/docs"))
    );
    assert!(
        targets
            .iter()
            .all(|&(_, l)| l.is_none_or(|u| u.starts_with("https://")))
    );
}

#[test]
fn document_enforces_every_limit_through_reader_and_raw_inputs() {
    assert_block_text_node_and_nesting_limits();
    assert_tool_and_question_limits();
    assert_inline_code_and_table_limits();
}

fn assert_block_text_node_and_nesting_limits() {
    // 1. MAX_BLOCKS via build_from_raw
    let many_blocks = RawDocument {
        has_conversation_form: true,
        blocks: (0..(DocumentLimits::MAX_BLOCKS + 50))
            .map(|i| RawBlock {
                id: i as u64,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain("hi")],
                },
            })
            .collect(),
        ..RawDocument::default()
    };
    let blocks_doc = build_from_raw(&many_blocks, None);
    assert_eq!(blocks_doc.validate(), Ok(()));
    assert_eq!(blocks_doc.blocks.len(), DocumentLimits::MAX_BLOCKS);
    assert_eq!(blocks_doc.blocks[0].id.line(), 50, "the oldest blocks go");

    // 2. MAX_TEXT_BYTES + MAX_STATUS_BYTES through every reader family
    let chunk = "a".repeat(15_000);
    for (label, kind, person, agent_prefix, cont_prefix, status_line) in [
        (
            "claude",
            AgentKind::Claude,
            vec!["❯ prompt".to_owned()],
            "● ",
            "  ",
            format!("✻ Working… {}", "s".repeat(2_000)),
        ),
        (
            "line-format (codex)",
            AgentKind::Codex,
            vec!["› prompt".to_owned()],
            "• ",
            "  ",
            format!("• Working (esc to interrupt) {}", "s".repeat(2_000)),
        ),
        (
            "bands (pi)",
            AgentKind::Pi,
            vec![band(PERSON, "prompt"), band(PERSON, "")],
            " ",
            " ",
            format!("⠋ Working... {}", "s".repeat(2_000)),
        ),
    ] {
        let mut text_lines = person;
        text_lines.push(format!("{agent_prefix}{chunk}"));
        for _ in 0..25 {
            text_lines.push(format!("{cont_prefix}{chunk}"));
        }
        text_lines.push(String::new());
        text_lines.push(status_line);
        let text_doc = build(kind, &TerminalLines::from_raw_lines(0, &text_lines), None);
        assert_eq!(text_doc.validate(), Ok(()), "{label}: text/status limit validate");
        assert_eq!(
            text_doc.status.as_ref().map(|s| s.text.len()),
            Some(DocumentLimits::MAX_STATUS_BYTES),
            "{label}: status clamped to MAX_STATUS_BYTES",
        );
    }

    // 3. MAX_NODES_PER_CONTAINER
    let many_paras = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Agent {
                is_monospace: false,
                paragraphs: (0..(DocumentLimits::MAX_NODES_PER_CONTAINER + 50))
                    .map(|i| RawParagraph::plain(format!("para {i}")))
                    .collect(),
            },
        }],
        ..RawDocument::default()
    };
    let nodes_doc = build_from_raw(&many_paras, None);
    assert_eq!(nodes_doc.validate(), Ok(()));
    if let BlockBody::Agent(nodes) = &nodes_doc.blocks[0].body {
        assert_eq!(nodes.len(), DocumentLimits::MAX_NODES_PER_CONTAINER);
    } else {
        panic!("expected agent block");
    }

    // 4. MAX_NESTING_DEPTH through every reader family (deep QUOTE_BAR)
    let deep_quote = format!("  {}deep", format!("{QUOTE_BAR} ").repeat(60));
    for (kind, person, intro) in [
        (AgentKind::Claude, vec!["❯ q".to_owned()], "● intro"),
        (AgentKind::Codex, vec!["› q".to_owned()], "• intro"),
        (AgentKind::Pi, vec![band(PERSON, "q"), band(PERSON, "")], " intro"),
    ] {
        let mut lines = person;
        lines.extend([intro.to_owned(), deep_quote.clone()]);
        let nest_doc = build(kind, &TerminalLines::from_raw_lines(0, &lines), None);
        assert_eq!(nest_doc.validate(), Ok(()));
    }
}

fn assert_tool_and_question_limits() {
    // 5. MAX_TOOL_CALLS_PER_RUN + MAX_TOOL_PREVIEW_LINES
    let mut tool_blocks = Vec::new();
    for i in 0..(DocumentLimits::MAX_TOOL_CALLS_PER_RUN + 30) {
        tool_blocks.push(RawBlock {
            id: (i * 2) as u64,
            content: RawBlockContent::Tool {
                name: "Read".to_owned(),
                argument: format!("file_{i}.rs"),
                preview: format!("file_{i}.rs"),
            },
        });
        tool_blocks.push(RawBlock {
            id: (i * 2 + 1) as u64,
            content: RawBlockContent::Result {
                plain_lines: (0..(DocumentLimits::MAX_TOOL_PREVIEW_LINES + 20))
                    .map(|l| format!("line {l}"))
                    .collect(),
                raw_lines: Vec::new(),
            },
        });
    }
    let tool_doc = build_from_raw(
        &RawDocument {
            has_conversation_form: true,
            blocks: tool_blocks,
            ..RawDocument::default()
        },
        None,
    );
    assert_eq!(tool_doc.validate(), Ok(()));
    if let BlockBody::ToolRun(calls) = &tool_doc.blocks[0].body {
        assert_eq!(calls.len(), DocumentLimits::MAX_TOOL_CALLS_PER_RUN);
        assert_eq!(calls[0].preview.len(), DocumentLimits::MAX_TOOL_PREVIEW_LINES);
    } else {
        panic!("expected tool run");
    }

    // 6. MAX_QUESTION_OPTIONS, MAX_QUESTION_TABS, MAX_QUESTION_REVIEW_ANSWERS
    let big_question = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Question(RawQuestionState::Parsed(RawQuestionForm {
                tabs: (0..100)
                    .map(|i| RawQuestionTab {
                        title: format!("Tab {i}"),
                        is_answered: true,
                    })
                    .collect(),
                active_tab: None,
                question: "Pick?".to_owned(),
                focus: QuestionFocus::Choice,
                options: (1..=100)
                    .map(|i| RawQuestionOption {
                        number: i,
                        label: format!("Opt {i}"),
                        description: "desc".to_owned(),
                        is_checked: false,
                    })
                    .collect(),
                other_option_number: Some(101),
                submit_option_number: None,
                is_multi_select: false,
                cursor_number: Some(1),
                has_hidden_options: false,
                review: Some(RawQuestionReview {
                    tabs: Vec::new(),
                    answers: (0..100)
                        .map(|i| RawReviewAnswer {
                            question: format!("Q{i}"),
                            value: format!("A{i}"),
                        })
                        .collect(),
                }),
            })),
        }],
        ..RawDocument::default()
    };
    let q_doc = build_from_raw(&big_question, None);
    assert_eq!(q_doc.validate(), Ok(()));
    if let BlockBody::Question(q) = &q_doc.blocks[0].body {
        assert_eq!(q.options.len(), DocumentLimits::MAX_QUESTION_OPTIONS);
        assert_eq!(q.tabs.len(), DocumentLimits::MAX_QUESTION_TABS);
        assert_eq!(q.review.len(), DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS);
        assert!(q.allow_free_text);
    } else {
        panic!("expected question block");
    }
}

fn assert_inline_code_and_table_limits() {
    // 7. MAX_INLINES_PER_SPAN through every reader family + MAX_CODE_TOKENS + MAX_TABLE_COLUMNS + MAX_TABLE_ROWS
    let many_codes = "`a` ".repeat(2_000);
    for (kind, person, agent_line) in [
        (AgentKind::Claude, vec!["❯ q".to_owned()], format!("● {many_codes}")),
        (AgentKind::Codex, vec!["› q".to_owned()], format!("• {many_codes}")),
        (
            AgentKind::Pi,
            vec![band(PERSON, "q"), band(PERSON, "")],
            format!(" {many_codes}"),
        ),
    ] {
        let mut lines = person;
        lines.push(agent_line);
        let many_inlines_doc = build(kind, &TerminalLines::from_raw_lines(0, &lines), None);
        assert_eq!(many_inlines_doc.validate(), Ok(()));
    }

    let big_code_text = format!(
        "{CODE_MARK}```rust\n{}\n{CODE_MARK}```",
        format!("{CODE_MARK}let x = 1 + 2 + 3;\n").repeat(8_000)
    );
    let code_doc = build_from_raw(
        &RawDocument {
            has_conversation_form: true,
            blocks: vec![RawBlock {
                id: 1,
                content: RawBlockContent::Agent {
                    is_monospace: false,
                    paragraphs: vec![RawParagraph::plain(big_code_text)],
                },
            }],
            ..RawDocument::default()
        },
        None,
    );
    assert_eq!(code_doc.validate(), Ok(()));

    let mut wide_table = String::from("|");
    for c in 0..100 {
        let _ = write!(wide_table, " h{c} |");
    }
    wide_table.push_str("\n|");
    for c in 0..100 {
        let _ = write!(wide_table, " v{c} |");
    }
    let wide_table_doc = build_from_raw(
        &RawDocument {
            has_conversation_form: true,
            blocks: vec![RawBlock {
                id: 1,
                content: RawBlockContent::Agent {
                    is_monospace: false,
                    paragraphs: vec![RawParagraph::plain(wide_table)],
                },
            }],
            ..RawDocument::default()
        },
        None,
    );
    assert_eq!(wide_table_doc.validate(), Ok(()));
    if let BlockBody::Agent(nodes) = &wide_table_doc.blocks[0].body
        && let Some(Node::Table { head, rows }) = nodes.first()
    {
        assert_eq!(head.len(), DocumentLimits::MAX_TABLE_COLUMNS);
        assert_eq!(rows.len(), 1);
    } else {
        panic!("expected bounded wide table node");
    }

    let mut tall_table = String::from("| k | v |");
    for r in 0..1_200 {
        let _ = write!(tall_table, "\n| {r} | x |");
    }
    let tall_table_doc = build_from_raw(
        &RawDocument {
            has_conversation_form: true,
            blocks: vec![RawBlock {
                id: 1,
                content: RawBlockContent::Agent {
                    is_monospace: false,
                    paragraphs: vec![RawParagraph::plain(tall_table)],
                },
            }],
            ..RawDocument::default()
        },
        None,
    );
    assert_eq!(tall_table_doc.validate(), Ok(()));
    if let BlockBody::Agent(nodes) = &tall_table_doc.blocks[0].body
        && let Some(Node::Table { head, rows }) = nodes.first()
    {
        assert_eq!(head.len(), 2);
        assert_eq!(rows.len(), DocumentLimits::MAX_TABLE_ROWS);
    } else {
        panic!("expected bounded tall table node");
    }
}

fn run_2000_line_document_timing(label: &str, kind: AgentKind, fixture: &str) {
    let sample = load_terminal_lines(fixture, 0, None);
    let mut repeated = Vec::with_capacity(ReaderLimits::MAX_PARSED_LINES);
    while repeated.len() < ReaderLimits::MAX_PARSED_LINES {
        for line in &sample.lines {
            if repeated.len() == ReaderLimits::MAX_PARSED_LINES {
                break;
            }
            repeated.push(line.clone());
        }
    }
    let input = TerminalLines {
        base_line: 0,
        lines: repeated,
    };

    // Warm up once before measuring.
    let warmup = build(kind, &input, None);
    assert!(warmup.has_conversation_form, "{label}: warmup conversation form");
    assert_eq!(warmup.validate(), Ok(()), "{label}: warmup validate");

    let (reader_elapsed, raw) = common::best_of(common::TIMING_SAMPLES, || read(kind, &input));
    let (doc_elapsed, doc) = common::best_of(common::TIMING_SAMPLES, || build_from_raw(&raw, None));
    let total_elapsed = reader_elapsed + doc_elapsed;

    assert!(doc.has_conversation_form, "{label}: conversation form");
    assert_eq!(doc.validate(), Ok(()), "{label}: validate");
    eprintln!(
        "document 2000-line {label} build: total={:.2} ms (reader={:.2} ms, markdown+tokens={:.2} ms, blocks={})",
        total_elapsed.as_secs_f64() * 1000.0,
        reader_elapsed.as_secs_f64() * 1000.0,
        doc_elapsed.as_secs_f64() * 1000.0,
        doc.blocks.len()
    );

    if cfg!(debug_assertions) {
        assert!(
            total_elapsed.as_millis() < 100,
            "2000-line {label} build took {total_elapsed:?}, exceeding 100 ms test-profile budget"
        );
    } else {
        assert!(
            total_elapsed.as_millis() < 8,
            "2000-line {label} build took {total_elapsed:?}, exceeding 8 ms release budget"
        );
    }
}

#[test]
fn document_2000_line_family_builds_meet_timing_budget() {
    run_2000_line_document_timing("claude", AgentKind::Claude, "c1-conversation.txt");
    run_2000_line_document_timing("line-format (codex)", AgentKind::Codex, "c18-codex.txt");
    run_2000_line_document_timing("bands (pi)", AgentKind::Pi, "c18-pi-tool-dark.txt");
}

fn adversarial_plain_line() -> impl Strategy<Value = String> {
    let prefix = prop_oneof![
        Just(""),
        Just("# "),
        Just("## "),
        Just("> "),
        Just("```rust"),
        Just("~~~"),
        Just("---"),
        Just("    "),
        Just("<div>"),
        Just("![alt](asset:pic-1)"),
        Just("[link](https://example.com)"),
    ];
    let body = prop::collection::vec(
        prop_oneof![
            Just("*".to_owned()),
            Just("_".to_owned()),
            Just("|".to_owned()),
            Just("`".to_owned()),
            Just("#".to_owned()),
            Just("<".to_owned()),
            Just(">".to_owned()),
            Just("[".to_owned()),
            Just("]".to_owned()),
            Just("(".to_owned()),
            Just(")".to_owned()),
            Just("!".to_owned()),
            Just("~".to_owned()),
            Just("\\".to_owned()),
            Just(" ".to_owned()),
            Just("tide-pool".to_owned()),
            Just("æøå".to_owned()),
        ],
        0..10,
    );
    (prefix, body).prop_map(|(p, parts)| {
        let mut s = String::from(p);
        for part in parts {
            s.push_str(&part);
        }
        s
    })
}

fn random_raw_block() -> impl Strategy<Value = RawBlock> {
    (
        any::<u64>(),
        prop_oneof![
            prop::collection::vec(adversarial_plain_line(), 1..4).prop_map(|lines| RawBlockContent::Person {
                paragraphs: lines.into_iter().map(RawParagraph::plain).collect(),
            }),
            (any::<bool>(), prop::collection::vec(adversarial_plain_line(), 1..4)).prop_map(|(is_monospace, lines)| {
                RawBlockContent::Agent {
                    is_monospace,
                    paragraphs: lines.into_iter().map(RawParagraph::plain).collect(),
                }
            }),
            (any::<String>(), any::<String>()).prop_map(|(name, argument)| RawBlockContent::Tool {
                preview: argument.clone(),
                name,
                argument,
            }),
            prop::collection::vec(any::<String>(), 0..4).prop_map(|plain_lines| RawBlockContent::Result {
                raw_lines: plain_lines.clone(),
                plain_lines,
            }),
            prop::collection::vec(any::<String>(), 0..4)
                .prop_map(|raw_lines| RawBlockContent::Question(RawQuestionState::Fallback { raw_lines })),
        ],
    )
        .prop_map(|(id, content)| RawBlock { id, content })
}

proptest! {
    #[test]
    fn person_blocks_preserve_plain_text_without_markdown_injection(
        paragraphs in prop::collection::vec(prop::collection::vec(adversarial_plain_line(), 1..4), 1..4)
    ) {
        let raw_paras: Vec<RawParagraph> = paragraphs
            .iter()
            .map(|lines| RawParagraph::plain(lines.join("\n")))
            .collect();
        let raw = RawDocument {
            has_conversation_form: true,
            blocks: vec![RawBlock {
                id: 10,
                content: RawBlockContent::Person { paragraphs: raw_paras },
            }],
            ..RawDocument::default()
        };
        let doc = build_from_raw(&raw, None);
        prop_assert_eq!(doc.validate(), Ok(()));

        let expected: Vec<String> = paragraphs
            .iter()
            .map(|lines| markdown::normalize_plain_text(&lines.join("\n")))
            .filter(|s| !s.is_empty())
            .collect();

        if expected.is_empty() {
            prop_assert!(doc.blocks.is_empty());
        } else {
            prop_assert_eq!(doc.blocks.len(), 1);
            let BlockBody::Person(nodes) = &doc.blocks[0].body else {
                prop_assert!(false, "expected Person block");
                unreachable!();
            };
            prop_assert_eq!(nodes.len(), expected.len());
            for (node, exp) in nodes.iter().zip(expected.iter()) {
                let Node::Paragraph(inlines) = node else {
                    prop_assert!(false, "expected Paragraph node, got {:?}", node);
                    unreachable!();
                };
                let mut joined = String::new();
                for inline in inlines {
                    prop_assert_eq!(inline.style, InlineStyle::NONE);
                    prop_assert_eq!(&inline.link, &None);
                    joined.push_str(&inline.text);
                }
                prop_assert_eq!(joined, exp.as_str());
            }
        }
    }

    #[test]
    fn unmarked_agent_prose_never_injects_block_structure_or_links(
        lines in prop::collection::vec(
            adversarial_plain_line().prop_filter("unmarked line", |l| {
                let t = l.trim_start();
                !t.starts_with('|')
                    && !t.starts_with(CODE_MARK)
                    && !t.starts_with(QUOTE_BAR)
                    && !t.starts_with("- ")
                    && !t.starts_with("• ")
                    && !t.starts_with("◦ ")
            }),
            1..5
        )
    ) {
        let text = lines.join("\n");
        let raw = RawDocument {
            has_conversation_form: true,
            blocks: vec![RawBlock {
                id: 20,
                content: RawBlockContent::Agent {
                    is_monospace: false,
                    paragraphs: vec![RawParagraph::plain(text)],
                },
            }],
            ..RawDocument::default()
        };
        let doc = build_from_raw(&raw, None);
        prop_assert_eq!(doc.validate(), Ok(()));
        for block in &doc.blocks {
            if let BlockBody::Agent(nodes) = &block.body {
                for node in nodes {
                    match node {
                        Node::Paragraph(inlines) => {
                            for inline in inlines {
                                prop_assert_eq!(&inline.link, &None);
                            }
                        }
                        other => prop_assert!(false, "unmarked prose injected structure: {:?}", other),
                    }
                }
            }
        }
    }

    #[test]
    fn random_raw_documents_never_panic_and_always_validate(
        has_form in any::<bool>(),
        blocks in prop::collection::vec(random_raw_block(), 0..8),
        status_text in proptest::option::of(any::<String>()),
    ) {
        let raw = RawDocument {
            has_conversation_form: has_form,
            blocks,
            status: status_text.map(|text| RawStatus {
                symbol: "✻".to_owned(),
                text,
            }),
            ..RawDocument::default()
        };
        let doc = build_from_raw(&raw, None);
        prop_assert_eq!(doc.validate(), Ok(()));
    }

    #[test]
    fn random_terminal_lines_validate_across_all_reader_families(
        lines in prop::collection::vec(adversarial_plain_line(), 1..12),
    ) {
        for (kind, person, agent_prefix) in [
            (AgentKind::Claude, vec![format!("❯ {}", lines[0])], "● "),
            (AgentKind::Codex, vec![format!("› {}", lines[0])], "• "),
            (AgentKind::Pi, vec![band(PERSON, &lines[0]), band(PERSON, "")], " "),
        ] {
            let mut framed = person;
            for line in &lines[1..] {
                framed.push(format!("{agent_prefix}{line}"));
            }
            let input = TerminalLines::from_raw_lines(0, &framed);
            let doc = build(kind, &input, None);
            prop_assert_eq!(doc.validate(), Ok(()));
            for block in &doc.blocks {
                if let BlockBody::Person(nodes) = &block.body {
                    for node in nodes {
                        match node {
                            Node::Paragraph(inlines) => {
                                for inline in inlines {
                                    prop_assert_eq!(inline.style, InlineStyle::NONE);
                                    prop_assert_eq!(&inline.link, &None);
                                }
                            }
                            Node::Embed(_) => {}
                            other => {
                                prop_assert!(false, "person block injected disallowed node: {:?}", other);
                                unreachable!();
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn document_build_discovers_embeds_from_attachments_tools_and_markdown_images() {
    use horizon_conversation::EmbedKind;

    let lines = [
        "❯ @shots/before.png [file: docs/spec.pdf] please check this",
        "● Write(charts/latency.png)",
        "  ⎿  Saved charts/latency.png (1400x200)",
        "● Here is the chart:",
        "  ![Latency chart](charts/after.png)",
        "  ![Remote image](https://example.com/remote.png)",
        "  Plain prose mentioning charts/ignored.png stays text.",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));

    // 1. Person turn carries attached embeds (image + unknown kind).
    let person_embeds: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter_map(|n| match n {
            Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        person_embeds,
        vec![
            ("shots/before.png", EmbedKind::Image),
            ("docs/spec.pdf", EmbedKind::Other("pdf".to_owned())),
        ]
    );

    // 2. Tool call/result and Markdown image carry Embed nodes; https URL and free prose do not.
    let agent_embeds: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter_map(|n| match n {
            Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone(), e.fallback.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        agent_embeds,
        vec![
            ("charts/latency.png", EmbedKind::Image, "latency.png"),
            ("charts/after.png", EmbedKind::Image, "Latency chart"),
        ]
    );
}

#[test]
fn document_build_clamps_embeds_to_document_limit() {
    let mut raw_blocks = Vec::new();
    for idx in 0..60u64 {
        let mut line = String::new();
        for j in 0..DocumentLimits::MAX_EMBEDS_PER_BLOCK {
            let _ = write!(line, "@img_{idx}_{j}.png ");
        }
        raw_blocks.push(RawBlock {
            id: idx,
            content: RawBlockContent::Person {
                paragraphs: vec![RawParagraph::plain(line)],
            },
        });
    }
    let raw = RawDocument {
        has_conversation_form: true,
        blocks: raw_blocks,
        ..RawDocument::default()
    };
    let doc = build_from_raw(&raw, None);
    assert_eq!(doc.validate(), Ok(()));
    let embed_count: usize = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter(|n| matches!(n, Node::Embed(_)))
        .count();
    assert_eq!(embed_count, DocumentLimits::MAX_EMBEDS_PER_DOCUMENT);
}

#[test]
fn document_build_handles_wrapped_sent_file_markers_and_removes_marker_text() {
    use horizon_conversation::{AssetRef, EmbedKind, collect_agent_sent_files};

    let wrapped_lines = [
        "❯ Show both renders",
        "● Here are the two renders:",
        "  › [image] ~/work/out/wide-and-narrow.png (291KB) › [image]",
        "  ~/work/out/day-conversation.png (298.3KB)",
        "  Let me know if you want changes.",
    ];
    let wrapped_input = TerminalLines::from_raw_lines(0, wrapped_lines);
    let wrapped_raw = read(AgentKind::Claude, &wrapped_input);
    let wrapped_doc = build_from_raw(&wrapped_raw, None);
    assert_eq!(wrapped_doc.validate(), Ok(()));

    let agent_nodes = wrapped_doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");
    let wrapped_embeds: Vec<_> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone(), e.fallback.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        wrapped_embeds,
        vec![
            ("~/work/out/wide-and-narrow.png", EmbedKind::Image, "291KB"),
            ("~/work/out/day-conversation.png", EmbedKind::Image, "298.3KB"),
        ]
    );
    let prose_text: String = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(inlines) => Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !prose_text.contains("[image]"),
        "marker text must not stay in prose: {prose_text:?}"
    );
    assert!(prose_text.contains("Here are the two renders:"));
    assert!(prose_text.contains("Let me know if you want changes."));

    let sent_assets = collect_agent_sent_files(&wrapped_raw);
    assert_eq!(
        sent_assets.iter().map(AssetRef::as_str).collect::<Vec<_>>(),
        vec!["~/work/out/wide-and-narrow.png", "~/work/out/day-conversation.png"]
    );
}

#[test]
fn document_build_handles_two_row_and_person_sent_markers_and_excludes_quotes_and_tools() {
    use horizon_conversation::{AssetRef, EmbedKind, collect_agent_sent_files};

    let raw = RawDocument {
        has_conversation_form: true,
        blocks: vec![
            RawBlock {
                id: 1,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain(
                        "Review this:\n› [image] ~/work/in/person-shot.png (88KB)",
                    )],
                },
            },
            RawBlock {
                id: 2,
                content: RawBlockContent::Tool {
                    name: "Bash".to_owned(),
                    argument: "cat log.txt".to_owned(),
                    preview: "cat log.txt".to_owned(),
                },
            },
            RawBlock {
                id: 3,
                content: RawBlockContent::Result {
                    plain_lines: vec!["› [image] /etc/tool-output.png (12KB)".to_owned()],
                    raw_lines: Vec::new(),
                },
            },
            RawBlock {
                id: 4,
                content: RawBlockContent::Agent {
                    paragraphs: vec![
                        RawParagraph::plain(
                            "› [image] ~/work/out/first.png (100KB)\n› [image] ~/work/out/second.gpkg (2.4MB)",
                        ),
                        RawParagraph::plain(format!("{QUOTE_BAR} › [image] /tmp/quoted-secret.png (44KB)")),
                    ],
                    is_monospace: false,
                },
            },
        ],
        ..RawDocument::default()
    };

    let doc = build_from_raw(&raw, None);
    assert_eq!(doc.validate(), Ok(()));

    let BlockBody::Person(person_nodes) = &doc.blocks[0].body else {
        panic!("expected person block");
    };
    assert!(person_nodes.iter().any(|n| matches!(
        n,
        Node::Embed(e) if e.asset.as_str() == "~/work/in/person-shot.png" && e.fallback == "88KB"
    )));
    for node in person_nodes {
        if let Node::Paragraph(inlines) = node {
            let text: String = inlines.iter().map(|i| i.text.as_str()).collect();
            assert!(
                !text.contains("[image]"),
                "person marker text must be removed: {text:?}"
            );
        }
    }

    let agent_block = doc
        .blocks
        .iter()
        .rev()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");
    let two_row_embeds: Vec<_> = agent_block
        .iter()
        .filter_map(|n| match n {
            Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone(), e.fallback.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        two_row_embeds,
        vec![
            ("~/work/out/first.png", EmbedKind::Image, "100KB"),
            ("~/work/out/second.gpkg", EmbedKind::Other("gpkg".to_owned()), "2.4MB"),
        ]
    );

    let granted_owned: Vec<String> = collect_agent_sent_files(&raw)
        .into_iter()
        .map(AssetRef::into_inner)
        .collect();
    assert_eq!(
        granted_owned,
        vec!["~/work/out/first.png".to_owned(), "~/work/out/second.gpkg".to_owned()]
    );
}

fn load_real_claude_fixture(file: &str) -> ConversationDocument {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw_text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {file}: {err}"));
    let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    let input = TerminalLines::from_raw_lines(0, raw_lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()), "fixture {file} must validate");
    doc
}

#[test]
fn real_claude_start_screen_has_no_conversation_form() {
    let doc = load_real_claude_fixture("c25-claude-start-screen.txt");
    assert!(!doc.has_conversation_form);
    assert!(doc.blocks.is_empty());
    assert!(doc.permission_prompt.is_none());
}

#[test]
fn real_claude_unlabeled_code_block_preserves_terminal_sgr_colors() {
    let doc = load_real_claude_fixture("c26-claude-plain-answer.txt");
    assert!(doc.has_conversation_form);
    let mut found_code = false;
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Code { language, text, tokens } = node
                    && text.contains("pools = {")
                {
                    found_code = true;
                    assert_eq!(language.as_deref(), None, "Claude strips fence language names");
                    assert!(
                        !tokens.is_empty(),
                        "unlabeled code block with ANSI colors must preserve SGR tokens"
                    );
                    assert!(
                        tokens.iter().any(|t| t.class == TokenClass::Keyword),
                        "expected Keyword token from ANSI blue `for`/`in`: {tokens:?}"
                    );
                    assert!(
                        tokens.iter().any(|t| t.class == TokenClass::String),
                        "expected String token from ANSI red strings: {tokens:?}"
                    );
                    assert!(
                        tokens.iter().any(|t| t.class == TokenClass::Function),
                        "expected Function token from ANSI cyan `print`: {tokens:?}"
                    );
                }
            }
        }
    }
    assert!(found_code, "expected Python code block in c26-claude-plain-answer.txt");
}

#[test]
fn real_claude_scrollback_redraw_does_not_duplicate_table_rows_or_code_tail() {
    let doc = load_real_claude_fixture("c29-claude-scrollback-redraw.txt");
    assert!(doc.has_conversation_form);

    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Table { head, rows } = node {
                    let head_text: String = head
                        .iter()
                        .flat_map(|cell| cell.iter().map(|i| i.text.as_str()))
                        .collect();
                    if head_text.contains("Organism") {
                        assert!(
                            rows.len() <= 3,
                            "table must not merge superseded scrollback redraw rows: got {} rows: {rows:?}",
                            rows.len()
                        );
                        for row in rows {
                            let row_text: String = row
                                .iter()
                                .flat_map(|cell| cell.iter().map(|i| i.text.as_str()))
                                .collect();
                            assert!(
                                !row_text.contains("Organism"),
                                "table header must not be duplicated inside body rows: {rows:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn negative_two_complete_tables_and_repeated_code_lines_inside_block_are_preserved() {
    let screen = "\
❯ Show two tables and repeated code lines.

● Here are two separate tables:

  ┌───────┬───────┐
  │ Name  │ Value │
  ├───────┼───────┤
  │ Alpha │ 1     │
  └───────┴───────┘

  ┌───────┬───────┐
  │ Name  │ Value │
  ├───────┼───────┤
  │ Alpha │ 1     │
  │ Beta  │ 2     │
  └───────┴───────┘

  \x1b[36mprint\x1b[39m(\x1b[31m\"ping\"\x1b[39m)
  \x1b[36mprint\x1b[39m(\x1b[31m\"ping\"\x1b[39m)

  \x1b[36mprint\x1b[39m(\x1b[31m\"ping\"\x1b[39m)
";
    let input = TerminalLines::from_raw_lines(0, screen.split('\n').collect::<Vec<_>>());
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));

    let agent_nodes = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");
    let tables: Vec<_> = agent_nodes.iter().filter(|n| matches!(n, Node::Table { .. })).collect();
    assert_eq!(tables.len(), 2, "two complete boxed tables must both be preserved");

    let code_text = agent_nodes
        .iter()
        .find_map(|n| match n {
            Node::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .expect("code block");
    assert_eq!(
        code_text, "print(\"ping\")\nprint(\"ping\")\n\nprint(\"ping\")",
        "identical code lines both inside a block and after a blank line must stay intact"
    );
}

#[test]
fn real_code_with_equal_line_after_blank_and_unfinished_table_prefix_are_preserved() {
    let screen = "\
❯ Show a Python entry point and two tables where the first is an unfinished draft.

● Here is the draft table and the final table:

  ┌───────┬───────┐
  │ Name  │ Value │
  ├───────┼───────┤
  │ Alpha │ 1     │

  ┌───────┬───────┐
  │ Name  │ Value │
  ├───────┼───────┤
  │ Alpha │ 1     │
  │ Beta  │ 2     │
  └───────┴───────┘

  \x1b[94mdef\x1b[39m \x1b[36mrun\x1b[39m():
      \x1b[36mmain\x1b[39m(\x1b[31m\"go\"\x1b[39m)

  \x1b[36mmain\x1b[39m(\x1b[31m\"go\"\x1b[39m)

  \x1b[94mdef\x1b[39m \x1b[36mrun_plain\x1b[39m():
      \x1b[36mmain\x1b[39m()

  \x1b[36mmain\x1b[39m()
";
    let input = TerminalLines::from_raw_lines(0, screen.split('\n').collect::<Vec<_>>());
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));

    let agent_nodes = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");

    let tables: Vec<_> = agent_nodes.iter().filter(|n| matches!(n, Node::Table { .. })).collect();
    assert_eq!(
        tables.len(),
        2,
        "an unfinished table separated by a blank line from a matching table must stay intact"
    );

    let code_blocks: Vec<&str> = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let joined_code = code_blocks.join("\n\n");
    assert!(
        joined_code.contains("def run():\n    main(\"go\")\n\nmain(\"go\")"),
        "trailing two-color call after a blank line must stay in the code block and Copy output: {joined_code:?}"
    );
    let all_text: String = agent_nodes
        .iter()
        .map(|n| match n {
            Node::Code { text, .. } => text.clone(),
            Node::Paragraph(inlines) => inlines.iter().map(|i| i.text.as_str()).collect(),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        all_text.matches("main()").count(),
        2,
        "trailing one-color main() after a blank line must never be dropped: {all_text:?}"
    );
}

#[test]
fn real_codex_colored_osc8_links_stay_prose_and_exclude_brackets() {
    let raw = fs::read_to_string(fixtures_root().join("terminal").join("codex-plain-answer-links.txt"))
        .expect("read codex-plain-answer-links.txt");
    let unescaped = raw.replace("\\x1b", "\x1b");
    let lines: Vec<&str> = unescaped.lines().collect();
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = build(AgentKind::Codex, &input, None);
    assert_eq!(doc.validate(), Ok(()));

    let para = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => nodes.iter().find_map(|n| match n {
                Node::Paragraph(inlines) => Some(inlines),
                _ => None,
            }),
            _ => None,
        })
        .expect("agent paragraph");

    // Colored OSC 8 links keep their link target and prose style (not InlineStyle::CODE),
    // and surrounding parentheses stay plain and unlinked.
    let linked: Vec<(&str, InlineStyle, &str)> = para
        .iter()
        .filter_map(|i| i.link.as_deref().map(|u| (i.text.as_str(), i.style, u)))
        .collect();
    assert_eq!(
        linked,
        vec![
            ("tide guide", InlineStyle::NONE, "https://example.com/tides"),
            (
                "https://example.com/tides",
                InlineStyle::NONE,
                "https://example.com/tides",
            ),
        ],
        "colored OSC 8 links must not inherit InlineStyle::CODE or include brackets"
    );

    let bracket_between = para.iter().find(|i| i.text == " (").expect("opening bracket run");
    assert_eq!(bracket_between.link, None);
    assert_eq!(bracket_between.style, InlineStyle::NONE);

    // Negative check: colored non-link inline code (`water_depth`) keeps InlineStyle::CODE.
    let code_run = para.iter().find(|i| i.text == "water_depth").expect("inline code run");
    assert_eq!(code_run.link, None);
    assert_eq!(code_run.style, InlineStyle::CODE);
}

#[test]
fn document_build_parses_two_markers_with_bytes_unit_and_leaves_no_marker_prose() {
    use horizon_conversation::{AssetRef, EmbedKind};

    let lines = [
        "❯ Deliver both test files",
        "● › [image] ~/work/out/horizon-testbilde.png (328.8KB) › [file] ~/work/out/horizon-testfil.pdf (887 bytes)",
        "  Both files are ready.",
    ];
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()));

    assert_eq!(
        doc.agent_sent_files,
        vec![
            AssetRef::new("~/work/out/horizon-testbilde.png"),
            AssetRef::new("~/work/out/horizon-testfil.pdf"),
        ]
    );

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
            ("~/work/out/horizon-testbilde.png", EmbedKind::Image, "328.8KB"),
            (
                "~/work/out/horizon-testfil.pdf",
                EmbedKind::Other("pdf".to_owned()),
                "887 bytes",
            ),
        ]
    );

    let prose: String = agent_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(inlines) => Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !prose.contains("[image]"),
        "marker text must not stay in prose: {prose:?}"
    );
    assert!(
        !prose.contains("[file]"),
        "marker text must not stay in prose: {prose:?}"
    );
    assert!(prose.contains("Both files are ready."));
}

#[test]
fn document_build_handles_bytes_size_variants_wrapped_long_path_and_negative_contexts() {
    use horizon_conversation::{AssetRef, EmbedKind};

    let lines = [
        "❯ Deliver all size variants",
        "● › [file] ~/work/out/empty.txt (0 bytes)",
        "  › [file] ~/work/out/one.txt (1 byte)",
        "  › [file] ~/work/out/almost-k.bin (1023 bytes) › [file] ~/work/out/exact-k.bin (1024 bytes)",
        "  › [file] ~/work/out/half-k.bin (1.5 KB) › [file] ~/work/out/one-meg.bin (1 MB)",
        "  › [image] ~/work/out/my shot (1) øå.png (887 bytes)",
        "  › [file] ~/work/out/very/deeply/nested/directory/structure/for/testing/terminal/line/wrapping/long-report.pdf",
        "  (887 bytes)",
        "",
        "  These must stay prose: › [file] ~/work/out/not-a-marker.pdf (887 bytes of text) and › [file] ~/work/out/approx.pdf (about 3 KB) and ~/work/out/bare.pdf",
        "",
        "  > › [file] ~/work/out/in-quote.pdf (887 bytes)",
    ];
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()));

    let expected_sent = vec![
        AssetRef::new("~/work/out/empty.txt"),
        AssetRef::new("~/work/out/one.txt"),
        AssetRef::new("~/work/out/almost-k.bin"),
        AssetRef::new("~/work/out/exact-k.bin"),
        AssetRef::new("~/work/out/half-k.bin"),
        AssetRef::new("~/work/out/one-meg.bin"),
        AssetRef::new("~/work/out/my shot (1) øå.png"),
        AssetRef::new(
            "~/work/out/very/deeply/nested/directory/structure/for/testing/terminal/line/wrapping/long-report.pdf",
        ),
    ];
    assert_eq!(doc.agent_sent_files, expected_sent);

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
    assert_eq!(embeds.len(), expected_sent.len());
    assert_eq!(
        embeds[0],
        ("~/work/out/empty.txt", EmbedKind::Other("txt".to_owned()), "0 bytes")
    );
    assert_eq!(
        embeds[1],
        ("~/work/out/one.txt", EmbedKind::Other("txt".to_owned()), "1 byte")
    );
    assert_eq!(
        embeds[6],
        ("~/work/out/my shot (1) øå.png", EmbedKind::Image, "887 bytes")
    );
    assert_eq!(
        embeds[7],
        (
            "~/work/out/very/deeply/nested/directory/structure/for/testing/terminal/line/wrapping/long-report.pdf",
            EmbedKind::Other("pdf".to_owned()),
            "887 bytes",
        )
    );

    // Negative cases must never become embeds or agent_sent_files.
    for forbidden in [
        "~/work/out/not-a-marker.pdf",
        "~/work/out/approx.pdf",
        "~/work/out/bare.pdf",
        "~/work/out/in-quote.pdf",
    ] {
        assert!(
            !doc.agent_sent_files.iter().any(|a| a.as_str() == forbidden),
            "negative case entered agent_sent_files: {forbidden}"
        );
    }

    // Markers inside code blocks (`CODE_MARK`) and quote blocks (`QUOTE_BAR`) stay non-embeds.
    let code_and_quote_raw = RawDocument {
        has_conversation_form: true,
        blocks: vec![RawBlock {
            id: 1,
            content: RawBlockContent::Agent {
                paragraphs: vec![
                    RawParagraph::plain(format!("{CODE_MARK}› [file] ~/work/out/in-code.pdf (887 bytes)")),
                    RawParagraph::plain(format!("{QUOTE_BAR} › [file] ~/work/out/in-quote-bar.pdf (1 byte)")),
                ],
                is_monospace: false,
            },
        }],
        ..RawDocument::default()
    };
    let code_and_quote_doc = build_from_raw(&code_and_quote_raw, None);
    assert_eq!(code_and_quote_doc.validate(), Ok(()));
    assert!(code_and_quote_doc.agent_sent_files.is_empty());
    assert!(!code_and_quote_doc.has_embeds());
}

fn assert_styled_two_marker_case(label: &str, styled_line: &str) {
    use horizon_conversation::{AssetRef, EmbedKind, collect_agent_sent_files};

    let expected_sent = vec![
        AssetRef::new("~/work/out/tide-chart.png"),
        AssetRef::new("~/work/out/tide-report.pdf"),
    ];

    // Standalone marker-only agent message: two embeds, two agent_sent_files, zero prose paragraphs.
    let alone_input = TerminalLines::from_raw_lines(0, ["❯ Deliver both", styled_line]);
    let alone_raw = read(AgentKind::Claude, &alone_input);
    let alone_doc = build_from_raw(&alone_raw, None);
    assert_eq!(alone_doc.validate(), Ok(()), "{label} (alone): validate");
    assert_eq!(
        alone_doc.agent_sent_files, expected_sent,
        "{label} (alone): agent_sent_files"
    );
    assert_eq!(
        collect_agent_sent_files(&alone_raw),
        expected_sent,
        "{label} (alone): collect_agent_sent_files"
    );
    let alone_nodes = alone_doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");
    let alone_embeds: Vec<_> = alone_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Embed(e) => Some((e.asset.as_str(), e.kind.clone(), e.fallback.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        alone_embeds,
        vec![
            ("~/work/out/tide-chart.png", EmbedKind::Image, "328.8KB"),
            (
                "~/work/out/tide-report.pdf",
                EmbedKind::Other("pdf".to_owned()),
                "887 bytes",
            ),
        ],
        "{label} (alone): embeds"
    );
    assert!(
        !alone_nodes.iter().any(|n| matches!(n, Node::Paragraph(_))),
        "{label} (alone): marker-only line must leave zero paragraphs: {alone_nodes:?}"
    );

    // Followed by default-fg prose line (also ensures base prose color is DefaultForeground for SGR color).
    let with_follow_input = TerminalLines::from_raw_lines(0, ["❯ Deliver both", styled_line, "  Done."]);
    let with_follow_raw = read(AgentKind::Claude, &with_follow_input);
    let with_follow_doc = build_from_raw(&with_follow_raw, None);
    assert_eq!(with_follow_doc.validate(), Ok(()), "{label} (with follow): validate");
    assert_eq!(
        with_follow_doc.agent_sent_files, expected_sent,
        "{label} (with follow): agent_sent_files"
    );
    assert_eq!(
        collect_agent_sent_files(&with_follow_raw),
        expected_sent,
        "{label} (with follow): collect_agent_sent_files"
    );
    let follow_nodes = with_follow_doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .expect("agent block");
    let follow_embeds: Vec<&str> = follow_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Embed(e) => Some(e.asset.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        follow_embeds,
        vec!["~/work/out/tide-chart.png", "~/work/out/tide-report.pdf"],
        "{label} (with follow): embeds"
    );
    let prose: String = follow_nodes
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(inlines) => {
                assert!(!inlines.is_empty(), "{label}: empty paragraph");
                Some(inlines.iter().map(|i| i.text.as_str()).collect::<String>())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        prose, "Done.",
        "{label}: only non-marker prose must remain, got {prose:?}"
    );
}

#[test]
fn styled_sent_file_markers_emit_embeds_and_remove_marker_prose() {
    let styled_cases: &[(&str, &str)] = &[
        (
            "osc8_file_links",
            concat!(
                "● \x1b]8;;file:///home/demo/untrusted-a.bin\x07",
                "› [image] ~/work/out/tide-chart.png (328.8KB)\x1b]8;;\x07 ",
                "\x1b]8;;file:///home/demo/untrusted-b.bin\x07",
                "› [file] ~/work/out/tide-report.pdf (887 bytes)\x1b]8;;\x07",
            ),
        ),
        (
            "osc8_https_links",
            concat!(
                "● \x1b]8;;https://example.com/untrusted-a\x07",
                "› [image] ~/work/out/tide-chart.png (328.8KB)\x1b]8;;\x07 ",
                "\x1b]8;;https://example.com/untrusted-b\x07",
                "› [file] ~/work/out/tide-report.pdf (887 bytes)\x1b]8;;\x07",
            ),
        ),
        (
            "non_base_sgr_color",
            concat!(
                "● \x1b[36m› [image] ~/work/out/tide-chart.png (328.8KB)\x1b[0m ",
                "\x1b[36m› [file] ~/work/out/tide-report.pdf (887 bytes)\x1b[0m",
            ),
        ),
        (
            "bold_sgr",
            concat!(
                "● \x1b[1m› [image] ~/work/out/tide-chart.png (328.8KB)\x1b[0m ",
                "\x1b[1m› [file] ~/work/out/tide-report.pdf (887 bytes)\x1b[0m",
            ),
        ),
    ];

    for &(label, styled_line) in styled_cases {
        assert_styled_two_marker_case(label, styled_line);
    }
}
