use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::agent_work::{BlockedCause, HookEvent, TITLE_SETTLE_MILLIS, TitleState, TurnLedger};
use crate::attention::{Attention, AttentionBoard};
use crate::board::Board;
use crate::config::PresetConfig;
use crate::device::{DeviceInput, DevicePanelState, DeviceViewTarget};
use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelResume};
use crate::runtime_state::AgentSessionKey;
use crate::session_pickup::{MAX_TITLE_CHARS, PickupFolder, PickupList, PickupRow, PickupState};
use crate::workspace::{Workspace, WorkspaceId};

use super::{
    NOT_OPEN_PREVIEW_LIMIT, OpenPanelThread, OpenThreadInput, THREADS_CAPTION, ThreadFact, ThreadGroupKind, ThreadList,
    ThreadRow, ThreadTarget, ThreadWorkspace, ThreadWorkspaceFolder, agent_short_label, agent_task_title,
    compact_state_duration, workspace_initials,
};

const NOW: i64 = 1_700_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn ws(id: u64, name: &str, color_idx: usize) -> ThreadWorkspace {
    ThreadWorkspace::new(WorkspaceId(id), name, color_idx)
}

impl OpenThreadInput {
    fn test(id: u64, kind: PanelKind, ws: &ThreadWorkspace, title: &str, attn: Attention, elapsed: i64) -> Self {
        let since = NOW - elapsed;
        Self {
            kind,
            workspace: ws.clone(),
            title: title.to_owned(),
            needs_you_cause: None,
            branch: None,
            pull_request: None,
            panel: OpenPanelThread {
                panel_id: PanelId(id),
                local_id: format!("panel-{id}"),
                session_id: Some(session_uuid(id)),
                attention: attn,
                is_focused: false,
                since_millis: since,
                state_duration: String::new(),
                last_activity_millis: since,
            },
        }
    }

    fn focused(mut self) -> Self {
        self.panel.is_focused = true;
        self
    }

    fn cause(mut self, cause: BlockedCause) -> Self {
        self.needs_you_cause = Some(cause);
        self
    }

    fn activity_ago(mut self, elapsed: i64) -> Self {
        self.panel.last_activity_millis = NOW - elapsed;
        self
    }

    fn branch(mut self, branch: &str) -> Self {
        self.branch = Some(branch.to_owned());
        self
    }

    fn pr(mut self, pr: &str) -> Self {
        self.pull_request = Some(pr.to_owned());
        self
    }
}

fn ready_row(kind: PanelKind, id: u64, title: &str, last_active: &str) -> PickupRow {
    pickup_row(kind, id, title, last_active, PickupState::Ready)
}

fn pickup_row(kind: PanelKind, id: u64, title: &str, last_active: &str, state: PickupState) -> PickupRow {
    PickupRow {
        kind,
        session_id: session_uuid(id),
        title: title.to_owned(),
        last_active: last_active.to_owned(),
        state,
    }
}

fn pickup_folder(path: &str, name: &str, rows: Vec<PickupRow>) -> PickupFolder {
    PickupFolder {
        path: PathBuf::from(path),
        name: name.to_owned(),
        parent: "~/github".to_owned(),
        exists: true,
        rows,
    }
}

fn session_uuid(seed: u64) -> String {
    format!("00000000-0000-4000-8000-{seed:012x}")
}

fn headless_panel(id: u64, workspace_id: WorkspaceId, kind: PanelKind, title: &str, session: Option<u64>) -> Panel {
    let target = DeviceViewTarget::parse("127.0.0.1:5900").expect("loopback target");
    let state = DevicePanelState {
        target,
        input: DeviceInput::default(),
        identity: None,
        connect_on_start: false,
        ssh_tunnel: None,
    };
    let mut panel = Panel::from_content(PanelId(id), workspace_id, kind, PanelContent::Device(state));
    panel.title = title.to_owned();
    panel.launched_at_millis = NOW - 2 * HOUR;
    if let Some(seed) = session {
        panel.resume = PanelResume::Session {
            session_id: session_uuid(seed),
        };
    }
    panel
}

