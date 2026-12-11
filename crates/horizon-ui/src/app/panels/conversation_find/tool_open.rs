//! Temporary tool-run expansion (`find_open`) and user click dismissal state
//! for [`super::ConversationFindState`].

use horizon_conversation::BlockId;
use horizon_core::{FindCounts, FindRole};

use crate::conversation_view::ConversationAction;
use crate::conversation_view::find::{FindMatchTarget, FindScope};

/// Tracks which tool run block is temporarily held open by find navigation and
/// whether the user dismissed it by clicking its header row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FindToolOpenState {
    find_open: Option<BlockId>,
    dismissed_target: Option<FindMatchTarget>,
}

impl FindToolOpenState {
    #[must_use]
    pub(super) const fn find_open(self) -> Option<BlockId> {
        self.find_open
    }

    pub(super) fn clear(&mut self) {
        self.find_open = None;
        self.dismissed_target = None;
    }

    pub(super) fn clear_dismissal(&mut self) {
        self.dismissed_target = None;
    }

    /// Recompute `find_open` from the current bar state, scope, counts, and
    /// active match target. Returns `true` when `find_open` changed.
    pub(super) fn sync(
        &mut self,
        open: bool,
        query_empty: bool,
        scope: FindScope,
        counts: Option<&FindCounts>,
        current: Option<FindMatchTarget>,
    ) -> bool {
        let next = if !open || query_empty || !scope.matches_role(FindRole::Tool) {
            self.dismissed_target = None;
            None
        } else if let Some(target) = current {
            if self.dismissed_target.is_some_and(|dismissed| dismissed != target) {
                self.dismissed_target = None;
            }
            let tool_idx = FindRole::Tool.index();
            let is_tool_run = counts.is_some_and(|c| {
                c.blocks
                    .iter()
                    .any(|hit| hit.block_id == target.block_id && hit.by_role[tool_idx] > 0)
            });
            if is_tool_run && self.dismissed_target != Some(target) {
                Some(target.block_id)
            } else {
                None
            }
        } else {
            self.dismissed_target = None;
            None
        };
        let changed = self.find_open != next;
        self.find_open = next;
        changed
    }

    /// Dismiss `find_open` when the user clicks the header row of the tool run
    /// that find is currently holding open. Returns `true` if dismissed.
    pub(super) fn handle_actions(&mut self, actions: &[ConversationAction], current: Option<FindMatchTarget>) -> bool {
        let Some(open_block) = self.find_open else {
            return false;
        };
        let dismissed = actions.iter().any(|action| {
            matches!(
                action,
                ConversationAction::ToolRunToggled {
                    block_id,
                    expanded: false,
                } if *block_id == open_block
            )
        });
        if dismissed {
            self.dismissed_target = current;
            self.find_open = None;
        }
        dismissed
    }
}
