use std::collections::HashSet;

use horizon_sync_protocol::{
    Attention as SyncAttention, BoardSummary as SyncBoardSummary, InputOutcome as SyncInputOutcome, MAX_ID_BYTES,
    PanelKind as SyncPanelKind, PanelRef as SyncPanelRef, WorkspaceLayoutPreset as SyncWorkspaceLayoutPreset,
};

use super::identity::slug_id;
use crate::agent_work::BlockedCause;
use crate::agents::CODEX_INLINE_SCREEN_ARG;
use crate::attention::Attention;
use crate::board::WorkspaceLayout;
use crate::config::Config;
use crate::panel::PanelKind;
use crate::panel::conversation::permission_decision::PERMISSION_DENY_KEY;
use crate::sync::{SyncActivePrompt, SyncInputRecord};

pub const SYNC_PROMPT_LABEL_PERMISSION: &str = "Approve agent action?";
pub const SYNC_PROMPT_LABEL_QUESTION: &str = "Agent is waiting for your reply";
pub const SYNC_PROMPT_LABEL_INPUT: &str = "Agent needs your input";

const KINDS: [(PanelKind, SyncPanelKind); 12] = [
    (PanelKind::Shell, SyncPanelKind::Shell),
    (PanelKind::Ssh, SyncPanelKind::Ssh),
    (PanelKind::Codex, SyncPanelKind::Codex),
    (PanelKind::Claude, SyncPanelKind::Claude),
    (PanelKind::OpenCode, SyncPanelKind::OpenCode),
    (PanelKind::Agy, SyncPanelKind::Agy),
    (PanelKind::KiloCode, SyncPanelKind::KiloCode),
    (PanelKind::Pi, SyncPanelKind::Pi),
    (PanelKind::Grok, SyncPanelKind::Grok),
    (PanelKind::Command, SyncPanelKind::Command),
    (PanelKind::Browser, SyncPanelKind::Browser),
    (PanelKind::Device, SyncPanelKind::Device),
];

impl Config {
    #[must_use]
    pub fn sync_node_rows(sum: Option<&SyncBoardSummary>, local: &str) -> Vec<(String, bool, usize, bool)> {
        let Some(s) = sum else { return Vec::new() };
        s.nodes
            .iter()
            .map(|n| {
                let c = n.display_name.trim();
                let nm = if c.is_empty() { n.node_id.clone() } else { c.into() };
                let cnt = s.panels.iter().filter(|p| p.node_id == n.node_id).count();
                (nm, n.online, cnt, n.node_id == local)
            })
            .collect()
    }

    #[must_use]
    pub fn sync_origin_chip_label(dev: &str, online: bool) -> String {
        let (c, sfx) = (
            if dev.trim().is_empty() { "peer" } else { dev.trim() },
            if online { "" } else { " · Offline" },
        );
        format!("On {c}{sfx}")
    }

    #[must_use]
    pub fn compute_visible_sync_panels(entries: &[((String, String), bool, bool)]) -> Vec<SyncPanelRef> {
        let mut keys: Vec<_> = entries.iter().filter(|e| e.1 || e.2).map(|e| e.0.clone()).collect();
        keys.sort();
        keys.dedup();
        keys.into_iter()
            .map(|(node_id, panel_id)| SyncPanelRef { node_id, panel_id })
            .collect()
    }

    #[must_use]
    pub fn should_request_scrollback_page(
        (sb, hist): (usize, usize),
        cur: (u64, u64),
        last: Option<(u64, u64)>,
    ) -> Option<(u64, u64)> {
        (cur.0 > 0 && cur.1 > 0 && last != Some(cur) && sb > 0 && sb.saturating_add(16) >= hist).then_some(cur)
    }