fn hook_event(session_id: &str, name: &str) -> HookEvent {
    HookEvent {
        session_id: session_id.to_owned(),
        prompt_id: Some("p1".into()),
        hook_event_name: name.to_owned(),
        ..HookEvent::default()
    }
}

fn row_fields(r: &ThreadRow) -> (&str, &str, Option<&str>, &str, bool) {
    let p = r.open_panel().expect("open");
    (
        &r.title,
        r.kind_label,
        r.fact.as_ref().map(ThreadFact::text),
        &p.state_duration,
        p.is_focused,
    )
}

#[test]
fn empty_inputs_and_sparse_groups_omit_empty_sections_in_sequence() {
    let empty = ThreadList::build(Vec::new(), &[], &PickupList::default(), &HashSet::new(), NOW);
    assert_eq!(empty.groups, []);
    assert_eq!((empty.total_count(), empty.visible_count(false)), (0, 0));
    assert_eq!((empty.not_open_more_count(), empty.not_open_more_label()), (0, None));
    assert_eq!(THREADS_CAPTION, "THREADS");

    let horizon = ws(1, "horizon", 0);
    let working = OpenThreadInput::test(1, PanelKind::Claude, &horizon, "Minimap", Attention::Working, MINUTE);
    let rows = vec![ready_row(PanelKind::Pi, 20, "Sidebar row density", "6 days ago")];
    let pickup = PickupList::new(vec![pickup_folder("/repo/horizon", "horizon", rows)]).with_updated_at(
        PanelKind::Pi,
        session_uuid(20),
        NOW - 6 * DAY,
    );

    let list = ThreadList::build(vec![working], &[], &pickup, &HashSet::new(), NOW);
    let kinds: Vec<_> = list.groups.iter().map(|g| g.kind).collect();
    assert_eq!(kinds, vec![ThreadGroupKind::Working, ThreadGroupKind::NotOpen]);
    assert!(list.group(ThreadGroupKind::NeedsYou).is_none());
    assert!(list.group(ThreadGroupKind::ReadyForReview).is_none());
    assert!(list.group(ThreadGroupKind::Idle).is_none());
}

fn build_mockup_thread_list() -> ThreadList {
    use Attention::{Background, Done, Idle, NeedsYou, Working};
    use PanelKind::{Claude, Codex, Pi};

    let (horizon, localci, docs_site) = (ws(1, "horizon", 0), ws(2, "localci", 1), ws(3, "docs-site", 5));
    assert_eq!(
        (&*horizon.initials, &*localci.initials, &*docs_site.initials),
        ("H", "L", "DS")
    );

    let open_inputs = vec![
        OpenThreadInput::test(9, Claude, &docs_site, "Release notes draft", Idle, DAY).branch("main"),
        OpenThreadInput::test(6, Codex, &horizon, "Flaky macOS PTY test", Working, 21 * MINUTE)
            .activity_ago(15_000)
            .branch("fix/pty-exit-window"),
        OpenThreadInput::test(2, Codex, &horizon, "Bump wgpu", NeedsYou, 2 * MINUTE).cause(BlockedCause::Question),
        OpenThreadInput::test(4, Pi, &docs_site, "STE pass on install guide", Done, 14 * MINUTE)
            .branch("docs/ste-install"),
        OpenThreadInput::test(7, Claude, &localci, "Cache key for nextest", Background, 3 * MINUTE)
            .branch("ci/nextest-cache"),
        OpenThreadInput::test(1, Claude, &horizon, "Fix panel resize jitter", NeedsYou, 9 * MINUTE)
            .focused()
            .cause(BlockedCause::Permission),
        OpenThreadInput::test(8, Claude, &horizon, "Explore tmux control mode", Idle, 3 * HOUR)
            .branch("spike/tmux-control"),
        OpenThreadInput::test(3, Claude, &localci, "Add --json to plan output", Done, HOUR)
            .branch("feat/plan-json")
            .pr("PR #142"),
        OpenThreadInput::test(5, Claude, &horizon, "Minimap attention dots", Working, 6 * MINUTE)
            .activity_ago(5_000)
            .branch("feat/minimap-attention"),
    ];

    let mut horizon_rows = vec![
        ready_row(Claude, 101, "Light palette contrast", "2 days ago"),
        ready_row(Pi, 103, "Sidebar row density", "6 days ago"),
    ];
    for extra in 0..9_u64 {
        horizon_rows.push(ready_row(Claude, 200 + extra, &format!("Old {extra}"), "10 days ago"));
    }
    let localci_rows = vec![ready_row(Codex, 102, "Parser for workflow YAML", "4 days ago")];
    let mut pickup = PickupList::new(vec![
        pickup_folder("/work/horizon", "horizon", horizon_rows),
        pickup_folder("/work/localci", "localci", localci_rows),
    ])
    .with_updated_at(Claude, session_uuid(101), NOW - 2 * DAY)
    .with_updated_at(Codex, session_uuid(102), NOW - 4 * DAY)
    .with_updated_at(Pi, session_uuid(103), NOW - 6 * DAY);
    for extra in 0..9_u64 {
        let offset = i64::try_from(extra).expect("offset");
        pickup.record_updated_at(Claude, session_uuid(200 + extra), NOW - 7 * DAY - offset * HOUR);
    }

    let folders = vec![
        ThreadWorkspaceFolder::new(horizon, "/work/horizon", None),
        ThreadWorkspaceFolder::new(localci, "/work/localci", None),
    ];
    ThreadList::build(open_inputs, &folders, &pickup, &HashSet::new(), NOW)
}

