//! Agent threads grouped by state for the sidebar Threads view and start page.
//! Nothing here reads files, spawns processes, or scrapes terminal text.

mod external;
mod marks;
#[cfg(test)]
mod tests;

pub use external::{
    ExternalClaudeSession, ExternalThread, MAX_EXTERNAL_CLAUDE_SESSIONS, MAX_EXTERNAL_CWD_BYTES,
    MAX_EXTERNAL_STATUS_CHARS, external_claude_status_attention,
};
pub use marks::{MAX_THREAD_MARKS, ThreadMark, ThreadMarkKey, ThreadMarks};

use self::external::collect_external_rows;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

use crate::agent_work::{BlockedCause, title_name};
use crate::agents::agent_definition;
use crate::attention::{Attention, AttentionBoard};
use crate::board::Board;
use crate::config::PresetConfig;
use crate::folder_id::lexical_folder_identity;
use crate::panel::{Panel, PanelId, PanelKind};
use crate::runtime_state::AgentSessionKey;
use crate::session_pickup::{MAX_SESSION_AGE_DAYS, MAX_TITLE_CHARS, PickupList, PickupRow, PickupState, one_line};
use crate::workspace::{Workspace, WorkspaceId};

pub const NOT_OPEN_PREVIEW_LIMIT: usize = 3;
pub const THREADS_CAPTION: &str = "THREADS";

const MINUTE_MILLIS: i64 = 60_000;
const HOUR_MILLIS: i64 = 60 * MINUTE_MILLIS;
const DAY_MILLIS: i64 = 24 * HOUR_MILLIS;

#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThreadGroupKind {
    Pinned = 0,
    NeedsYou = 1,
    ReadyForReview = 2,
    Working = 3,
    Idle = 4,
    NotOpen = 5,
    Resolved = 6,
}

impl ThreadGroupKind {
    pub const ALL: [Self; 7] = [
        Self::Pinned,
        Self::NeedsYou,
        Self::ReadyForReview,
        Self::Working,
        Self::Idle,
        Self::NotOpen,
        Self::Resolved,
    ];
    const LABELS: [(&'static str, &'static str); 7] = [
        ("Pinned", "PINNED"),
        ("Needs you", "NEEDS YOU"),
        ("Ready for review", "READY FOR REVIEW"),
        ("Working", "WORKING"),
        ("Idle", "IDLE"),
        ("Not open", "NOT OPEN"),
        ("Resolved", "RESOLVED"),
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        Self::LABELS[self as usize].0
    }

