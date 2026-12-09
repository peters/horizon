//! Activity-based grouping and sorting for the sidebar Workspaces view.
//!
//! Workspaces with an agent in `NeedsYou` come first (oldest wait first),
//! followed by time groups (`Active now`, `Earlier today`, `This week`, `Older`)
//! ordered newest activity first. Rows showing `<1m` keep board order.
//! Workspaces inactive for 8 days or more belong
//! to `Older`, which starts folded in the sidebar.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::folder_id::lexical_folder_identity;
use crate::panel::{Panel, PanelKind};
use crate::session_pickup::{PickupList, PickupState};
use crate::workspace::WorkspaceId;

/// Sort mode for the sidebar Workspaces view.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SidebarWorkspaceOrder {
    #[default]
    ByLastActivity,
    Manual,
}

const MINUTE_MILLIS: i64 = 60_000;
/// Activity window for the `Active now` group (under 1 hour).
pub const ACTIVE_NOW_WINDOW_MILLIS: i64 = 60 * MINUTE_MILLIS;
/// Activity window for the `Earlier today` group (1 hour to under 24 hours).
pub const EARLIER_TODAY_WINDOW_MILLIS: i64 = 24 * ACTIVE_NOW_WINDOW_MILLIS;
/// Threshold in days after which an inactive workspace moves into `Older`.
pub const OLDER_THRESHOLD_DAYS: i64 = 8;
/// Activity threshold for the `Older` group (8 days or more without activity).
pub const OLDER_THRESHOLD_MILLIS: i64 = OLDER_THRESHOLD_DAYS * EARLIER_TODAY_WINDOW_MILLIS;

/// Sidebar group for a workspace sorted by last activity.
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceActivityGroup {
    NeedsYou = 0,
    ActiveNow = 1,
    EarlierToday = 2,
    ThisWeek = 3,
    Older = 4,
}

impl WorkspaceActivityGroup {
    pub const ALL: [Self; 5] = [
        Self::NeedsYou,
        Self::ActiveNow,
        Self::EarlierToday,
        Self::ThisWeek,
        Self::Older,
    ];

    const CAPTIONS: [&'static str; 5] = ["NEEDS YOU", "ACTIVE NOW", "EARLIER TODAY", "THIS WEEK", "OLDER"];

    #[must_use]
    pub const fn caption(self) -> &'static str {
        Self::CAPTIONS[self as usize]
    }

    #[must_use]
    pub const fn is_folded_by_default(self) -> bool {
        matches!(self, Self::Older)
    }
}

/// Activity summary for one workspace fed into [`group_workspaces_by_activity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceActivityInput {
    pub workspace_id: WorkspaceId,
    /// Stable tie-break preserving the board's manual order.
    pub board_index: usize,
    /// Number of agents in `NeedsYou` within this workspace.
    pub needs_you_count: usize,
    /// Earliest positive `since_millis` among `NeedsYou` agents in this workspace.
    pub oldest_needs_you_since_millis: Option<i64>,
    /// Most recent activity timestamp in Unix milliseconds (`0` when unknown).
    pub last_activity_millis: i64,
}

impl WorkspaceActivityInput {
    fn activity_sort_key(&self, now_millis: i64) -> (Reverse<i64>, usize) {
        let timestamp = self.last_activity_millis;
        // All rows marked `<1m` share the newest rank while their terminals write.
        let rank = if timestamp > 0 && now_millis.saturating_sub(timestamp) < MINUTE_MILLIS {
            i64::MAX
        } else {
            timestamp
        };
        (Reverse(rank), self.board_index)
    }
}

/// One non-empty group of ordered workspaces in the `By last activity` view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceActivityBucket {
    pub group: WorkspaceActivityGroup,
    pub workspaces: Vec<WorkspaceId>,
}

