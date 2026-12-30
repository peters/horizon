mod agent_report_history;
mod agy_forms;
mod answered_form;
mod bounded_lock;
mod codex_queue;
mod codex_queue_form;
mod codex_rows;
mod composer;
mod composer_key_rules;
mod composer_replay;
mod composer_replay_own_answer;
mod composer_replay_tabs;
mod composer_table;
mod copy_text;
mod cut_prompt;
mod find;
mod find_tools;
mod find_worker;
mod long_reply;
mod long_turn_pages;
mod model_display;
mod model_picker;
mod model_picker_unicode;
mod paging;
mod paging_class_model;
mod paging_interleaving;
mod paging_model;
mod process_life;
mod question_plan;
mod reading_position;
mod sent_pictures;
mod start_page;
mod stop_recovery;
mod suggestion_redraw;
mod transitions;
mod why;
mod why_long_turn;
mod worker;
mod wrap_and_scroll;

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use horizon_conversation::reader::{CellAttributes, RawDocument, TerminalColor, TerminalLines, read};
use horizon_conversation::{AgentKind, ConversationDocument, document};
use serde::Deserialize;

use super::{
    CONVERSATION_MAX_COMBINING_SCALARS, CONVERSATION_MAX_LINK_BYTES, CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
    ConversationScrollTracker, extract_terminal_lines,
};
use crate::terminal::Terminal;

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

pub(super) fn conversation_fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("horizon-conversation")
        .join("tests")
        .join("fixtures")
}

fn parse_manifest_agent_kind(name: &str) -> Option<AgentKind> {
    match name {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "openCode" => Some(AgentKind::OpenCode),
        "agy" => Some(AgentKind::Agy),
        "kiloCode" => Some(AgentKind::KiloCode),
        "pi" => Some(AgentKind::Pi),
        "grok" => Some(AgentKind::Grok),
        _ => None,
    }
}

fn normalize_raw_for_cell_roundtrip(
    doc: &horizon_conversation::reader::RawDocument,
) -> horizon_conversation::reader::RawDocument {
    let mut normalized = doc.clone();
    for block in &mut normalized.blocks {
        if let horizon_conversation::reader::RawBlockContent::Result { raw_lines, .. } = &mut block.content {
            // Real terminal cell extraction re-encodes SGR runs canonically (`\x1b[0;...m`)
            // rather than preserving the original non-canonical escape byte spelling.
            raw_lines.clear();
        }
    }
    normalized
}

pub(super) fn make_mirror_terminal(rows: u16, cols: u16, scrollback: usize) -> Terminal {
    let (terminal, _handle) = Terminal::spawn_synced_mirror(rows, cols, scrollback);
    terminal
}

pub(super) fn feed_lines(terminal: &Terminal, lines: &[&str]) {
    let mut bytes = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            bytes.extend_from_slice(b"\x1b[0m\x1b]8;;\x1b\\\r\n");
        }
        bytes.extend_from_slice(line.as_bytes());
    }
    terminal.feed_test_bytes(&bytes);
}

