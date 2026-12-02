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
    ExternalClaudeSession, MAX_THREAD_MARKS, NOT_OPEN_PREVIEW_LIMIT, OpenPanelThread, OpenThreadInput, THREADS_CAPTION,
    ThreadFact, ThreadGroupKind, ThreadList, ThreadMark, ThreadMarkKey, ThreadMarks, ThreadRow, ThreadTarget,
    ThreadWorkspace, ThreadWorkspaceFolder, agent_short_label, agent_task_title, compact_state_duration,
    external_claude_status_attention, workspace_initials,
};

const NOW: i64 = 1_700_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn ws(id: u64, name: &str, color_idx: usize) -> ThreadWorkspace {
    ThreadWorkspace::new(WorkspaceId(id), name, color_idx)
}

fn open(id: u64, kind: PanelKind, ws: &ThreadWorkspace, title: &str, attn: Attention, elapsed: i64) -> OpenThreadInput {
    let since = NOW - elapsed;
    OpenThreadInput {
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

impl OpenThreadInput {
    fn set(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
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
    let (p, f) = (r.open_panel().expect("open"), r.fact.as_ref().map(ThreadFact::text));
    (&r.title, r.kind_label, f, &p.state_duration, p.is_focused)
}

#[test]
fn empty_inputs_and_sparse_groups_omit_empty_sections_in_sequence() {
    let empty = ThreadList::build(Vec::new(), &[], &PickupList::default(), &HashSet::new(), NOW);
    assert_eq!(empty.groups, []);
    assert_eq!(empty.total_count(), 0);
    assert_eq!(empty.visible_count(false), 0);
    assert_eq!(empty.not_open_more_count(), 0);
    assert_eq!(empty.not_open_more_label(), None);
    assert_eq!(THREADS_CAPTION, "THREADS");

    let horizon = ws(1, "horizon", 0);
    let working = open(1, PanelKind::Claude, &horizon, "Minimap", Attention::Working, MINUTE);
    let rows = vec![ready_row(PanelKind::Pi, 20, "Row", "6d ago")];
    let f = pickup_folder("/repo/horizon", "horizon", rows);
    let pickup = PickupList::new(vec![f]).with_updated_at(PanelKind::Pi, session_uuid(20), NOW - 6 * DAY);

    let list = ThreadList::build(vec![working], &[], &pickup, &HashSet::new(), NOW);
    let kinds: Vec<_> = list.groups.iter().map(|g| g.kind).collect();
    assert_eq!(kinds, [ThreadGroupKind::Working, ThreadGroupKind::NotOpen]);
    assert!(list.group(ThreadGroupKind::NeedsYou).is_none());
    assert!(list.group(ThreadGroupKind::ReadyForReview).is_none());
    assert!(list.group(ThreadGroupKind::Idle).is_none());
}

fn build_mockup_thread_list() -> ThreadList {
    use Attention::{Background, Done, Idle, NeedsYou, Working};
    use PanelKind::{Claude, Codex, Pi};

    let (horizon, localci, docs_site) = (ws(1, "horizon", 0), ws(2, "localci", 1), ws(3, "docs-site", 5));
    assert_eq!(
        [&*horizon.initials, &*localci.initials, &*docs_site.initials],
        ["H", "L", "DS"]
    );

    let (h, l, ds) = (&horizon, &localci, &docs_site);
    let open_inputs = vec![
        open(9, Claude, ds, "Release notes draft", Idle, DAY).set(|i| i.branch = Some("main".into())),
        open(6, Codex, h, "Flaky macOS PTY test", Working, 21 * MINUTE).set(|i| {
            i.panel.last_activity_millis = NOW - 15_000;
            i.branch = Some("fix/pty-exit-window".into());
        }),
        open(2, Codex, h, "Bump wgpu", NeedsYou, 2 * MINUTE).set(|i| i.needs_you_cause = Some(BlockedCause::Question)),
        open(4, Pi, ds, "STE pass on install guide", Done, 14 * MINUTE)
            .set(|i| i.branch = Some("docs/ste-install".into())),
        open(7, Claude, l, "Cache key for nextest", Background, 3 * MINUTE)
            .set(|i| i.branch = Some("ci/nextest-cache".into())),
        open(1, Claude, h, "Fix panel resize jitter", NeedsYou, 9 * MINUTE).set(|i| {
            i.panel.is_focused = true;
            i.needs_you_cause = Some(BlockedCause::Permission);
        }),
        open(8, Claude, h, "Explore tmux control mode", Idle, 3 * HOUR)
            .set(|i| i.branch = Some("spike/tmux-control".into())),
        open(3, Claude, l, "Add --json to plan output", Done, HOUR).set(|i| {
            i.branch = Some("feat/plan-json".into());
            i.pull_request = Some("PR #142".into());
        }),
        open(5, Claude, h, "Minimap attention dots", Working, 6 * MINUTE).set(|i| {
            i.panel.last_activity_millis = NOW - 5_000;
            i.branch = Some("feat/minimap-attention".into());
        }),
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
    let titles: Vec<_> = list.groups.iter().map(|g| g.kind.title()).collect();
    assert_eq!(titles, ["Needs you", "Ready for review", "Working", "Idle", "Not open"]);
    let captions: Vec<_> = list.groups.iter().map(|g| g.kind.caption()).collect();
    let exp_caps = ["NEEDS YOU", "READY FOR REVIEW", "WORKING", "IDLE", "NOT OPEN"];
    assert_eq!(captions, exp_caps);
    let counts: Vec<_> = list.groups.iter().map(|g| g.visible_count(false)).collect();
    assert_eq!(counts, [2, 2, 3, 2, 3]);
    assert_eq!((list.open_count, list.not_open_count, list.total_count()), (9, 12, 21));
    assert_eq!((list.visible_count(false), list.visible_count(true)), (12, 21));
    assert_eq!(list.not_open_more_count(), 9);
    let more = list.not_open_more_label();
    assert_eq!(more.as_deref(), Some("9 more in the last 14 days"));

    let not_open = list.group(ThreadGroupKind::NotOpen).expect("not open");
    let vis = not_open.visible_rows(false);
    assert_eq!(vis.len(), NOT_OPEN_PREVIEW_LIMIT);
    assert_eq!(not_open.visible_rows(true).len(), 12);
    assert_eq!(not_open.more_label(true), None);
    let inits = [&*vis[0].tile_initials, &*vis[1].tile_initials, &*vis[2].tile_initials];
    assert_eq!(inits, ["H", "L", "H"]);
    assert_eq!(
        [vis[0].kind_label, vis[1].kind_label, vis[2].kind_label],
        ["CC", "CX", "PI"]
    );
    assert_eq!(&vis[0].title, "Light palette contrast");
    assert_eq!(&vis[1].title, "Parser for workflow YAML");
    assert_eq!(&vis[2].title, "Sidebar row density");
    assert_eq!(vis[0].fact.as_ref().map(ThreadFact::text), Some("2 days ago"));
    assert_eq!(vis[1].workspace.as_ref().map(|w| &*w.name), Some("localci"));
    let resume = vis[0].not_open_session().expect("resumable");
    assert_eq!(resume.folder_path.as_path(), std::path::Path::new("/work/horizon"));
    assert_eq!(resume.row.session_id, session_uuid(101));
}

fn work_row(r: &ThreadRow) -> (&str, Attention, &str) {
    let p = r.open_panel().expect("p");
    (&r.title, p.attention, &p.state_duration)
}

#[test]
fn open_groups_order_longest_wait_or_newest_activity_with_expected_facts() {
    let list = build_mockup_thread_list();
    let rows_of = |k| -> Vec<_> { list.group(k).expect("g").rows.iter().map(row_fields).collect() };

    let needs = rows_of(ThreadGroupKind::NeedsYou);
    let jitter = ("Fix panel resize jitter", "CC", Some("Permission"), "9m", true);
    assert_eq!(needs[0], jitter);
    assert_eq!(needs[1], ("Bump wgpu", "CX", Some("Question"), "2m", false));

    let rev = rows_of(ThreadGroupKind::ReadyForReview);
    let plan_pr = ("Add --json to plan output", "CC", Some("PR #142"), "1h", false);
    assert_eq!(rev[0], plan_pr);
    assert_eq!(
        (rev[1].0, rev[1].1, rev[1].2, rev[1].3),
        ("STE pass on install guide", "PI", Some("docs/ste-install"), "14m")
    );

    let idle = rows_of(ThreadGroupKind::Idle);
    assert_eq!(
        (idle[0].0, idle[0].2, idle[0].3),
        ("Explore tmux control mode", Some("spike/tmux-control"), "3h")
    );
    assert_eq!(idle[1], ("Release notes draft", "CC", Some("main"), "1d", false));

    let work: Vec<_> = list
        .group(ThreadGroupKind::Working)
        .expect("w")
        .rows
        .iter()
        .map(work_row)
        .collect();
    assert_eq!(work[0], ("Minimap attention dots", Attention::Working, "6m"));
    assert_eq!(work[1], ("Flaky macOS PTY test", Attention::Working, "21m"));
    assert_eq!(work[2], ("Cache key for nextest", Attention::Background, "3m"));
}

#[test]
fn not_open_filters_non_ready_deduplicates_open_sessions_and_breaks_ties_deterministically() {
    let horizon = ws(1, "horizon", 0);
    let open_claude = open(10, PanelKind::Claude, &horizon, "Open", Attention::Idle, 0);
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
        open(5, PanelKind::Claude, &horizon, "Second", Attention::NeedsYou, MINUTE),
        open(2, PanelKind::Claude, &horizon, "First", Attention::NeedsYou, MINUTE),
        open(8, PanelKind::Codex, &horizon, "Later", Attention::Working, MINUTE),
        open(3, PanelKind::Codex, &horizon, "Earlier", Attention::Working, MINUTE),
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
    use PanelKind::{Agy, Browser, Claude, Codex, Grok, KiloCode, OpenCode, Pi, Shell};
    let inits = ["horizon", "docs-site", "Checkout redesign", "ßeta"].map(workspace_initials);
    assert_eq!(inits, ["H", "DS", "CR", "S"]);
    assert_eq!(
        [Claude, Codex, Pi, OpenCode, Agy].map(agent_short_label),
        [Some("CC"), Some("CX"), Some("PI"), Some("OC"), Some("AG")]
    );
    assert_eq!(
        [KiloCode, Grok, Shell, Browser].map(agent_short_label),
        [Some("KC"), Some("GB"), None, None]
    );

    let presets: [PresetConfig; 1] = [serde_json::from_str(r#"{"name":"Claude Code","kind":"claude"}"#).expect("p")];
    let claude_label = agent_task_title(Claude, "Claude Code", true, "CC", "\u{2733} Fix jitter", &presets);
    assert_eq!(claude_label, "Fix jitter");
    let raw_cx = "[ ! ] Action Required | Run | work";
    let codex_label = agent_task_title(Codex, "Backend", true, "Backend", raw_cx, &presets);
    assert_eq!(codex_label, "Backend \u{00B7} work");
    let long = format!("a\u{1b}\n{}", "x".repeat(MAX_TITLE_CHARS + 40));
    let cleaned = agent_task_title(Pi, "Pi", false, &long, "", &[]);
    assert_eq!(
        (cleaned.chars().count(), cleaned.chars().any(char::is_control)),
        (MAX_TITLE_CHARS, false)
    );

    let s1 = [0, -50, NOW + 30_000, NOW - 59_999, NOW - MINUTE].map(|s| compact_state_duration(NOW, s));
    assert_eq!(s1, ["", "", "<1m", "<1m", "1m"]);
    let s2 = [
        NOW - 21 * MINUTE,
        NOW - HOUR,
        NOW - 23 * HOUR,
        NOW - DAY,
        NOW - 14 * DAY,
    ]
    .map(|s| compact_state_duration(NOW, s));
    assert_eq!(s2, ["21m", "1h", "23h", "1d", "14d"]);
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
    let (session, mut initial, mut claude_ledger) = (session_uuid(1), TurnLedger::default(), TurnLedger::default());
    claude_ledger.apply(&hook_event(&session, "UserPromptSubmit"), NOW - 20 * MINUTE);
    claude_ledger.apply(&hook_event(&session, "Stop"), NOW - 10 * MINUTE);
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
    let needs_you = list.group(ThreadGroupKind::NeedsYou).expect("codex");
    let cause = needs_you.rows[0].fact.as_ref().map(ThreadFact::text);
    assert_eq!((&*needs_you.rows[0].title, cause), ("Bump wgpu", Some("Permission")));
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

#[test]
fn pinned_and_resolved_groups_preserve_facts_sort_deterministically_and_track_collapsed_counts() {
    let w = ws(1, "horizon", 0);
    let mut urgent = open(1, PanelKind::Claude, &w, "Fix resize", Attention::NeedsYou, 5 * MINUTE);
    urgent.needs_you_cause = Some(BlockedCause::Permission);
    urgent.panel.session_id = Some(session_uuid(1));

    let mut done_pr = open(2, PanelKind::Claude, &w, "Add json plan", Attention::Done, 10 * MINUTE);
    done_pr.pull_request = Some("PR #142".into());
    done_pr.panel.session_id = Some(session_uuid(2));

    let mut idle_open = open(3, PanelKind::Codex, &w, "Explore tmux", Attention::Idle, 20 * MINUTE);
    idle_open.branch = Some("main".into());

    let mut working_open = open(4, PanelKind::Pi, &w, "STE pass", Attention::Working, 2 * MINUTE);
    working_open.branch = Some("docs/ste".into());

    let folder = pickup_folder(
        "/work/horizon",
        "horizon",
        vec![
            ready_row(PanelKind::Claude, 10, "Pinned closed", "1h ago"),
            ready_row(PanelKind::Codex, 11, "Resolved closed", "2d ago"),
            ready_row(PanelKind::Claude, 12, "Unmarked closed", "3d ago"),
        ],
    );
    let pickup = PickupList::new(vec![folder])
        .with_updated_at(PanelKind::Claude, session_uuid(10), NOW - HOUR)
        .with_updated_at(PanelKind::Codex, session_uuid(11), NOW - 2 * DAY)
        .with_updated_at(PanelKind::Claude, session_uuid(12), NOW - 3 * DAY);

    let mut marks = ThreadMarks::default();
    assert!(marks.set_for_open(PanelKind::Codex, "panel-3", None, Some(ThreadMark::Pinned)));
    assert!(marks.set_for_open(
        PanelKind::Claude,
        "panel-1",
        Some(&session_uuid(1)),
        Some(ThreadMark::Pinned)
    ));
    assert!(marks.set_for_session(PanelKind::Claude, &session_uuid(10), Some(ThreadMark::Pinned)));
    assert!(marks.set_for_open(
        PanelKind::Claude,
        "panel-2",
        Some(&session_uuid(2)),
        Some(ThreadMark::Resolved)
    ));
    assert!(marks.set_for_session(PanelKind::Codex, &session_uuid(11), Some(ThreadMark::Resolved)));

    let folders = [ThreadWorkspaceFolder::new(w, "/work/horizon", None)];
    let list = ThreadList::build_with_marks(
        vec![urgent, done_pr, idle_open, working_open],
        &folders,
        &pickup,
        &HashSet::new(),
        &marks,
        NOW,
    );

    let kinds: Vec<_> = list.groups.iter().map(|g| g.kind).collect();
    assert_eq!(
        kinds,
        vec![
            ThreadGroupKind::Pinned,
            ThreadGroupKind::Working,
            ThreadGroupKind::NotOpen,
            ThreadGroupKind::Resolved,
        ]
    );

    let pinned = list.group(ThreadGroupKind::Pinned).expect("pinned");
    let pinned_titles: Vec<_> = pinned.rows.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(pinned_titles, vec!["Fix resize", "Explore tmux", "Pinned closed"]);
    assert_eq!(pinned.rows[0].fact.as_ref().map(ThreadFact::text), Some("Permission"));
    assert_eq!(pinned.rows[1].fact.as_ref().map(ThreadFact::text), Some("main"));
    assert_eq!(pinned.rows[2].fact.as_ref().map(ThreadFact::text), Some("1h ago"));

    let resolved = list.group(ThreadGroupKind::Resolved).expect("resolved");
    let resolved_titles: Vec<_> = resolved.rows.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(resolved_titles, vec!["Add json plan", "Resolved closed"]);
    assert_eq!(resolved.rows[0].fact.as_ref().map(ThreadFact::text), Some("PR #142"));
    assert_eq!(resolved.header_count(false), 2);
    assert_eq!(resolved.displayed_rows(false, false), &[]);
    assert_eq!(resolved.displayed_rows(false, true).len(), 2);
    assert_eq!(
        (list.displayed_count(false, false), list.displayed_count(false, true)),
        (5, 7)
    );
}

#[test]
fn thread_marks_enforce_mutual_exclusion_upgrade_bindings_cap_entries_and_round_trip() {
    let mut marks = ThreadMarks::default();
    let sid = session_uuid(42);

    // Pinning an unbound panel and then binding its session upgrades to Session key.
    assert!(marks.set_for_open(PanelKind::Claude, "panel-local", None, Some(ThreadMark::Pinned)));
    assert_eq!(marks.pinned(), &[ThreadMarkKey::panel("panel-local")]);
    assert!(marks.upgrade_panel_binding(PanelKind::Claude, "panel-local", &sid));
    assert_eq!(marks.pinned(), &[ThreadMarkKey::session(PanelKind::Claude, &sid)]);
    assert_eq!(
        marks.mark_for_session(PanelKind::Claude, &sid),
        Some(ThreadMark::Pinned)
    );

    // Resolving the same thread removes it from Pinned (mutual exclusion).
    assert!(marks.set_for_open(PanelKind::Claude, "panel-local", Some(&sid), Some(ThreadMark::Resolved)));
    assert_eq!(marks.pinned(), &[]);
    assert_eq!(
        marks.mark_for_session(PanelKind::Claude, &sid),
        Some(ThreadMark::Resolved)
    );

    // Closing an unbound panel drops its Panel mark while keeping bound Session marks.
    assert!(marks.set_for_open(PanelKind::Pi, "pi-ephemeral", None, Some(ThreadMark::Pinned)));
    assert_eq!(marks.pinned(), &[ThreadMarkKey::panel("pi-ephemeral")]);
    marks.retire_closed_panel(PanelKind::Pi, "pi-ephemeral", None);
    assert_eq!(marks.pinned(), &[]);

    // YAML + JSON backward compatibility and forgiving validation.
    let decoded_empty: crate::RuntimeState = serde_yaml::from_str("version: 3\nworkspaces: []\n").expect("legacy yaml");
    assert!(decoded_empty.thread_marks.is_empty());

    let forgiving: ThreadMarks = serde_json::from_value(serde_json::json!({
        "pinned": [
            {"target": "session", "kind": "claude", "session_id": sid},
            {"target": "panel", "local_id": "bad space"},
            {"target": "unknown_future"}
        ],
        "resolved": [
            {"target": "session", "kind": "claude", "session_id": sid}
        ]
    }))
    .expect("forgiving decode");
    assert_eq!(forgiving.pinned().len(), 1);
    assert_eq!(forgiving.resolved(), &[]);

    for idx in 0..(MAX_THREAD_MARKS + 10) {
        marks.set_for_session(PanelKind::Codex, &format!("sid-{idx}"), Some(ThreadMark::Resolved));
    }
    assert_eq!(marks.pinned().len() + marks.resolved().len(), MAX_THREAD_MARKS);
}

#[test]
fn external_claude_status_tokens_map_to_attention_and_causes() {
    for (status, expected) in [
        (
            Some("permission"),
            (Attention::NeedsYou, Some(BlockedCause::Permission)),
        ),
        (Some("question"), (Attention::NeedsYou, Some(BlockedCause::Question))),
        (Some("waiting"), (Attention::NeedsYou, None)),
        (Some("ready"), (Attention::Done, None)),
        (Some("shell"), (Attention::Working, None)),
        (Some("idle"), (Attention::Idle, None)),
        (None, (Attention::Idle, None)),
    ] {
        assert_eq!(external_claude_status_attention(status), expected, "{status:?}");
    }
}

fn test_external(
    sid: &str,
    pid: u32,
    cwd: &str,
    name: Option<&str>,
    status: &str,
    branch: &str,
    mins: i64,
) -> ExternalClaudeSession {
    let ts = Some(NOW - mins * MINUTE);
    ExternalClaudeSession {
        session_id: sid.to_owned(),
        pid,
        cwd: Some(PathBuf::from(cwd)),
        name: name.map(str::to_owned),
        status: Some(status.to_owned()),
        branch: Some(branch.to_owned()),
        started_at_millis: ts,
        updated_at_millis: ts,
        status_updated_at_millis: ts,
    }
}

#[test]
fn external_claude_sessions_deduplicate_open_and_not_open_and_support_marks() {
    let horizon = ws(1, "horizon", 0);
    let folders = [ThreadWorkspaceFolder::new(horizon.clone(), "/work/horizon", None)];
    let (sid_open, sid_wait, sid_work, sid_pin, sid_closed) = (
        session_uuid(70),
        session_uuid(71),
        session_uuid(72),
        session_uuid(73),
        session_uuid(74),
    );
    let mut open_row = open(
        1,
        PanelKind::Claude,
        &horizon,
        "Open in Horizon",
        Attention::Working,
        2 * MINUTE,
    );
    open_row.panel.session_id = Some(sid_open.clone());

    let externals = vec![
        test_external(
            &sid_open,
            4001,
            "/work/horizon",
            Some("Duplicate"),
            "working",
            "main",
            1,
        ),
        test_external(
            &sid_wait,
            4002,
            "/work/horizon",
            Some("External gate"),
            "permission",
            "feat/ext",
            4,
        ),
        test_external(&sid_work, 4003, "/work/other-repo", None, "thinking", "fix/wire", 1),
        test_external(&sid_pin, 4004, "/work/horizon", Some("Pinned ext"), "idle", "main", 5),
    ];
    let rows = vec![
        ready_row(PanelKind::Claude, 72, "Stale pickup copy", "1m ago"),
        ready_row(PanelKind::Claude, 74, "Closed session", "2d ago"),
    ];
    let pickup = PickupList::new(vec![pickup_folder("/work/horizon", "horizon", rows)])
        .with_updated_at(PanelKind::Claude, &sid_work, NOW - MINUTE)
        .with_updated_at(PanelKind::Claude, &sid_closed, NOW - 2 * DAY);

    let mut marks = ThreadMarks::default();
    marks.set_for_session(PanelKind::Claude, &sid_pin, Some(ThreadMark::Pinned));

    let list = ThreadList::build_with_external(
        vec![open_row],
        &externals,
        &folders,
        &pickup,
        &HashSet::new(),
        &marks,
        NOW,
    );
    assert_eq!(list.open_count, 1);
    assert_eq!(list.external_count, 3);
    assert_eq!(list.not_open_count, 1);
    assert_eq!(list.total_count(), 5);

    let pinned = list.group(ThreadGroupKind::Pinned).expect("pinned");
    assert_eq!(pinned.rows[0].title, "Pinned ext");
    assert_eq!(
        pinned.rows[0].fact.as_ref().map(ThreadFact::text),
        Some("Outside \u{00B7} main")
    );
    assert!(pinned.rows[0].external_session().is_some());

    let needs_you = list.group(ThreadGroupKind::NeedsYou).expect("needs you");
    assert_eq!(needs_you.rows[0].title, "External gate");
    assert_eq!(
        needs_you.rows[0].fact.as_ref().map(ThreadFact::text),
        Some("Permission \u{00B7} outside")
    );
    assert_eq!(needs_you.rows[0].tile_initials, "H");
    assert_eq!(needs_you.rows[0].external_session().expect("ext").state_duration, "4m");

    let working = list.group(ThreadGroupKind::Working).expect("working");
    assert_eq!(working.rows.len(), 2);
    assert_eq!(working.rows[0].title, "other-repo");
    assert_eq!(working.rows[0].tile_initials, "OR");
    assert_eq!(
        working.rows[0].fact.as_ref().map(ThreadFact::text),
        Some("Outside \u{00B7} fix/wire")
    );
    assert_eq!(
        list.group(ThreadGroupKind::NotOpen).expect("not open").rows[0].title,
        "Closed session"
    );
}