/// Classifies one workspace into its activity group at `now_millis`.
#[must_use]
pub fn classify_workspace_group(needs_you: bool, last_activity_millis: i64, now_millis: i64) -> WorkspaceActivityGroup {
    if needs_you {
        return WorkspaceActivityGroup::NeedsYou;
    }
    if last_activity_millis <= 0 {
        return WorkspaceActivityGroup::ActiveNow;
    }
    let age = now_millis.saturating_sub(last_activity_millis).max(0);
    if age < ACTIVE_NOW_WINDOW_MILLIS {
        WorkspaceActivityGroup::ActiveNow
    } else if age < EARLIER_TODAY_WINDOW_MILLIS {
        WorkspaceActivityGroup::EarlierToday
    } else if age < OLDER_THRESHOLD_MILLIS {
        WorkspaceActivityGroup::ThisWeek
    } else {
        WorkspaceActivityGroup::Older
    }
}

/// Groups and sorts workspaces by attention and last activity, omitting empty
/// groups.
#[must_use]
pub fn group_workspaces_by_activity(
    inputs: &[WorkspaceActivityInput],
    now_millis: i64,
) -> Vec<WorkspaceActivityBucket> {
    let mut staged: [Vec<WorkspaceActivityInput>; 5] = Default::default();
    for &input in inputs {
        let group = classify_workspace_group(input.needs_you_count > 0, input.last_activity_millis, now_millis);
        staged[group as usize].push(input);
    }

    let mut buckets = Vec::new();
    for group in WorkspaceActivityGroup::ALL {
        let items = &mut staged[group as usize];
        if items.is_empty() {
            continue;
        }
        if group == WorkspaceActivityGroup::NeedsYou {
            items.sort_by_key(|item| {
                let wait_since = item
                    .oldest_needs_you_since_millis
                    .filter(|&ms| ms > 0)
                    .unwrap_or(i64::MAX);
                (wait_since, item.activity_sort_key(now_millis))
            });
        } else {
            items.sort_by_key(|item| item.activity_sort_key(now_millis));
        }
        buckets.push(WorkspaceActivityBucket {
            group,
            workspaces: items.iter().map(|item| item.workspace_id).collect(),
        });
    }
    buckets
}

/// A workspace matched by its working directory (and optional resolved symlink target).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFolder {
    pub workspace_id: WorkspaceId,
    pub cwd: PathBuf,
    pub resolved_cwd: Option<PathBuf>,
}