pub(super) fn wait_until(mut ready: impl FnMut() -> bool, msg: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "{msg}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[derive(Clone, Copy)]
pub(super) struct SimpleDims {
    pub(super) rows: usize,
    pub(super) cols: usize,
}

impl Dimensions for SimpleDims {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[test]
fn all_conversation_fixtures_match_through_real_200x50_terminal() {
    let manifest_path = conversation_fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("valid manifest JSON");
    let snapshots_dir = conversation_fixtures_root().join("documents");

    let mut checked = 0usize;
    let mut failures = Vec::new();

    for entry in &entries {
        let snapshot_path = snapshots_dir.join(&entry.expected);
        let snapshot_text = fs::read_to_string(&snapshot_path)
            .unwrap_or_else(|err| panic!("failed to read snapshot {}: {err}", snapshot_path.display()));
        let snapshot_doc: ConversationDocument = serde_json::from_str(&snapshot_text)
            .unwrap_or_else(|err| panic!("invalid snapshot {}: {err}", entry.expected));

        let Some(kind) = parse_manifest_agent_kind(&entry.agent_kind) else {
            let non_agent_doc = document::build_from_raw(&RawDocument::no_conversation_form(), None);
            if non_agent_doc == snapshot_doc {
                checked += 1;
            } else {
                failures.push(format!(
                    "non-agent snapshot mismatch for {} (kind={}, expected={})",
                    entry.file, entry.agent_kind, entry.expected
                ));
            }
            continue;
        };

        let fixture_path = conversation_fixtures_root().join("terminal").join(&entry.file);
        let raw_text = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();

        let expected_input = if let Some(cols) = entry.options.view_state_cols {
            TerminalLines::from_raw_lines_cols(entry.options.base_line_no, cols, &raw_lines)
        } else {
            TerminalLines::from_raw_lines(entry.options.base_line_no, &raw_lines)
        };
        let expected_raw = read(kind, &expected_input);

        let cols = entry.options.view_state_cols.unwrap_or(200);
        let cols_u16 = u16::try_from(cols).expect("cols fits u16");
        let base_line_usize = usize::try_from(entry.options.base_line_no).expect("baseLineNo fits usize");
        let scrollback = (raw_lines.len() + base_line_usize + 128).max(4_096);
        let terminal = make_mirror_terminal(50, cols_u16, scrollback);

        // Pre-populate baseLineNo blank lines when the fixture starts at a non-zero base line.
        if base_line_usize > 0 {
            let prefix = "\r\n".repeat(base_line_usize);
            terminal.feed_test_bytes(prefix.as_bytes());
        }
        feed_lines(&terminal, &raw_lines);

        let mut tracker = ConversationScrollTracker::default();
        let extracted = extract_terminal_lines(&terminal, &mut tracker);

        // When baseLineNo > 0, the leading blank lines are in the terminal; slicing
        // them off matches the harness's `base_line_no` slice starting at the fixture.
        let extracted_for_compare = if base_line_usize > 0 {
            let trimmed_lines = extracted.lines.get(base_line_usize..).unwrap_or(&[]).to_vec();
            TerminalLines {
                base_line: extracted.base_line + entry.options.base_line_no,
                lines: trimmed_lines,
            }
        } else {
            extracted
        };

        let actual_raw = read(kind, &extracted_for_compare);
        let actual_doc = document::build(kind, &extracted_for_compare, None);

        let raw_matches =
            normalize_raw_for_cell_roundtrip(&actual_raw) == normalize_raw_for_cell_roundtrip(&expected_raw);
        let doc_matches = actual_doc == snapshot_doc;
        if !raw_matches || !doc_matches {
            failures.push(format!(
                "mismatch for {} (kind={}, expected={}):\n  raw_equal={}, doc_equal={}\n  snapshot_doc={snapshot_doc:#?}\n  actual_doc={actual_doc:#?}",
                entry.file,
                entry.agent_kind,
                entry.expected,
                raw_matches,
                doc_matches,
            ));
        } else {
            checked += 1;
        }
    }

    assert!(
        failures.is_empty(),
        "{} fixture(s) mismatched through real 200x50 Term:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert_eq!(checked, entries.len(), "must verify every manifest fixture");
}

#[test]
fn extraction_preserves_styles_wide_chars_combining_marks_and_osc8_links() {
    let terminal = make_mirror_terminal(24, 120, 256);
    let many_combining = format!("e{}", "\u{0301}".repeat(CONVERSATION_MAX_COMBINING_SCALARS + 5));
    let line1 = format!(
        "\x1b[1;3;4;9;38;2;12;34;56;48;5;236mHello\x1b[0m \x1b[2;31mdim\x1b[0m 你好 {many_combining} ✈\u{fe0f}"
    );
    let line2 = "Open \x1b]8;;https://example.com/tide-pool\x1b\\tide-pool\x1b]8;;\x1b\\ now";
    let huge_uri = format!("https://example.com/{}", "a".repeat(CONVERSATION_MAX_LINK_BYTES + 64));
    let line3 = format!("\x1b]8;;{huge_uri}\x1b\\too-long\x1b]8;;\x1b\\");
    feed_lines(&terminal, &[&line1, line2, &line3]);

    let mut tracker = ConversationScrollTracker::default();
    let extracted = extract_terminal_lines(&terminal, &mut tracker);

    assert_eq!(extracted.base_line, 0);
    assert_eq!(extracted.lines.len(), 3);

    // Line 1: styles, wide chars, combining marks capped at CONVERSATION_MAX_COMBINING_SCALARS.
    let l0 = &extracted.lines[0];
    let expected_e = format!("e{}", "\u{0301}".repeat(CONVERSATION_MAX_COMBINING_SCALARS));
    assert!(l0.text.contains("Hello"), "line: {:?}", l0.text);
    assert!(l0.text.contains("你好"), "wide chars preserved: {:?}", l0.text);
    assert!(l0.text.contains(&expected_e), "combining capped: {:?}", l0.text);
    assert!(
        !l0.text.contains(&format!(
            "e{}",
            "\u{0301}".repeat(CONVERSATION_MAX_COMBINING_SCALARS + 1)
        )),
        "combining must not exceed limit"
    );
    assert!(l0.text.contains("✈\u{fe0f}"), "variation selector preserved");

    let hello_run = l0
        .runs
        .iter()
        .find(|r| &l0.text[r.start..r.end] == "Hello")
        .expect("styled Hello run");
    assert_eq!(hello_run.fg, TerminalColor::Rgb(12, 34, 56));
    assert_eq!(hello_run.bg, TerminalColor::Ansi(236));
    assert!(hello_run.attributes.contains(CellAttributes::BOLD));
    assert!(hello_run.attributes.contains(CellAttributes::ITALIC));
    assert!(hello_run.attributes.contains(CellAttributes::UNDERLINE));
    assert!(hello_run.attributes.contains(CellAttributes::STRIKETHROUGH));

    let dim_run = l0
        .runs
        .iter()
        .find(|r| &l0.text[r.start..r.end] == "dim")
        .expect("dim run");
    assert!(dim_run.attributes.contains(CellAttributes::DIM));
    assert_eq!(dim_run.fg, TerminalColor::Ansi(1));

    // Line 2: OSC 8 link preserved in one coalesced run.
    let l1 = &extracted.lines[1];
    assert_eq!(l1.text, "Open tide-pool now");
    let link_run = l1
        .runs
        .iter()
        .find(|r| &l1.text[r.start..r.end] == "tide-pool")
        .expect("linked run");
    assert_eq!(link_run.link_uri.as_deref(), Some("https://example.com/tide-pool"));

    // Line 3: oversized OSC 8 link target dropped.
    let l2 = &extracted.lines[2];
    assert_eq!(l2.text, "too-long");
    assert!(l2.runs.iter().all(|r| r.link_uri.is_none()));
}

#[test]
fn snapshot_enforces_max_links_per_snapshot_limit() {
    let rows = 60u16;
    let cols = 120u16;
    let terminal = make_mirror_terminal(rows, cols, 2_048);

    // Emit more than CONVERSATION_MAX_LINKS_PER_SNAPSHOT distinct 1-char links.
    let mut payload = String::new();
    let total_links = CONVERSATION_MAX_LINKS_PER_SNAPSHOT + 50;
    for idx in 0..total_links {
        if idx > 0 && idx % 60 == 0 {
            payload.push_str("\r\n");
        }
        let _ = write!(payload, "\x1b]8;;https://example.com/{idx}\x1b\\x\x1b]8;;\x1b\\");
    }
    terminal.feed_test_bytes(payload.as_bytes());

    let mut tracker = ConversationScrollTracker::default();
    let extracted = extract_terminal_lines(&terminal, &mut tracker);
    let distinct_links: std::collections::HashSet<&str> = extracted
        .lines
        .iter()
        .flat_map(|l| l.runs.iter())
        .filter_map(|r| r.link_uri.as_deref())
        .collect();
    assert_eq!(distinct_links.len(), CONVERSATION_MAX_LINKS_PER_SNAPSHOT);
}

#[test]
fn all_conversation_fixtures_match_through_real_60x50_terminal() {
    let manifest_path = conversation_fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("valid manifest JSON");
    let snapshots_dir = conversation_fixtures_root().join("documents");

    let mut checked = 0usize;
    let mut failures = Vec::new();

    for entry in &entries {
        let snapshot_path = snapshots_dir.join(&entry.expected);
        let snapshot_text = fs::read_to_string(&snapshot_path)
            .unwrap_or_else(|err| panic!("failed to read snapshot {}: {err}", snapshot_path.display()));
        let snapshot_doc: ConversationDocument = serde_json::from_str(&snapshot_text)
            .unwrap_or_else(|err| panic!("invalid snapshot {}: {err}", entry.expected));

        let Some(kind) = parse_manifest_agent_kind(&entry.agent_kind) else {
            let non_agent_doc = document::build_from_raw(&RawDocument::no_conversation_form(), None);
            if non_agent_doc == snapshot_doc {
                checked += 1;
            } else {
                failures.push(format!(
                    "non-agent snapshot mismatch for {} (kind={}, expected={})",
                    entry.file, entry.agent_kind, entry.expected
                ));
            }
            continue;
        };

        let fixture_path = conversation_fixtures_root().join("terminal").join(&entry.file);
        let raw_text = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();

        let base_line_usize = usize::try_from(entry.options.base_line_no).expect("baseLineNo fits usize");
        let scrollback = (raw_lines.len() * 8 + base_line_usize + 256).max(4_096);
        let terminal = make_mirror_terminal(50, 60, scrollback);

        if base_line_usize > 0 {
            let prefix = "\r\n".repeat(base_line_usize);
            terminal.feed_test_bytes(prefix.as_bytes());
        }
        feed_lines(&terminal, &raw_lines);

        let mut tracker = ConversationScrollTracker::default();
        let extracted = extract_terminal_lines(&terminal, &mut tracker);

        let extracted_for_compare = if base_line_usize > 0 {
            let trimmed_lines = extracted.lines.get(base_line_usize..).unwrap_or(&[]).to_vec();
            TerminalLines {
                base_line: extracted.base_line + entry.options.base_line_no,
                lines: trimmed_lines,
            }
        } else {
            extracted
        };

        let actual_doc = document::build(kind, &extracted_for_compare, None);
        if actual_doc == snapshot_doc {
            checked += 1;
        } else {
            failures.push(format!(
                "60-col mismatch for {} (kind={}, expected={}, viewStateCols={:?})",
                entry.file, entry.agent_kind, entry.expected, entry.options.view_state_cols
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "{} fixture(s) mismatched through real 60x50 Term:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(checked, entries.len(), "must verify every manifest fixture at 60 cols");
}

#[test]
fn panel_view_defaults_and_toggles_by_kind_and_flag() {
    use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelView};
    use crate::workspace::WorkspaceId;

    let agent_kinds = [
        PanelKind::Claude,
        PanelKind::Codex,
        PanelKind::OpenCode,
        PanelKind::Agy,
        PanelKind::KiloCode,
        PanelKind::Pi,
        PanelKind::Grok,
    ];
    for kind in agent_kinds {
        let mut panel = Panel::from_content(
            PanelId(1),
            WorkspaceId(1),
            kind,
            PanelContent::Terminal(Terminal::new_static(24, 80, 1000, false, b"", false)),
        );
        assert_eq!(panel.view_override(), None);
        assert_eq!(panel.effective_view(false), PanelView::Terminal);
        assert_eq!(panel.effective_view(true), PanelView::Conversation);
        assert_eq!(panel.toggle_view(false), None);
        assert_eq!(panel.toggle_view(true), Some(PanelView::Terminal));
        assert_eq!(panel.view_override(), Some(PanelView::Terminal));
        assert_eq!(panel.effective_view(true), PanelView::Terminal);
        assert_eq!(panel.toggle_view(true), Some(PanelView::Conversation));
        assert_eq!(panel.effective_view(true), PanelView::Conversation);
        assert_eq!(panel.effective_view(false), PanelView::Terminal);
    }

    let non_agent_kinds = [
        PanelKind::Shell,
        PanelKind::Ssh,
        PanelKind::Command,
        PanelKind::Browser,
        PanelKind::Device,
    ];
    for kind in non_agent_kinds {
        let mut panel = Panel::from_content(
            PanelId(2),
            WorkspaceId(1),
            kind,
            PanelContent::Terminal(Terminal::new_static(24, 80, 1000, false, b"", false)),
        );
        assert_eq!(panel.effective_view(false), PanelView::Terminal);
        assert_eq!(panel.effective_view(true), PanelView::Terminal);
        assert!(!panel.set_view(PanelView::Conversation));
        assert_eq!(panel.toggle_view(true), None);
        assert_eq!(panel.view_override(), None);
    }
}

#[test]
fn runtime_state_round_trips_panel_view_and_migrates_legacy_snapshots() {
    use crate::panel::{PanelKind, PanelView};
    use crate::runtime_state::{PanelState, RuntimeState, WorkspaceState};

    let legacy_yaml = r"
version: 3
workspaces:
  - local_id: ws-1
    name: tide-pool
    panels:
      - local_id: p-1
        name: Claude Code
        kind: claude
        rows: 24
        cols: 80
";
    let legacy = RuntimeState::from_yaml(legacy_yaml).expect("legacy snapshot parses");
    assert_eq!(legacy.workspaces[0].panels[0].view, None);

    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            local_id: "ws-1".to_string(),
            name: "tide-pool".to_string(),
            panels: vec![
                PanelState {
                    local_id: "p-term".to_string(),
                    name: "Claude Code".to_string(),
                    kind: PanelKind::Claude,
                    view: Some(PanelView::Terminal),
                    ..PanelState::default()
                },
                PanelState {
                    local_id: "p-conv".to_string(),
                    name: "Codex".to_string(),
                    kind: PanelKind::Codex,
                    view: Some(PanelView::Conversation),
                    ..PanelState::default()
                },
            ],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };
    let yaml = state.to_yaml().expect("serialize");
    let reloaded = RuntimeState::from_yaml(&yaml).expect("deserialize");
    assert_eq!(reloaded.workspaces[0].panels[0].view, Some(PanelView::Terminal));
    assert_eq!(reloaded.workspaces[0].panels[1].view, Some(PanelView::Conversation));
}

#[test]
fn conversation_view_entry_latch_is_monotonic_and_independent_of_view_mutation_path() {
    use crate::config::ConversationPtyWidthMode;
    use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelView};
    use crate::terminal::{
        CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, TerminalGridSize, resolve_pty_grid_size,
    };
    use crate::workspace::WorkspaceId;

    let narrow = TerminalGridSize::new(15, 62);
    let floor = TerminalGridSize::new(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS);

    // 1. With the feature flag off, reading policy never sets the latch even when
    //    view_override is None (default) or Some(Conversation).
    let mut flag_off_panel = Panel::from_content(
        PanelId(1),
        WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::Terminal(Terminal::new_static(24, 80, 100, false, b"", false)),
    );
    let _ = flag_off_panel.pty_size_policy(false, ConversationPtyWidthMode::Fixed, false);
    assert!(!flag_off_panel.conversation_view_entered);
    flag_off_panel.view_override = Some(PanelView::Conversation);
    let _ = flag_off_panel.pty_size_policy(false, ConversationPtyWidthMode::Fixed, false);
    assert!(!flag_off_panel.conversation_view_entered);

    // 2. Reading pty_size_policy while effective_view is Conversation latches
    //    conversation_view_entered directly on the panel, so even a direct
    //    view_override mutation (bypassing set_view/toggle_view) keeps the floor.
    let mut panel = Panel::from_content(
        PanelId(2),
        WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::Terminal(Terminal::new_static(24, 80, 100, false, b"", false)),
    );
    assert!(!panel.conversation_view_entered);
    assert!(panel.has_opened_conversation(true));
    let policy_in_conv = panel.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
    assert!(panel.conversation_view_entered);
    assert_eq!(resolve_pty_grid_size(narrow, policy_in_conv), floor);

    panel.view_override = Some(PanelView::Terminal);
    let policy_after_direct_mutation = panel.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
    assert!(panel.conversation_view_entered);
    assert_eq!(policy_after_direct_mutation.view, PanelView::Terminal);
    assert!(policy_after_direct_mutation.has_opened_conversation);
    assert_eq!(resolve_pty_grid_size(narrow, policy_after_direct_mutation), floor);

    // 3. Once latched, no subsequent policy read (flag off, FollowPanel, resize_locked)
    //    or view switch ever clears conversation_view_entered back to false.
    let policy_flag_off = panel.pty_size_policy(false, ConversationPtyWidthMode::Fixed, false);
    assert_eq!(resolve_pty_grid_size(narrow, policy_flag_off), narrow);
    assert!(panel.conversation_view_entered);

    let policy_follow = panel.pty_size_policy(true, ConversationPtyWidthMode::FollowPanel, false);
    assert_eq!(resolve_pty_grid_size(narrow, policy_follow), narrow);
    assert!(panel.conversation_view_entered);

    let _ = panel.toggle_view(true);
    let _ = panel.set_view(PanelView::Terminal);
    assert!(panel.conversation_view_entered);
    let policy_restored_fixed = panel.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
    assert_eq!(resolve_pty_grid_size(narrow, policy_restored_fixed), floor);
}