#[test]
fn full_five_group_mockup_scenario_matches_counts_captions_and_overflow() {
    let list = build_mockup_thread_list();
    let meta: Vec<_> = list
        .groups
        .iter()
        .map(|g| (g.kind.title(), g.kind.caption(), g.visible_count(false)))
        .collect();
    assert_eq!(
        meta,
        vec![
            ("Needs you", "NEEDS YOU", 2),
            ("Ready for review", "READY FOR REVIEW", 2),
            ("Working", "WORKING", 3),
            ("Idle", "IDLE", 2),
            ("Not open", "NOT OPEN", 3),
        ]
    );
    assert_eq!((list.open_count, list.not_open_count, list.total_count()), (9, 12, 21));
    assert_eq!((list.visible_count(false), list.visible_count(true)), (12, 21));
    assert_eq!(list.not_open_more_count(), 9);
    let expected_more = "9 more in the last 14 days";
    assert_eq!(list.not_open_more_label().as_deref(), Some(expected_more));

    let not_open = list.group(ThreadGroupKind::NotOpen).expect("not open");
    assert_eq!(not_open.visible_rows(false).len(), NOT_OPEN_PREVIEW_LIMIT);
    assert_eq!(not_open.visible_rows(true).len(), 12);
    assert_eq!(not_open.more_label(true), None);
    let preview: Vec<_> = not_open
        .visible_rows(false)
        .iter()
        .map(|r| (&*r.tile_initials, r.kind_label, &*r.title))
        .collect();
    assert_eq!(
        preview,
        [
            ("H", "CC", "Light palette contrast"),
            ("L", "CX", "Parser for workflow YAML"),
            ("H", "PI", "Sidebar row density")
        ]
    );
    assert_eq!(
        not_open.visible_rows(false)[0].fact.as_ref().map(ThreadFact::text),
        Some("2 days ago")
    );
    let second_ws = not_open.visible_rows(false)[1].workspace.as_ref().map(|w| &*w.name);
    assert_eq!(second_ws, Some("localci"));
    let resume = not_open.visible_rows(false)[0].not_open_session().expect("resumable");
    assert_eq!(resume.folder_path.as_path(), PathBuf::from("/work/horizon").as_path());
    assert_eq!(resume.row.session_id, session_uuid(101));
}