impl WorkspaceFolder {
    #[must_use]
    pub fn new(workspace_id: WorkspaceId, cwd: impl Into<PathBuf>, resolved_cwd: Option<PathBuf>) -> Self {
        Self {
            workspace_id,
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

/// Collects workspaces on `board` that have a configured working directory.
#[must_use]
pub fn workspace_folders_from_board<S: BuildHasher>(
    board: &Board,
    resolved_workspaces: &HashMap<WorkspaceId, (PathBuf, PathBuf), S>,
) -> Vec<WorkspaceFolder> {
    board
        .workspaces
        .iter()
        .filter_map(|ws| {
            let cwd = ws.cwd.clone()?;
            let resolved = resolved_workspaces
                .get(&ws.id)
                .and_then(|(raw, target)| (*raw == cwd).then(|| target.clone()));
            Some(WorkspaceFolder::new(ws.id, cwd, resolved))
        })
        .collect()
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

/// Most recent activity timestamp for `panel`, used for sidebar workspace sorting.
#[must_use]
pub fn panel_last_activity_millis(panel: &Panel, since_millis: i64) -> i64 {
    panel
        .last_output_at_millis()
        .unwrap_or(0)
        .max(since_millis)
        .max(panel.launched_at_millis)
}

/// Activity timestamp that `panel` adds to its workspace row, or `0` when the
/// panel does not count: only agent, shell, command and SSH panels, and panels
/// that wrote output, move a workspace in the `By last activity` order.
#[must_use]
pub fn workspace_panel_activity_millis(panel: &Panel, attention_since_millis: i64) -> i64 {
    let counts = panel.kind.is_agent()
        || matches!(panel.kind, PanelKind::Shell | PanelKind::Command | PanelKind::Ssh)
        || panel.last_output_at_millis().is_some();
    if counts {
        panel_last_activity_millis(panel, panel_since_millis(panel, attention_since_millis))
    } else {
        0
    }
}

/// Activity timestamp that a home publishes for a panel: `activity_millis`
/// rounded up to a full minute, or `0` when unknown.
///
/// A panel that keeps writing then changes its published value one time each
/// minute, and stays in the newest rank on an away device between publications.
#[must_use]
pub fn published_panel_activity_ms(activity_millis: i64) -> u64 {
    let Ok(activity) = u64::try_from(activity_millis) else {
        return 0;
    };
    let minute = MINUTE_MILLIS.unsigned_abs();
    activity.div_ceil(minute).saturating_mul(minute)
}

/// Formats the short relative activity age shown on a workspace row (`<1m`,
/// `3m`, `2h`, `5d`, or empty when `last_activity_millis <= 0`).
#[must_use]
pub fn format_workspace_relative_time(now_millis: i64, last_activity_millis: i64) -> String {
    if last_activity_millis <= 0 {
        return String::new();
    }
    match now_millis.saturating_sub(last_activity_millis).max(0) {
        ms if ms < MINUTE_MILLIS => "<1m".to_owned(),
        ms if ms < ACTIVE_NOW_WINDOW_MILLIS => format!("{}m", ms / MINUTE_MILLIS),
        ms if ms < EARLIER_TODAY_WINDOW_MILLIS => format!("{}h", ms / ACTIVE_NOW_WINDOW_MILLIS),
        ms => format!("{}d", ms / EARLIER_TODAY_WINDOW_MILLIS),
    }
}

/// Collects the most recent activity timestamp per workspace from closed
/// session-pickup transcripts matched by workspace folder.
#[must_use]
pub fn folder_activity_by_workspace(
    pickup: &PickupList,
    workspace_folders: &[WorkspaceFolder],
) -> HashMap<WorkspaceId, i64> {
    let mut by_workspace: HashMap<WorkspaceId, i64> = HashMap::new();
    if workspace_folders.is_empty() {
        return by_workspace;
    }

    for folder in pickup.folders() {
        let mut max_ts = 0_i64;
        for row in &folder.rows {
            if row.state != PickupState::Ready {
                continue;
            }
            if let Some(ts) = pickup.updated_at_millis(row.kind, &row.session_id) {
                max_ts = max_ts.max(ts);
            }
        }
        if max_ts <= 0 {
            continue;
        }
        for candidate in workspace_folders {
            if candidate.matches_folder(&folder.path) {
                by_workspace
                    .entry(candidate.workspace_id)
                    .and_modify(|cur| *cur = (*cur).max(max_ts))
                    .or_insert(max_ts);
            }
        }
    }

    by_workspace
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIVE_NOW_WINDOW_MILLIS, EARLIER_TODAY_WINDOW_MILLIS, MINUTE_MILLIS, OLDER_THRESHOLD_MILLIS,
        WorkspaceActivityGroup, WorkspaceActivityInput, classify_workspace_group, format_workspace_relative_time,
        group_workspaces_by_activity, published_panel_activity_ms, workspace_panel_activity_millis,
    };
    use crate::browser::BrowserPanelState;
    use crate::panel::{Panel, PanelContent, PanelId, PanelKind};
    use crate::workspace::WorkspaceId;

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = ACTIVE_NOW_WINDOW_MILLIS;
    const DAY: i64 = EARLIER_TODAY_WINDOW_MILLIS;

    fn input(id: u64, board_index: usize, last_activity_millis: i64) -> WorkspaceActivityInput {
        WorkspaceActivityInput {
            workspace_id: WorkspaceId(id),
            board_index,
            needs_you_count: 0,
            oldest_needs_you_since_millis: None,
            last_activity_millis,
        }
    }

    #[test]
    fn classifies_time_buckets_and_exact_eight_day_older_boundary() {
        assert_eq!(
            classify_workspace_group(true, NOW - 10 * DAY, NOW),
            WorkspaceActivityGroup::NeedsYou
        );
        assert_eq!(
            classify_workspace_group(false, NOW - 59 * MINUTE_MILLIS, NOW),
            WorkspaceActivityGroup::ActiveNow
        );
        assert_eq!(
            classify_workspace_group(false, NOW - HOUR, NOW),
            WorkspaceActivityGroup::EarlierToday
        );
        assert_eq!(
            classify_workspace_group(false, NOW - DAY + 1, NOW),
            WorkspaceActivityGroup::EarlierToday
        );
        assert_eq!(
            classify_workspace_group(false, NOW - DAY, NOW),
            WorkspaceActivityGroup::ThisWeek
        );
        assert_eq!(
            classify_workspace_group(false, NOW - OLDER_THRESHOLD_MILLIS + 1, NOW),
            WorkspaceActivityGroup::ThisWeek
        );
        assert_eq!(
            classify_workspace_group(false, NOW - OLDER_THRESHOLD_MILLIS, NOW),
            WorkspaceActivityGroup::Older
        );
        assert_eq!(
            classify_workspace_group(false, NOW - 12 * DAY, NOW),
            WorkspaceActivityGroup::Older
        );
        assert_eq!(
            classify_workspace_group(false, 0, NOW),
            WorkspaceActivityGroup::ActiveNow
        );
    }

    #[test]
    fn groups_needs_you_oldest_wait_first_and_time_groups_newest_first() {
        let inputs = vec![
            input(1, 0, NOW - 10 * DAY),
            input(2, 1, NOW - 2 * DAY),
            input(3, 2, NOW - 3 * HOUR),
            input(4, 3, NOW - 20 * MINUTE_MILLIS),
            input(5, 4, NOW - 2 * MINUTE_MILLIS),
            WorkspaceActivityInput {
                workspace_id: WorkspaceId(6),
                board_index: 5,
                needs_you_count: 1,
                oldest_needs_you_since_millis: Some(NOW - 5 * MINUTE_MILLIS),
                last_activity_millis: NOW - 5 * MINUTE_MILLIS,
            },
            WorkspaceActivityInput {
                workspace_id: WorkspaceId(7),
                board_index: 6,
                needs_you_count: 1,
                oldest_needs_you_since_millis: Some(NOW - 30 * MINUTE_MILLIS),
                last_activity_millis: NOW - 30 * MINUTE_MILLIS,
            },
            input(8, 7, NOW - 8 * DAY),
            input(9, 8, NOW - 5 * HOUR),
        ];

        let buckets = group_workspaces_by_activity(&inputs, NOW);
        let summary: Vec<(WorkspaceActivityGroup, Vec<u64>)> = buckets
            .into_iter()
            .map(|b| (b.group, b.workspaces.into_iter().map(|id| id.0).collect()))
            .collect();

        assert_eq!(
            summary,
            vec![
                (WorkspaceActivityGroup::NeedsYou, vec![7, 6]),
                (WorkspaceActivityGroup::ActiveNow, vec![5, 4]),
                (WorkspaceActivityGroup::EarlierToday, vec![3, 9]),
                (WorkspaceActivityGroup::ThisWeek, vec![2]),
                (WorkspaceActivityGroup::Older, vec![8, 1]),
            ]
        );
    }

    #[test]
    fn alternating_output_keeps_fresh_rows_in_board_order_across_a_clock_minute() {
        for needs_you_count in [0, 1] {
            let mut rows = [input(3, 2, NOW - 3), input(1, 0, NOW - 2), input(2, 1, NOW - 1)];
            for row in &mut rows {
                row.needs_you_count = needs_you_count;
                row.oldest_needs_you_since_millis = (needs_you_count > 0).then_some(NOW - HOUR);
            }
            for (index, time) in [(0, NOW - 1), (2, NOW), (1, NOW + 250), (2, NOW + 500)] {
                rows[index].last_activity_millis = time;
                let groups = group_workspaces_by_activity(&rows, time);
                assert_eq!(groups[0].workspaces, [WorkspaceId(1), WorkspaceId(2), WorkspaceId(3)]);
            }
        }
    }

    #[test]
    fn fresh_rows_sort_ahead_of_rows_at_the_one_minute_boundary() {
        let rows = [
            input(1, 0, NOW - MINUTE_MILLIS - 1),
            input(2, 1, NOW - MINUTE_MILLIS),
            input(3, 2, NOW - MINUTE_MILLIS + 1),
            input(4, 3, NOW),
        ];
        let groups = group_workspaces_by_activity(&rows, NOW);
        assert_eq!(
            groups[0].workspaces,
            [WorkspaceId(3), WorkspaceId(4), WorkspaceId(2), WorkspaceId(1)]
        );
    }

    #[test]
    fn omits_empty_groups_and_keeps_untimestamped_workspaces_in_board_order() {
        let inputs = vec![input(10, 0, 0), input(11, 1, NOW - 3 * MINUTE_MILLIS), input(12, 2, 0)];
        let buckets = group_workspaces_by_activity(&inputs, NOW);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].group, WorkspaceActivityGroup::ActiveNow);
        assert_eq!(
            buckets[0].workspaces,
            vec![WorkspaceId(11), WorkspaceId(10), WorkspaceId(12)]
        );
    }

    #[test]
    fn older_is_the_only_group_folded_by_default() {
        for group in WorkspaceActivityGroup::ALL {
            assert_eq!(group.is_folded_by_default(), group == WorkspaceActivityGroup::Older);
        }
    }

    #[test]
    fn formats_short_relative_time_reusing_compact_duration() {
        assert_eq!(format_workspace_relative_time(NOW, 0), "");
        assert_eq!(format_workspace_relative_time(NOW, NOW - 20_000), "<1m");
        assert_eq!(format_workspace_relative_time(NOW, NOW - 3 * MINUTE_MILLIS), "3m");
        assert_eq!(format_workspace_relative_time(NOW, NOW - 2 * HOUR), "2h");
        assert_eq!(format_workspace_relative_time(NOW, NOW - 5 * DAY), "5d");
    }

    #[test]
    fn published_panel_activity_rounds_up_to_a_full_minute_and_keeps_unknown_at_zero() {
        let minute = u64::try_from(MINUTE_MILLIS).expect("minute");
        let base = u64::try_from(NOW).expect("now");
        assert_eq!(base % minute, 0, "NOW is a full minute");

        assert_eq!(published_panel_activity_ms(0), 0);
        assert_eq!(published_panel_activity_ms(-5), 0);
        assert_eq!(published_panel_activity_ms(NOW), base);
        assert_eq!(published_panel_activity_ms(NOW + 1), base + minute);
        assert_eq!(published_panel_activity_ms(NOW + MINUTE_MILLIS - 1), base + minute);
        assert_eq!(published_panel_activity_ms(i64::MAX) % minute, 0);

        // Output all through one minute gives one published value, so the home does not republish.
        let first = published_panel_activity_ms(NOW + 2_000);
        assert!((3..60).all(|second| published_panel_activity_ms(NOW + second * 1_000) == first));
        // The published value is never older than the activity, and less than one minute newer.
        let activity = NOW + 12_345;
        let published = i64::try_from(published_panel_activity_ms(activity)).expect("published");
        assert!((0..MINUTE_MILLIS).contains(&(published - activity)));
    }

    #[test]
    fn workspace_panel_activity_counts_terminal_kinds_and_ignores_quiet_other_panels() {
        let panel_of = |kind, launched_at_millis| {
            let mut panel = Panel::from_content(
                PanelId(7),
                WorkspaceId(1),
                kind,
                PanelContent::Browser(Box::new(BrowserPanelState::inert())),
            );
            panel.launched_at_millis = launched_at_millis;
            panel
        };

        let launched = NOW - HOUR;
        for kind in [PanelKind::Shell, PanelKind::Command, PanelKind::Ssh, PanelKind::Claude] {
            let panel = panel_of(kind, launched);
            assert_eq!(workspace_panel_activity_millis(&panel, 0), launched, "{kind:?}");
            assert_eq!(workspace_panel_activity_millis(&panel, NOW), NOW, "{kind:?}");
        }
        for kind in [PanelKind::Browser, PanelKind::Device] {
            let panel = panel_of(kind, launched);
            assert_eq!(workspace_panel_activity_millis(&panel, NOW), 0, "{kind:?}");
        }
    }
}
