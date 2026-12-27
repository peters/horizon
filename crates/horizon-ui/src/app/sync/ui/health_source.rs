//! Cached in-memory [`HomeHealth`] lookups for toolbar, Home, Away, and Advanced sync views.

use egui::Ui;
use horizon_core::sync::{HomeHealth, SyncMode, SyncPublisher, evaluate_home_health, format_bytes_human};

use super::health::{show_named_section, show_section};
use super::state::SyncControlState;
use crate::app::HorizonApp;
use crate::app::sync::board_mode::BoardViewMode;

/// Format two byte counts, collapsing the unit on `part` when both share the same IEC suffix.
#[must_use]
pub(in crate::app::sync) fn format_byte_pair(part_bytes: u64, total_bytes: u64) -> String {
    let (part, total) = (format_bytes_human(part_bytes), format_bytes_human(total_bytes));
    match (part.split_once(' '), total.split_once(' ')) {
        (Some((p_num, p_unit)), Some((_, t_unit))) if p_unit == t_unit => format!("{p_num} / {total}"),
        _ => format!("{part} / {total}"),
    }
}

/// Compact one-line summary appended to the toolbar `SyncChip` hover tooltip.
#[must_use]
pub(in crate::app::sync) fn toolbar_health_tooltip(health: &HomeHealth) -> String {
    let eval = evaluate_home_health(health);
    let used_mem = health.memory_used_bytes.min(health.memory_total_bytes);
    let mem = (health.memory_total_bytes != 0).then(|| format_byte_pair(used_mem, health.memory_total_bytes));
    let avail_disk = health.disk_avail_bytes.min(health.disk_total_bytes);
    let disk = (health.disk_total_bytes != 0).then(|| format!("{} free", format_bytes_human(avail_disk)));
    let (m_txt, d_txt) = (mem.as_deref().unwrap_or("—"), disk.as_deref().unwrap_or("—"));
    format!(
        "Home health: {} · CPU {}% · Memory {m_txt} · Disk {d_txt}",
        eval.badge, eval.cpu_percent
    )
}

impl HorizonApp {
    /// Live host health for the active toolbar chip (`Home` or `ConnectedHome`), with zero UI-thread I/O.
    #[must_use]
    pub(in crate::app::sync) fn active_toolbar_home_health(&self, state: &SyncControlState) -> Option<HomeHealth> {
        match state {
            SyncControlState::Home { .. } => self.local_home_health(),
            SyncControlState::ConnectedHome { .. } => self.away_active_home_health(),
            _ => None,
        }
    }

    /// Cached in-memory [`HomeHealth`] when this Horizon instance runs as a Home or separate-hub publisher.
    #[must_use]
    pub(in crate::app::sync) fn local_home_health(&self) -> Option<HomeHealth> {
        if let Some(health) = self.sync.home.snapshot.as_ref().and_then(|s| s.health) {
            return Some(health);
        }
        if self.sync.home_service.is_none() {
            return self
                .sync
                .pub_sub
                .0
                .as_ref()
                .filter(|p| p.is_online())
                .and_then(SyncPublisher::home_health);
        }
        None
    }

    /// Live RAM-only [`HomeHealth`] for the active connected home on an away desktop, or `None` when offline/absent.
    #[must_use]
    pub(in crate::app::sync) fn away_active_home_health(&self) -> Option<HomeHealth> {
        let sub = self.sync.pub_sub.1.as_ref()?;
        if let BoardViewMode::RemoteNode(node_id) = self.board_view_mode() {
            return sub.node_health(node_id);
        }
        let summary = self.sync.cached_summary.as_ref()?;
        if self.template_config.sync.mode == SyncMode::Away {
            return summary
                .nodes
                .iter()
                .find(|n| n.online)
                .and_then(|n| sub.node_health(&n.node_id));
        }
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        summary
            .nodes
            .iter()
            .find(|n| n.online && n.node_id != local_nid)
            .and_then(|n| sub.node_health(&n.node_id))
    }

    /// Whether the separate-hub Advanced Device Sync popover currently has any live [`HomeHealth`] to show.
    #[must_use]
    pub(in crate::app::sync) fn has_advanced_home_health(&self) -> bool {
        if self.sync.is_home_mode_active(&self.template_config) {
            return self.local_home_health().is_some();
        }
        if let Some(sub) = &self.sync.pub_sub.1
            && let Some(sum) = &self.sync.cached_summary
            && sum
                .nodes
                .iter()
                .any(|n| n.online && sub.node_health(&n.node_id).is_some())
        {
            return true;
        }
        self.sync.pub_sub.1.is_none() && self.local_home_health().is_some()
    }

    /// Render `HOME HEALTH` card(s) inside the separate-hub Advanced Device Sync popover when available.
    pub(in crate::app::sync) fn render_advanced_home_health(&self, ui: &mut Ui) {
        if self.sync.is_home_mode_active(&self.template_config) {
            if let Some(health) = self.local_home_health() {
                show_section(ui, &health);
            }
            return;
        }
        if let Some(sub) = &self.sync.pub_sub.1
            && let Some(sum) = &self.sync.cached_summary
        {
            let entries: Vec<(&str, HomeHealth)> = sum
                .nodes
                .iter()
                .filter(|n| n.online)
                .filter_map(|n| {
                    let name = if n.display_name.trim().is_empty() {
                        n.node_id.as_str()
                    } else {
                        n.display_name.trim()
                    };
                    sub.node_health(&n.node_id).map(|h| (name, h))
                })
                .collect();
            for (name, health) in &entries {
                if entries.len() == 1 {
                    show_section(ui, health);
                } else {
                    show_named_section(ui, &format!("HOME HEALTH · {}", name.to_uppercase()), health);
                }
            }
            return;
        }
        if let Some(health) = self.local_home_health() {
            show_section(ui, &health);
        }
    }
}