    pub fn collect_input_failure_notice<S: std::hash::BuildHasher>(
        err: Option<&str>,
        prev: &mut Option<String>,
        recs: &[SyncInputRecord],
        seen: &mut HashSet<u64, S>,
    ) -> Option<String> {
        let mut out = None;
        if err != prev.as_deref() {
            *prev = err.map(ToOwned::to_owned);
            out = err.map(|e| format!("Sync input rejected: {e}"));
        }
        for r in recs {
            if let Some(oc) = r.outcome
                && seen.insert(r.input_seq)
            {
                if matches!(oc, SyncInputOutcome::Delivered | SyncInputOutcome::Waiting) {
                    if !r.detail.trim().is_empty() {
                        out = Some(r.detail.trim().to_owned());
                    }
                    continue;
                }
                if oc == SyncInputOutcome::Unspecified {
                    out = Some(format!("Sync input to {} has an unknown outcome", r.target_node_id));
                    continue;
                }
                // Nothing was typed. The sender sends this message in two inputs, which have their own results.
                if matches!(
                    oc,
                    SyncInputOutcome::SubmitUnavailable | SyncInputOutcome::SubmitUnsupported
                ) {
                    continue;
                }
                let why = if r.detail.trim().is_empty() {
                    match oc {
                        SyncInputOutcome::Expired => "expired before node reconnected",
                        SyncInputOutcome::PromptStale => "prompt already resolved",
                        SyncInputOutcome::RoleDenied => "device role is view & approve",
                        SyncInputOutcome::TargetMissing => "remote panel closed",
                        SyncInputOutcome::Refused => "the home refused it",
                        SyncInputOutcome::NotSubmitted => "the text is in the input field without Enter",
                        SyncInputOutcome::SubmitUnavailable => "the home cannot check the input field now",
                        SyncInputOutcome::SubmitUnsupported => "the home cannot check the input field of this program",
                        SyncInputOutcome::Unspecified | SyncInputOutcome::Delivered | SyncInputOutcome::Waiting => {
                            "rejected"
                        }
                    }
                } else {
                    r.detail.trim()
                };
                out = Some(format!("Sync input to {} was not delivered ({why})", r.target_node_id));
            }
        }
        out
    }

    #[must_use]
    pub fn to_sync_panel_kind(kind: PanelKind) -> SyncPanelKind {
        let hit = KINDS.iter().find(|(k, _)| *k == kind);
        hit.map_or(SyncPanelKind::Shell, |(_, sk)| *sk)
    }

    #[must_use]
    pub fn from_sync_panel_kind(raw: i32) -> PanelKind {
        let sk = SyncPanelKind::try_from(raw).unwrap_or(SyncPanelKind::Unspecified);
        let hit = KINDS.iter().find(|(_, c)| *c == sk);
        hit.map_or(PanelKind::Shell, |(k, _)| *k)
    }

    /// A unique panel name need not match a home preset. Keep the default
    /// program on the main screen without borrowing arguments from a preset.
    #[must_use]
    pub fn sync_panel_args_without_preset(kind: PanelKind, command: &str) -> Vec<String> {
        if kind == PanelKind::Codex && command.trim().is_empty() {
            vec![CODEX_INLINE_SCREEN_ARG.to_owned()]
        } else {
            Vec::new()
        }
    }

    #[must_use]
    pub fn sync_panel_supports_terminal_mirror(raw: i32) -> bool {
        matches!(
            SyncPanelKind::try_from(raw),
            Ok(SyncPanelKind::Shell
                | SyncPanelKind::Ssh
                | SyncPanelKind::Codex
                | SyncPanelKind::Claude
                | SyncPanelKind::OpenCode
                | SyncPanelKind::Agy
                | SyncPanelKind::KiloCode
                | SyncPanelKind::Pi
                | SyncPanelKind::Grok
                | SyncPanelKind::Command)
        )
    }