#[test]
fn open_groups_order_longest_wait_or_newest_activity_with_expected_facts() {
    let list = build_mockup_thread_list();
    let summary = |kind| -> Vec<_> { list.group(kind).expect("group").rows.iter().map(row_fields).collect() };

    assert_eq!(
        summary(ThreadGroupKind::NeedsYou),
        vec![
            ("Fix panel resize jitter", "CC", Some("Permission"), "9m", true),
            ("Bump wgpu", "CX", Some("Question"), "2m", false),
        ]
    );
    let brief = |kind| -> Vec<_> {
        list.group(kind)
            .expect("group")
            .rows
            .iter()
            .map(|r| {
                (
                    &*r.title,
                    r.fact.as_ref().map(ThreadFact::text),
                    &*r.open_panel().expect("open").state_duration,
                )
            })
            .collect()
    };
    assert_eq!(
        brief(ThreadGroupKind::ReadyForReview),
        [
            ("Add --json to plan output", Some("PR #142"), "1h"),
            ("STE pass on install guide", Some("docs/ste-install"), "14m")
        ]
    );
    assert_eq!(
        brief(ThreadGroupKind::Idle),
        [
            ("Explore tmux control mode", Some("spike/tmux-control"), "3h"),
            ("Release notes draft", Some("main"), "1d")
        ]
    );

    let working: Vec<_> = list
        .group(ThreadGroupKind::Working)
        .expect("working")
        .rows
        .iter()
        .map(|r| {
            let p = r.open_panel().expect("open");
            (&*r.title, p.attention, &*p.state_duration)
        })
        .collect();
    assert_eq!(
        working,
        vec![
            ("Minimap attention dots", Attention::Working, "6m"),
            ("Flaky macOS PTY test", Attention::Working, "21m"),
            ("Cache key for nextest", Attention::Background, "3m"),
        ]
    );
}

#[test]
fn not_open_filters_non_ready_deduplicates_open_sessions_and_breaks_ties_deterministically() {
    let horizon = ws(1, "horizon", 0);
    let open_claude = OpenThreadInput::test(10, PanelKind::Claude, &horizon, "Open", Attention::Idle, 0);
    let extra_open = HashSet::from([AgentSessionKey::new(PanelKind::Pi, session_uuid(11))]);

    let rows = vec![
        ready_row(PanelKind::Claude, 10, "Duplicate open", "1 hour ago"),
        ready_row(PanelKind::Pi, 11, "Exited open panel", "2 hours ago"),
        pickup_row(PanelKind::Claude, 12, "Live", "now", PickupState::OpenInAnotherProgram),
        pickup_row(PanelKind::Codex, 13, "Gone", "1d", PickupState::FolderGone),
        pickup_row(PanelKind::Pi, 14, "Missing", "1d", PickupState::ProgramMissing),
        ready_row(PanelKind::Codex, 15, "Ready symlinked", "3 hours ago"),
    ];
    let unmatched = vec![ready_row(PanelKind::Claude, 16, "Unmatched", "3h ago")];
    let pickup = PickupList::new(vec![
        pickup_folder("/real/horizon", "horizon", rows),
        pickup_folder("/unopened/new-service", "new-service", unmatched),
    ])
    .with_updated_at(PanelKind::Codex, session_uuid(15), NOW - 3 * HOUR)
    .with_updated_at(PanelKind::Claude, session_uuid(16), NOW - 3 * HOUR);

    let folders = vec![ThreadWorkspaceFolder::new(
        horizon.clone(),
        "/symlink/horizon/.",
        Some(PathBuf::from("/real/horizon/")),
    )];
    let list = ThreadList::build(vec![open_claude], &folders, &pickup, &extra_open, NOW);
    let not_open = list.group(ThreadGroupKind::NotOpen).expect("not open");
    assert_eq!(not_open.rows.len(), 2);
    let (r0, r1) = (&not_open.rows[0], &not_open.rows[1]);
    assert_eq!((&*r0.title, &*r0.tile_initials), ("Ready symlinked", "H"));
    assert_eq!(r0.workspace.as_ref().map(|w| w.id), Some(WorkspaceId(1)));
    assert!(r0.open_panel().is_none());
    assert_eq!((&*r1.title, &*r1.tile_initials), ("Unmatched", "NS"));
    assert!(r1.workspace.is_none());

    let ties = vec![
        OpenThreadInput::test(5, PanelKind::Claude, &horizon, "Second", Attention::NeedsYou, MINUTE),
        OpenThreadInput::test(2, PanelKind::Claude, &horizon, "First", Attention::NeedsYou, MINUTE),
        OpenThreadInput::test(8, PanelKind::Codex, &horizon, "Later", Attention::Working, MINUTE),
        OpenThreadInput::test(3, PanelKind::Codex, &horizon, "Earlier", Attention::Working, MINUTE),
    ];
    let tie_list = ThreadList::build(ties, &[], &PickupList::default(), &HashSet::new(), NOW);
    let ids = |kind| -> Vec<_> {
        tie_list
            .group(kind)
            .expect("group")
            .rows
            .iter()
            .map(|r| r.open_panel().expect("open").panel_id)
            .collect()
    };
    assert_eq!(ids(ThreadGroupKind::NeedsYou), vec![PanelId(2), PanelId(5)]);
    assert_eq!(ids(ThreadGroupKind::Working), vec![PanelId(3), PanelId(8)]);
}