    #[must_use]
    pub const fn caption(self) -> &'static str {
        Self::LABELS[self as usize].1
    }

    #[must_use]
    pub const fn from_attention(attention: Attention) -> Self {
        match attention {
            Attention::NeedsYou => Self::NeedsYou,
            Attention::Done => Self::ReadyForReview,
            Attention::Working | Attention::Background => Self::Working,
            Attention::Idle => Self::Idle,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadWorkspace {
    pub id: WorkspaceId,
    pub name: String,
    pub initials: String,
    pub color_idx: usize,
}

impl ThreadWorkspace {
    #[must_use]
    pub fn new(id: WorkspaceId, name: impl Into<String>, color_idx: usize) -> Self {
        let name = name.into();
        let initials = workspace_initials(&name);
        Self {
            id,
            name,
            initials,
            color_idx,
        }
    }

    #[must_use]
    pub fn from_workspace(ws: &Workspace) -> Self {
        Self::new(ws.id, ws.name.clone(), ws.color_idx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadWorkspaceFolder {
    pub workspace: ThreadWorkspace,
    pub cwd: PathBuf,
    pub resolved_cwd: Option<PathBuf>,
}

impl ThreadWorkspaceFolder {
    #[must_use]
    pub fn new(workspace: ThreadWorkspace, cwd: impl Into<PathBuf>, resolved_cwd: Option<PathBuf>) -> Self {
        Self {
            workspace,
            cwd: cwd.into(),
            resolved_cwd,
        }
    }

    #[must_use]
    pub fn matches_folder(&self, folder: &Path) -> bool {
        let target = lexical_folder_identity(folder);
        lexical_folder_identity(&self.cwd) == target
            || self
                .resolved_cwd
                .as_deref()
                .is_some_and(|r| lexical_folder_identity(r) == target)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadFact {
    NeedsYouCause(BlockedCause),
    ExternalNeedsYou(String),
    PullRequest(String),
    Branch(String),
    External(String),
    Age(String),
}

impl ThreadFact {
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::NeedsYouCause(cause) => cause.word(),
            Self::ExternalNeedsYou(v) | Self::PullRequest(v) | Self::Branch(v) | Self::External(v) | Self::Age(v) => {
                v.as_str()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPanelThread {
    pub panel_id: PanelId,
    pub local_id: String,
    pub session_id: Option<String>,
    pub attention: Attention,
    pub is_focused: bool,
    pub since_millis: i64,
    pub state_duration: String,
    pub last_activity_millis: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenThreadInput {
    pub kind: PanelKind,
    pub workspace: ThreadWorkspace,
    pub title: String,
    pub needs_you_cause: Option<BlockedCause>,
    pub branch: Option<String>,
    pub pull_request: Option<String>,
    pub panel: OpenPanelThread,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotOpenThread {
    pub row: PickupRow,
    pub folder_path: PathBuf,
    pub updated_at_millis: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadTarget {
    OpenPanel(OpenPanelThread),
    ExternalSession(ExternalThread),
    NotOpenSession(NotOpenThread),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRow {
    pub title: String,
    pub kind: PanelKind,
    pub kind_label: &'static str,
    pub fact: Option<ThreadFact>,
    pub workspace: Option<ThreadWorkspace>,
    pub tile_initials: String,
    pub base_group: ThreadGroupKind,
    pub mark: Option<ThreadMark>,
    pub target: ThreadTarget,
}

impl ThreadRow {
    #[must_use]
    pub const fn open_panel(&self) -> Option<&OpenPanelThread> {
        if let ThreadTarget::OpenPanel(panel) = &self.target {
            Some(panel)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn external_session(&self) -> Option<&ExternalThread> {
        if let ThreadTarget::ExternalSession(external) = &self.target {
            Some(external)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn not_open_session(&self) -> Option<&NotOpenThread> {
        if let ThreadTarget::NotOpenSession(s) = &self.target {
            Some(s)
        } else {
            None
        }
    }

    #[must_use]
    pub fn mark_key(&self) -> ThreadMarkKey {
        match &self.target {
            ThreadTarget::OpenPanel(panel) => {
                ThreadMarkKey::for_open(self.kind, &panel.local_id, panel.session_id.as_deref())
            }
            ThreadTarget::ExternalSession(external) => ThreadMarkKey::session(self.kind, &external.session_id),
            ThreadTarget::NotOpenSession(session) => ThreadMarkKey::session(self.kind, &session.row.session_id),
        }
    }
}

/// One non-empty state group in a [`ThreadList`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadGroup {
    pub kind: ThreadGroupKind,
    pub rows: Vec<ThreadRow>,
}

impl ThreadGroup {
    #[must_use]
    pub fn visible_rows(&self, not_open_expanded: bool) -> &[ThreadRow] {
        if self.kind == ThreadGroupKind::NotOpen && !not_open_expanded && self.rows.len() > NOT_OPEN_PREVIEW_LIMIT {
            &self.rows[..NOT_OPEN_PREVIEW_LIMIT]
        } else {
            &self.rows
        }
    }

    #[must_use]
    pub fn displayed_rows(&self, not_open_expanded: bool, resolved_expanded: bool) -> &[ThreadRow] {
        if self.kind == ThreadGroupKind::Resolved && !resolved_expanded {
            &[]
        } else {
            self.visible_rows(not_open_expanded)
        }
    }

    #[must_use]
    pub fn visible_count(&self, not_open_expanded: bool) -> usize {
        self.visible_rows(not_open_expanded).len()
    }

    #[must_use]
    pub fn header_count(&self, not_open_expanded: bool) -> usize {
        if self.kind == ThreadGroupKind::NotOpen {
            self.visible_count(not_open_expanded)
        } else {
            self.rows.len()
        }
    }

    #[must_use]
    pub fn more_label(&self, not_open_expanded: bool) -> Option<String> {
        if self.kind != ThreadGroupKind::NotOpen {
            return None;
        }
        let hidden = self.rows.len().saturating_sub(self.visible_count(not_open_expanded));
        (hidden > 0).then(|| format!("{hidden} more in the last {MAX_SESSION_AGE_DAYS} days"))
    }
}

/// Grouped agent threads for the sidebar Threads view and start page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadList {
    pub groups: Vec<ThreadGroup>,
    pub open_count: usize,
    pub external_count: usize,
    pub not_open_count: usize,
}

impl ThreadList {
    #[must_use]
    pub fn build<S: BuildHasher>(
        open_threads: Vec<OpenThreadInput>,
        workspace_folders: &[ThreadWorkspaceFolder],
        pickup: &PickupList,
        extra_open_sessions: &HashSet<AgentSessionKey, S>,
        now_millis: i64,
    ) -> Self {
        Self::build_with_marks(
            open_threads,
            workspace_folders,
            pickup,
            extra_open_sessions,
            &ThreadMarks::default(),
            now_millis,
        )
    }

    #[must_use]
    pub fn build_with_marks<S: BuildHasher>(
        open_threads: Vec<OpenThreadInput>,
        workspace_folders: &[ThreadWorkspaceFolder],
        pickup: &PickupList,
        extra_open_sessions: &HashSet<AgentSessionKey, S>,
        marks: &ThreadMarks,
        now_millis: i64,
    ) -> Self {
        Self::build_with_external(
            open_threads,
            &[],
            workspace_folders,
            pickup,
            extra_open_sessions,
            marks,
            now_millis,
        )
    }

    #[must_use]
    pub fn build_with_external<S: BuildHasher>(
        open_threads: Vec<OpenThreadInput>,
        external_sessions: &[ExternalClaudeSession],
        workspace_folders: &[ThreadWorkspaceFolder],
        pickup: &PickupList,
        extra_open_sessions: &HashSet<AgentSessionKey, S>,
        marks: &ThreadMarks,
        now_millis: i64,
    ) -> Self {
        let mut buckets: [Vec<ThreadRow>; 7] = std::array::from_fn(|_| Vec::new());
        let mut open_sessions: HashSet<AgentSessionKey> = extra_open_sessions.iter().cloned().collect();
        let mut open_count = 0usize;

        for mut input in open_threads {
            let Some(kind_label) = agent_short_label(input.kind) else {
                continue;
            };
            if let Some(id) = input.panel.session_id.as_deref().filter(|id| !id.is_empty()) {
                open_sessions.insert(AgentSessionKey::new(input.kind, id));
            }
            let base_group = ThreadGroupKind::from_attention(input.panel.attention);
            let mark = marks.mark_for_open(input.kind, &input.panel.local_id, input.panel.session_id.as_deref());
            let target_group = placement_group(base_group, mark);
            let fact = resolve_open_fact(&input, base_group);
            input.panel.state_duration = compact_state_duration(now_millis, input.panel.since_millis);
            let tile_initials = input.workspace.initials.clone();
            buckets[target_group as usize].push(ThreadRow {
                title: clean_title(&input.title, input.kind),
                kind: input.kind,
                kind_label,
                fact,
                workspace: Some(input.workspace),
                tile_initials,
                base_group,
                mark,
                target: ThreadTarget::OpenPanel(input.panel),
            });
            open_count += 1;
        }

        let external_rows = collect_external_rows(
            external_sessions,
            workspace_folders,
            &mut open_sessions,
            marks,
            now_millis,
        );
        let external_count = external_rows.len();
        for row in external_rows {
            let target_group = placement_group(row.base_group, row.mark);
            buckets[target_group as usize].push(row);
        }

        let not_open_rows = collect_not_open_rows(pickup, workspace_folders, &open_sessions, marks);
        let not_open_count = not_open_rows.len();
        for row in not_open_rows {
            let target_group = placement_group(row.base_group, row.mark);
            buckets[target_group as usize].push(row);
        }

        for kind in ThreadGroupKind::ALL {
            match kind {
                ThreadGroupKind::Pinned => sort_pinned_bucket(&mut buckets[kind as usize]),
                ThreadGroupKind::Resolved => sort_resolved_bucket(&mut buckets[kind as usize]),
                ThreadGroupKind::NotOpen => {}
                _ => sort_open_bucket(&mut buckets[kind as usize], kind),
            }
        }

        let groups = ThreadGroupKind::ALL
            .into_iter()
            .zip(buckets)
            .filter_map(|(kind, rows)| (!rows.is_empty()).then_some(ThreadGroup { kind, rows }))
            .collect();
        Self {
            groups,
            open_count,
            external_count,
            not_open_count,
        }
    }

    #[must_use]
    pub fn from_board<S: BuildHasher>(
        board: &Board,
        attention: &AttentionBoard,
        presets: &[PresetConfig],
        pickup: &PickupList,
        resolved_workspaces: &HashMap<WorkspaceId, (PathBuf, PathBuf), S>,
        now_millis: i64,
    ) -> Self {
        let open_threads = open_thread_inputs_from_board(board, attention, presets);
        let workspace_folders = workspace_folders_from_board(board, resolved_workspaces);
        let extra_open: HashSet<AgentSessionKey> = board
            .panels
            .iter()
            .filter_map(|panel| Panel::session_id(panel).map(|id| AgentSessionKey::new(panel.kind, id)))
            .collect();
        Self::build_with_marks(
            open_threads,
            &workspace_folders,
            pickup,
            &extra_open,
            &board.thread_marks,
            now_millis,
        )
    }

    #[must_use]
    pub fn group(&self, kind: ThreadGroupKind) -> Option<&ThreadGroup> {
        self.groups.iter().find(|group| group.kind == kind)
    }

    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.open_count
            .saturating_add(self.external_count)
            .saturating_add(self.not_open_count)
    }

    #[must_use]
    pub fn visible_count(&self, not_open_expanded: bool) -> usize {
        self.displayed_count(not_open_expanded, false)
    }

    #[must_use]
    pub fn displayed_count(&self, not_open_expanded: bool, resolved_expanded: bool) -> usize {
        self.groups
            .iter()
            .map(|g| g.displayed_rows(not_open_expanded, resolved_expanded).len())
            .sum()
    }

    #[must_use]
    pub fn not_open_more_count(&self) -> usize {
        self.group(ThreadGroupKind::NotOpen)
            .map_or(0, |g| g.rows.len().saturating_sub(g.visible_count(false)))
    }

    #[must_use]
    pub fn not_open_more_label(&self) -> Option<String> {
        self.group(ThreadGroupKind::NotOpen).and_then(|g| g.more_label(false))
    }
}

/// One or two uppercase initials for a workspace or folder tile (`H`, `L`, `DS`).
#[must_use]
pub fn workspace_initials(name: &str) -> String {
    name.split(|character: char| !character.is_alphanumeric())
        .filter_map(|word| word.chars().next())
        .take(2)
        // One character per word: some letters upper-case to more than one (ß to SS).
        .filter_map(|letter| letter.to_uppercase().next())
        .collect()
}

#[must_use]
pub fn agent_short_label(kind: PanelKind) -> Option<&'static str> {
    agent_definition(kind).map(|definition| definition.icon_label)
}

/// Clean single-line task title for an agent panel without screen scraping.
#[must_use]
pub fn agent_task_title(
    kind: PanelKind,
    panel_title: &str,
    name_is_custom: bool,
    display_title: &str,
    terminal_title: &str,
    presets: &[PresetConfig],
) -> String {
    if kind.is_agent() {
        let raw_task =
            title_name(kind, terminal_title).unwrap_or_else(|| terminal_title.trim_start_matches(is_title_symbol));
        let task = one_line(raw_task, MAX_TITLE_CHARS);
        if !task.is_empty() {
            if !name_only_labels_agent(kind, panel_title, name_is_custom, presets) && panel_title != terminal_title {
                let own = one_line(panel_title, MAX_TITLE_CHARS);
                if !own.is_empty() && own != task {
                    return clean_title(&format!("{own} \u{00B7} {task}"), kind);
                }
            }
            return task;
        }
    }
    clean_title(display_title, kind)
}

/// Formats elapsed time in state as `<1m`, `2m`, `1h`, `1d`, or empty (`<= 0`).
#[must_use]
pub fn compact_state_duration(now_millis: i64, since_millis: i64) -> String {
    if since_millis <= 0 {
        return String::new();
    }
    match now_millis.saturating_sub(since_millis).max(0) {
        ms if ms < MINUTE_MILLIS => "<1m".to_owned(),
        ms if ms < HOUR_MILLIS => format!("{}m", ms / MINUTE_MILLIS),
        ms if ms < DAY_MILLIS => format!("{}h", ms / HOUR_MILLIS),
        ms => format!("{}d", ms / DAY_MILLIS),
    }
}

/// Effective state/activity start timestamp for `panel`, falling back to its
/// last output or launch timestamp when `attention_since_millis <= 0`.
#[must_use]
pub fn panel_since_millis(panel: &Panel, attention_since_millis: i64) -> i64 {
    if attention_since_millis > 0 {
        attention_since_millis
    } else {
        panel.last_output_at_millis().unwrap_or(panel.launched_at_millis)
    }
}

/// Most recent activity timestamp for `panel`, shared between the Threads view
/// and sidebar workspace sorting.
#[must_use]
pub fn panel_last_activity_millis(panel: &Panel, since_millis: i64) -> i64 {
    panel
        .last_output_at_millis()
        .unwrap_or(0)
        .max(since_millis)
        .max(panel.launched_at_millis)
}

#[must_use]
pub fn open_thread_inputs_from_board(
    board: &Board,
    attention: &AttentionBoard,
    presets: &[PresetConfig],
) -> Vec<OpenThreadInput> {
    let workspaces: HashMap<WorkspaceId, ThreadWorkspace> = board
        .workspaces
        .iter()
        .map(|ws| (ws.id, ThreadWorkspace::from_workspace(ws)))
        .collect();
    board
        .panels
        .iter()
        .filter(|p| p.visible && !p.transient && p.kind.is_agent())
        .filter_map(|p| {
            let workspace = workspaces.get(&p.workspace_id)?.clone();
            let exited = p.child_exited();
            let attn = if exited {
                Attention::Idle
            } else {
                attention.state(&p.local_id)
            };
            let since_millis = panel_since_millis(p, attention.since_millis(&p.local_id));
            let title = agent_task_title(
                p.kind,
                &p.title,
                p.name_is_custom(),
                &p.display_title(),
                &p.terminal_title,
                presets,
            );
            Some(OpenThreadInput {
                kind: p.kind,
                workspace,
                title,
                needs_you_cause: (!exited).then(|| attention.needs_you_cause(&p.local_id)).flatten(),
                branch: None,
                pull_request: None,
                panel: OpenPanelThread {
                    panel_id: p.id,
                    local_id: p.local_id.clone(),
                    session_id: p.session_id().map(str::to_owned),
                    attention: attn,
                    is_focused: board.focused == Some(p.id),
                    since_millis,
                    state_duration: String::new(),
                    last_activity_millis: panel_last_activity_millis(p, since_millis),
                },
            })
        })
        .collect()
}

#[must_use]
pub fn workspace_folders_from_board<S: BuildHasher>(
    board: &Board,
    resolved_workspaces: &HashMap<WorkspaceId, (PathBuf, PathBuf), S>,
) -> Vec<ThreadWorkspaceFolder> {
    board
        .workspaces
        .iter()
        .filter_map(|ws| {
            let cwd = ws.cwd.clone()?;
            let resolved = resolved_workspaces
                .get(&ws.id)
                .and_then(|(raw, target)| (*raw == cwd).then(|| target.clone()));
            let ws_meta = ThreadWorkspace::from_workspace(ws);
            Some(ThreadWorkspaceFolder::new(ws_meta, cwd, resolved))
        })
        .collect()
}

fn is_title_symbol(character: char) -> bool {
    character.is_whitespace() || ('\u{2190}'..='\u{2BFF}').contains(&character)
}

fn name_only_labels_agent(kind: PanelKind, name: &str, name_is_custom: bool, presets: &[PresetConfig]) -> bool {
    !name_is_custom
        || agent_definition(kind).is_some_and(|agent| name.eq_ignore_ascii_case(agent.display_name))
        || presets
            .iter()
            .any(|preset| preset.kind == kind && preset.name.eq_ignore_ascii_case(name))
}

fn clean_title(raw: &str, kind: PanelKind) -> String {
    clean_optional_fact(Some(raw)).unwrap_or_else(|| kind.display_name().to_owned())
}

fn clean_optional_fact(raw: Option<&str>) -> Option<String> {
    raw.map(|s| one_line(s, MAX_TITLE_CHARS)).filter(|s| !s.is_empty())
}

const fn placement_group(base: ThreadGroupKind, mark: Option<ThreadMark>) -> ThreadGroupKind {
    match mark {
        Some(ThreadMark::Pinned) => ThreadGroupKind::Pinned,
        Some(ThreadMark::Resolved) => ThreadGroupKind::Resolved,
        None => base,
    }
}

fn resolve_open_fact(input: &OpenThreadInput, group: ThreadGroupKind) -> Option<ThreadFact> {
    match group {
        ThreadGroupKind::NeedsYou => input.needs_you_cause.map(ThreadFact::NeedsYouCause),
        ThreadGroupKind::ReadyForReview => clean_optional_fact(input.pull_request.as_deref())
            .map(ThreadFact::PullRequest)
            .or_else(|| clean_optional_fact(input.branch.as_deref()).map(ThreadFact::Branch)),
        ThreadGroupKind::Working | ThreadGroupKind::Idle => {
            clean_optional_fact(input.branch.as_deref()).map(ThreadFact::Branch)
        }
        ThreadGroupKind::Pinned | ThreadGroupKind::NotOpen | ThreadGroupKind::Resolved => None,
    }
}

fn sort_open_bucket(rows: &mut [ThreadRow], group: ThreadGroupKind) {
    if matches!(group, ThreadGroupKind::NeedsYou | ThreadGroupKind::ReadyForReview) {
        rows.sort_by(|l, r| live_urgency_key(l).cmp(&live_urgency_key(r)));
    } else {
        rows.sort_by(|l, r| live_recency_key(l).cmp(&live_recency_key(r)));
    }
}

fn sort_pinned_bucket(rows: &mut [ThreadRow]) {
    rows.sort_by(|left, right| {
        left.base_group
            .cmp(&right.base_group)
            .then_with(|| compare_within_base_group(left, right))
    });
}

fn sort_resolved_bucket(rows: &mut [ThreadRow]) {
    rows.sort_by(compare_by_recent_activity);
}

fn compare_within_base_group(left: &ThreadRow, right: &ThreadRow) -> std::cmp::Ordering {
    if matches!(
        left.base_group,
        ThreadGroupKind::NeedsYou | ThreadGroupKind::ReadyForReview
    ) {
        live_urgency_key(left).cmp(&live_urgency_key(right))
    } else {
        compare_by_recent_activity(left, right)
    }
}

fn live_urgency_key(row: &ThreadRow) -> (i64, u8, u64, &str) {
    match &row.target {
        ThreadTarget::OpenPanel(p) => (p.since_millis, 0, p.panel_id.0, p.local_id.as_str()),
        ThreadTarget::ExternalSession(e) => (
            if e.since_millis > 0 {
                e.since_millis
            } else {
                i64::MAX - 1
            },
            1,
            u64::from(e.pid),
            e.session_id.as_str(),
        ),
        ThreadTarget::NotOpenSession(s) => (i64::MAX, 2, 0, s.row.session_id.as_str()),
    }
}

fn live_recency_key(row: &ThreadRow) -> (Reverse<i64>, Reverse<i64>, (u8, u64, &str)) {
    match &row.target {
        ThreadTarget::OpenPanel(p) => (
            Reverse(p.last_activity_millis),
            Reverse(p.since_millis),
            row_tie_key(row),
        ),
        ThreadTarget::ExternalSession(e) => (
            Reverse(e.last_activity_millis),
            Reverse(e.since_millis),
            row_tie_key(row),
        ),
        ThreadTarget::NotOpenSession(s) => (
            Reverse(s.updated_at_millis.unwrap_or(i64::MIN)),
            Reverse(i64::MIN),
            row_tie_key(row),
        ),
    }
}

fn compare_by_recent_activity(left: &ThreadRow, right: &ThreadRow) -> std::cmp::Ordering {
    match (row_activity_millis(left), row_activity_millis(right)) {
        (Some(l), Some(r)) => r.cmp(&l).then_with(|| row_tie_key(left).cmp(&row_tie_key(right))),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => row_tie_key(left).cmp(&row_tie_key(right)),
    }
}

fn row_activity_millis(row: &ThreadRow) -> Option<i64> {
    match &row.target {
        ThreadTarget::OpenPanel(panel) => Some(panel.last_activity_millis),
        ThreadTarget::ExternalSession(external) => Some(external.last_activity_millis),
        ThreadTarget::NotOpenSession(session) => session.updated_at_millis,
    }
}

fn row_tie_key(row: &ThreadRow) -> (u8, u64, &str) {
    match &row.target {
        ThreadTarget::OpenPanel(panel) => (0, panel.panel_id.0, panel.local_id.as_str()),
        ThreadTarget::ExternalSession(external) => (1, u64::from(external.pid), external.session_id.as_str()),
        ThreadTarget::NotOpenSession(session) => (2, 0, session.row.session_id.as_str()),
    }
}

fn collect_not_open_rows(
    pickup: &PickupList,
    workspace_folders: &[ThreadWorkspaceFolder],
    open_sessions: &HashSet<AgentSessionKey>,
    marks: &ThreadMarks,
) -> Vec<ThreadRow> {
    let mut seen: HashSet<AgentSessionKey> = HashSet::new();
    let mut staged: Vec<(Option<i64>, usize, ThreadRow)> = Vec::new();
    let mut ordinal = 0usize;

    for folder in pickup.folders() {
        let matched = workspace_folders
            .iter()
            .find(|c| c.matches_folder(&folder.path))
            .map(|c| c.workspace.clone());
        let fallback_initials = workspace_initials(&folder.name);

        for row in &folder.rows {
            if row.state != PickupState::Ready {
                continue;
            }
            let key = row.key();
            if open_sessions.contains(&key) || !seen.insert(key) {
                continue;
            }
            let Some(kind_label) = agent_short_label(row.kind) else {
                continue;
            };
            let updated_at_millis = pickup.updated_at_millis(row.kind, &row.session_id);
            let tile_initials = matched
                .as_ref()
                .map_or_else(|| fallback_initials.clone(), |ws| ws.initials.clone());
            let age = one_line(&row.last_active, MAX_TITLE_CHARS);
            let mark = marks.mark_for_session(row.kind, &row.session_id);
            staged.push((
                updated_at_millis,
                ordinal,
                ThreadRow {
                    title: clean_title(&row.title, row.kind),
                    kind: row.kind,
                    kind_label,
                    fact: (!age.is_empty()).then_some(ThreadFact::Age(age)),
                    workspace: matched.clone(),
                    tile_initials,
                    base_group: ThreadGroupKind::NotOpen,
                    mark,
                    target: ThreadTarget::NotOpenSession(NotOpenThread {
                        row: row.clone(),
                        folder_path: folder.path.clone(),
                        updated_at_millis,
                    }),
                },
            ));
            ordinal += 1;
        }
    }

    staged.sort_by(|(l_ts, l_ord, l_row), (r_ts, r_ord, r_row)| match (l_ts, r_ts) {
        (Some(l), Some(r)) => r
            .cmp(l)
            .then_with(|| not_open_tie(l_row).cmp(&not_open_tie(r_row)))
            .then_with(|| l_ord.cmp(r_ord)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => l_ord.cmp(r_ord),
    });
    staged.into_iter().map(|(_, _, row)| row).collect()
}

fn not_open_tie(r: &ThreadRow) -> Option<(&Path, &'static str, &str)> {
    r.not_open_session()
        .map(|s| (&*s.folder_path, s.row.kind.display_name(), &*s.row.session_id))
}