    #[must_use]
    pub fn sync_placeholder_kind_label(raw: i32) -> &'static str {
        match SyncPanelKind::try_from(raw) {
            Ok(SyncPanelKind::Device) => PanelKind::Device.display_name(),
            Ok(SyncPanelKind::Browser) => PanelKind::Browser.display_name(),
            Ok(SyncPanelKind::Unspecified) | Err(_) => "Unknown",
            Ok(_) => Self::from_sync_panel_kind(raw).display_name(),
        }
    }

    #[must_use]
    pub const fn to_sync_attention(exited: bool, att: Attention) -> SyncAttention {
        match (exited, att) {
            (true, _) => SyncAttention::Exited,
            (false, Attention::Idle) => SyncAttention::Idle,
            (false, Attention::Working) => SyncAttention::Working,
            (false, Attention::Background) => SyncAttention::Background,
            (false, Attention::Done) => SyncAttention::Done,
            (false, Attention::NeedsYou) => SyncAttention::NeedsYou,
        }
    }

    #[must_use]
    pub fn from_sync_attention(raw: i32) -> (Attention, bool) {
        match SyncAttention::try_from(raw).unwrap_or(SyncAttention::Idle) {
            SyncAttention::Working => (Attention::Working, false),
            SyncAttention::Background => (Attention::Background, false),
            SyncAttention::Done => (Attention::Done, false),
            SyncAttention::NeedsYou => (Attention::NeedsYou, false),
            SyncAttention::Exited => (Attention::Idle, true),
            SyncAttention::Unspecified | SyncAttention::Idle => (Attention::Idle, false),
        }
    }

    #[must_use]
    pub const fn to_sync_workspace_layout(layout: Option<WorkspaceLayout>) -> SyncWorkspaceLayoutPreset {
        match layout {
            None => SyncWorkspaceLayoutPreset::Default,
            Some(WorkspaceLayout::Rows) => SyncWorkspaceLayoutPreset::Rows,
            Some(WorkspaceLayout::Columns) => SyncWorkspaceLayoutPreset::Columns,
            Some(WorkspaceLayout::Grid) => SyncWorkspaceLayoutPreset::Grid,
        }
    }

    #[must_use]
    pub fn from_sync_workspace_layout(raw: i32) -> Option<Option<WorkspaceLayout>> {
        match SyncWorkspaceLayoutPreset::try_from(raw) {
            Ok(SyncWorkspaceLayoutPreset::Default) => Some(None),
            Ok(SyncWorkspaceLayoutPreset::Rows) => Some(Some(WorkspaceLayout::Rows)),
            Ok(SyncWorkspaceLayoutPreset::Columns) => Some(Some(WorkspaceLayout::Columns)),
            Ok(SyncWorkspaceLayoutPreset::Grid) => Some(Some(WorkspaceLayout::Grid)),
            Ok(SyncWorkspaceLayoutPreset::Unspecified) | Err(_) => None,
        }
    }

    #[must_use]
    pub fn sync_active_prompt_for_attention(
        kind: PanelKind,
        panel_local_id: &str,
        since_millis: u64,
        number: u64,
        cause: Option<BlockedCause>,
    ) -> SyncActivePrompt {
        let mut slug = slug_id(panel_local_id);
        if slug.is_empty() {
            slug.push_str("panel");
        }
        // Leave room for "prompt:" (7) and two times ":" (1) with up to 20 digits within MAX_ID_BYTES.
        slug.truncate(MAX_ID_BYTES.saturating_sub(49));
        let prompt_id = format!("prompt:{slug}:{since_millis}:{number}");
        let (label, approve_bytes, reject_bytes) = match cause {
            // These bytes only say that the panel has the buttons. The home takes the key from the live screen.
            Some(BlockedCause::Permission) if crate::permission_keys_are_known(kind) => (
                SYNC_PROMPT_LABEL_PERMISSION,
                b"1".to_vec(),
                PERMISSION_DENY_KEY.to_vec(),
            ),
            Some(BlockedCause::Permission) => (SYNC_PROMPT_LABEL_PERMISSION, Vec::new(), Vec::new()),
            Some(BlockedCause::Question) => (SYNC_PROMPT_LABEL_QUESTION, Vec::new(), Vec::new()),
            None => (SYNC_PROMPT_LABEL_INPUT, Vec::new(), Vec::new()),
        };
        SyncActivePrompt {
            prompt_id,
            label: label.to_string(),
            approve_bytes,
            reject_bytes,
        }
    }
}
