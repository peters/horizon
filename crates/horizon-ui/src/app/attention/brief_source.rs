//! The source of the brief of a panel: the local attention state, or the
//! synced brief of the home panel that an away panel mirrors.

use horizon_core::PanelId;
use horizon_core::agent_work::AgentBrief;

use super::AttentionState;
use crate::app::HorizonApp;
use crate::app::sync::SyncController;

/// Where the brief of a panel comes from.
#[derive(Clone, Copy)]
pub(in crate::app) enum MirroredBrief<'a> {
    /// The panel is not a mirror: the local attention state holds its brief.
    Local,
    /// The panel mirrors a home panel: the synced brief wins, also when it is empty.
    Synced(Option<&'a AgentBrief>),
}

impl<'a> MirroredBrief<'a> {
    pub(in crate::app) fn synced(brief: &'a AgentBrief) -> Self {
        Self::Synced((!brief.is_empty()).then_some(brief))
    }
}

impl HorizonApp {
    /// Cached in-memory agent brief looked up from disjoint sync and attention
    /// references so panel-body render closures can borrow it without borrowing
    /// `self.board`.
    pub(in crate::app) fn panel_brief_by_parts<'a>(
        sync: &'a SyncController,
        attention: &'a AttentionState,
        panel_id: PanelId,
        local_id: &str,
    ) -> Option<&'a AgentBrief> {
        let remote_brief = sync
            .remote_state(panel_id)
            .map_or(MirroredBrief::Local, |remote| MirroredBrief::synced(&remote.brief));
        Self::panel_brief_from_remote(remote_brief, attention, local_id)
    }

    /// Brief of a panel from its already split parts.
    pub(in crate::app) fn panel_brief_from_remote<'a>(
        remote_brief: MirroredBrief<'a>,
        attention: &'a AttentionState,
        local_id: &str,
    ) -> Option<&'a AgentBrief> {
        match remote_brief {
            MirroredBrief::Synced(brief) => brief,
            MirroredBrief::Local => attention.brief(local_id).filter(|brief| !brief.is_empty()),
        }
    }

    /// Cached in-memory agent brief for `panel`, using synced values for a
    /// mirrored panel on an away device.
    pub(in crate::app) fn panel_brief(&self, panel: &horizon_core::Panel) -> Option<&AgentBrief> {
        Self::panel_brief_by_parts(&self.sync, &self.attention, panel.id, &panel.local_id)
    }
}