#[test]
fn task_titles_initials_short_codes_and_durations_sanitize_and_bound_values() {
    let initials: Vec<_> = ["horizon", "docs-site", "Checkout redesign", "ßeta"]
        .into_iter()
        .map(workspace_initials)
        .collect();
    assert_eq!(initials, ["H", "DS", "CR", "S"]);

    let kinds = [
        PanelKind::Claude,
        PanelKind::Codex,
        PanelKind::Pi,
        PanelKind::OpenCode,
        PanelKind::Agy,
        PanelKind::KiloCode,
        PanelKind::Grok,
        PanelKind::Shell,
        PanelKind::Browser,
    ];
    let codes: Vec<_> = kinds.into_iter().map(agent_short_label).collect();
    assert_eq!(
        codes,
        [
            Some("CC"),
            Some("CX"),
            Some("PI"),
            Some("OC"),
            Some("AG"),
            Some("KC"),
            Some("GB"),
            None,
            None
        ]
    );

    let presets: [PresetConfig; 1] = [serde_json::from_str(r#"{"name":"Claude Code","kind":"claude"}"#).expect("p")];
    let claude_got = agent_task_title(
        PanelKind::Claude,
        "Claude Code",
        true,
        "Claude Code",
        "\u{2733} Fix jitter",
        &presets,
    );
    assert_eq!(claude_got, "Fix jitter");
    let codex_got = agent_task_title(
        PanelKind::Codex,
        "Backend",
        true,
        "Backend",
        "[ ! ] Action Required | Run | work",
        &presets,
    );
    assert_eq!(codex_got, "Backend \u{00B7} work");
    let raw_long = format!("a\u{1b}\n{}", "x".repeat(MAX_TITLE_CHARS + 40));
    let cleaned = agent_task_title(PanelKind::Pi, "Pi", false, &raw_long, "", &[]);
    assert_eq!(cleaned.chars().count(), MAX_TITLE_CHARS);
    assert!(!cleaned.chars().any(char::is_control));

    let samples = [
        0,
        -50,
        NOW + 30_000,
        NOW - 59_999,
        NOW - MINUTE,
        NOW - 21 * MINUTE,
        NOW - HOUR,
        NOW - 23 * HOUR,
        NOW - DAY,
        NOW - 14 * DAY,
    ];
    let durations: Vec<_> = samples.into_iter().map(|s| compact_state_duration(NOW, s)).collect();
    assert_eq!(durations, ["", "", "<1m", "<1m", "1m", "21m", "1h", "23h", "1d", "14d"]);
}

fn sample_board_fixture() -> (Board, AttentionBoard) {
    let mut board = Board::new();
    let mut ws_horizon = Workspace::new(WorkspaceId(1), "horizon".to_owned(), 0);
    ws_horizon.cwd = Some(PathBuf::from("/work/horizon"));
    let mut ws_docs = Workspace::new(WorkspaceId(2), "docs-site".to_owned(), 5);
    ws_docs.cwd = Some(PathBuf::from("/work/docs-site"));

    let mut claude = headless_panel(1, WorkspaceId(1), PanelKind::Claude, "Claude", Some(1));
    claude.terminal_title = "\u{2733} Fix panel resize jitter".to_owned();
    let mut codex = headless_panel(2, WorkspaceId(1), PanelKind::Codex, "Codex", None);
    codex.terminal_title = "[ ! ] Action Required | Edit | Bump wgpu".to_owned();
    let pi = headless_panel(3, WorkspaceId(2), PanelKind::Pi, "STE pass on install guide", Some(3));
    let shell = headless_panel(4, WorkspaceId(1), PanelKind::Shell, "bash", None);
    let mut transient = headless_panel(5, WorkspaceId(1), PanelKind::Claude, "Setup helper", None);
    transient.transient = true;
    let mut hidden = headless_panel(6, WorkspaceId(1), PanelKind::Pi, "Hidden agent", Some(6));
    hidden.visible = false;

    for id in [1, 2, 4, 5, 6] {
        ws_horizon.add_panel(PanelId(id));
    }
    ws_docs.add_panel(PanelId(3));
    board.workspaces = vec![ws_horizon, ws_docs];
    board.panels = vec![claude, codex, pi, shell, transient, hidden];
    board.focused = Some(PanelId(1));

    let mut attention = AttentionBoard::default();
    let session = session_uuid(1);
    let mut claude_ledger = TurnLedger::default();
    claude_ledger.apply(&hook_event(&session, "UserPromptSubmit"), NOW - 20 * MINUTE);
    claude_ledger.apply(&hook_event(&session, "Stop"), NOW - 10 * MINUTE);
    let mut initial = TurnLedger::default();
    initial.session_id = session;
    initial.updated_at_millis = NOW - 30 * MINUTE;
    attention.observe_ledger("panel-1", &initial, NOW - 30 * MINUTE);
    attention.observe_ledger("panel-1", &claude_ledger, NOW - 10 * MINUTE);
    attention.observe_title("panel-2", NOW - HOUR, TitleState::Plain, NOW - HOUR);
    attention.observe_title("panel-2", NOW - HOUR, TitleState::NeedsYou, NOW - 5 * MINUTE);
    attention.observe_working("panel-3", true, false, NOW - 4 * MINUTE);
    (board, attention)
}

#[test]
fn from_board_tracks_live_attention_transitions_focus_and_excludes_non_agent_or_transient_panels() {
    let (board, mut attention) = sample_board_fixture();
    let rows = vec![
        ready_row(PanelKind::Claude, 1, "Already open", "10m ago"),
        ready_row(PanelKind::Pi, 6, "Hidden on board", "1h ago"),
        ready_row(PanelKind::Claude, 99, "Light palette contrast", "2 days ago"),
    ];
    let folder = pickup_folder("/work/horizon", "horizon", rows);
    let pickup = PickupList::new(vec![folder]).with_updated_at(PanelKind::Claude, session_uuid(99), NOW - 2 * DAY);

    let list = ThreadList::from_board(&board, &attention, &[], &pickup, &HashMap::new(), NOW);
    assert_eq!((list.open_count, list.not_open_count), (3, 1));

    let needs_you = list.group(ThreadGroupKind::NeedsYou).expect("codex needs you");
    assert_eq!(needs_you.rows[0].title, "Bump wgpu");
    assert_eq!(
        needs_you.rows[0].fact.as_ref().map(ThreadFact::text),
        Some("Permission")
    );

    let review = list.group(ThreadGroupKind::ReadyForReview).expect("claude ready");
    assert_eq!(review.rows[0].title, "Fix panel resize jitter");
    assert!(review.rows[0].open_panel().expect("open").is_focused);
    let working_title = &list.group(ThreadGroupKind::Working).expect("pi").rows[0].title;
    assert_eq!(working_title, "STE pass on install guide");

    assert!(attention.note_look("panel-1", NOW - MINUTE));
    attention.observe_title("panel-2", NOW - HOUR, TitleState::Plain, NOW - 2 * MINUTE);
    let settled = NOW - 2 * MINUTE + TITLE_SETTLE_MILLIS;
    attention.observe_title("panel-2", NOW - HOUR, TitleState::Plain, settled);

    let updated = ThreadList::from_board(&board, &attention, &[], &pickup, &HashMap::new(), NOW);
    assert!(updated.group(ThreadGroupKind::NeedsYou).is_none());
    let codex_review = &updated.group(ThreadGroupKind::ReadyForReview).expect("codex").rows[0].title;
    assert_eq!(codex_review, "Bump wgpu");
    let idle_row = &updated.group(ThreadGroupKind::Idle).expect("claude idle").rows[0];
    assert_eq!(idle_row.title, "Fix panel resize jitter");
    assert!(matches!(idle_row.target, ThreadTarget::OpenPanel(_)));
}
