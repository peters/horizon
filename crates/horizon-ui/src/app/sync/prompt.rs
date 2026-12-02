//! Mirrored panel remote attention state, sidebar Threads integration, and titlebar/border attention overlays.

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use horizon_core::agent_work::BlockedCause;
use horizon_core::sync::SyncPanelSummary;
use horizon_core::{Attention, Config, OpenPanelThread, OpenThreadInput, PanelId, ThreadWorkspace, agent_task_title};

use super::SyncController;
use crate::app::HorizonApp;
use crate::theme;

const ATTENTION_PILL_GAP: f32 = 6.0;
const ATTENTION_PILL_HEIGHT: f32 = 18.0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct RemoteMirrorState {
    pub(in crate::app) node_id: String,
    pub(in crate::app) remote_panel_id: String,
    pub(in crate::app) attention: Attention,
    pub(in crate::app) exited: bool,
    pub(in crate::app) attention_updated_at_ms: i64,
    pub(in crate::app) active_prompt_id: String,
    pub(in crate::app) active_prompt_label: String,
}

impl RemoteMirrorState {
    pub(super) fn from_summary(ps: &SyncPanelSummary) -> Self {
        let (attention, exited) = Config::from_sync_attention(ps.attention);
        Self {
            node_id: ps.node_id.clone(),
            remote_panel_id: ps.panel_id.clone(),
            attention,
            exited,
            attention_updated_at_ms: i64::try_from(ps.attention_updated_at_ms).unwrap_or(0),
            active_prompt_id: ps.active_prompt_id.clone(),
            active_prompt_label: ps.active_prompt_label.clone(),
        }
    }

    pub(in crate::app) fn blocked_cause(&self) -> Option<BlockedCause> {
        if self.exited || self.attention != Attention::NeedsYou {
            return None;
        }
        let lower = self.active_prompt_label.to_ascii_lowercase();
        if lower.contains("approve") || lower.contains("permission") {
            Some(BlockedCause::Permission)
        } else if !lower.is_empty() {
            Some(BlockedCause::Question)
        } else {
            None
        }
    }
}

impl SyncController {
    pub(in crate::app) fn remote_state(&self, id: PanelId) -> Option<&RemoteMirrorState> {
        self.remote_state.get(&id)
    }

    pub(in crate::app) fn mirror_attention_and_since(&self, id: PanelId) -> Option<(Attention, i64)> {
        let remote = self.remote_state.get(&id)?;
        if remote.exited {
            Some((Attention::Idle, 0))
        } else {
            Some((remote.attention, remote.attention_updated_at_ms))
        }
    }

    pub(in crate::app) fn remote_attention_version(&self) -> u64 {
        self.remote_attention_version
    }

    pub(super) fn upsert_remote_state(&mut self, id: PanelId, ps: &SyncPanelSummary) -> bool {
        let next = RemoteMirrorState::from_summary(ps);
        if self.remote_state.get(&id) == Some(&next) {
            return false;
        }
        self.remote_state.insert(id, next);
        self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
        true
    }

    pub(super) fn remove_remote_state(&mut self, id: PanelId) -> bool {
        if self.remote_state.remove(&id).is_some() {
            self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

impl HorizonApp {
    /// Appends open thread entries for synced mirror agent panels so the sidebar Threads view
    /// groups them under their remote attention state (`SYNC-41`).
    pub(in crate::app) fn collect_synced_mirror_thread_inputs(&self, inputs: &mut Vec<OpenThreadInput>) {
        for panel in &self.board.panels {
            if !panel.visible || !panel.kind.is_agent() || !self.is_workspace_visible_in_board_mode(panel.workspace_id)
            {
                continue;
            }
            let Some(remote) = self.sync.remote_state(panel.id) else {
                continue;
            };
            let Some(workspace) = self
                .board
                .workspace(panel.workspace_id)
                .map(ThreadWorkspace::from_workspace)
            else {
                continue;
            };
            let exited = remote.exited || panel.child_exited();
            let attention = if exited { Attention::Idle } else { remote.attention };
            let since_millis = if remote.attention_updated_at_ms > 0 {
                remote.attention_updated_at_ms
            } else {
                panel.last_output_at_millis().unwrap_or(panel.launched_at_millis)
            };
            let title = agent_task_title(
                panel.kind,
                &panel.title,
                panel.name_is_custom(),
                &panel.display_title(),
                &panel.terminal_title,
                &self.template_config.presets,
            );
            inputs.push(OpenThreadInput {
                kind: panel.kind,
                workspace,
                title,
                needs_you_cause: (!exited).then(|| remote.blocked_cause()).flatten(),
                branch: None,
                pull_request: None,
                panel: OpenPanelThread {
                    panel_id: panel.id,
                    local_id: panel.local_id.clone(),
                    session_id: None,
                    attention,
                    is_focused: self.board.focused == Some(panel.id),
                    since_millis,
                    state_duration: String::new(),
                    last_activity_millis: panel
                        .last_output_at_millis()
                        .unwrap_or(0)
                        .max(since_millis)
                        .max(panel.launched_at_millis),
                },
            });
        }
    }

    /// Paints the mirror `On <device>` origin chip, mirrored attention border accent,
    /// and titlebar attention pill for synced mirror panels (`SYNC-42`).
    pub(in crate::app) fn paint_sync_panel_overlays(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        panel_rect: Rect,
        bar: Rect,
        close: Rect,
        meter: bool,
    ) {
        let chip_rect = self.paint_sync_origin_chip(ui, id, bar, close, meter);
        let Some(remote) = self.sync.remote_state(id) else {
            return;
        };
        if remote.exited {
            return;
        }
        if let Some(border_color) = attention_border_color(remote.attention) {
            let painter = ui.painter_at(panel_rect.expand(2.0));
            painter.rect_stroke(
                panel_rect,
                CornerRadius::same(16),
                Stroke::new(2.0, theme::alpha(border_color, 210)),
                StrokeKind::Outside,
            );
        }
        if let Some(word) = remote.attention.word() {
            let right_edge = chip_rect.map_or_else(
                || {
                    let controls_left = [close.min.x, close.min.x - 26.0][usize::from(cfg!(target_os = "linux"))];
                    controls_left - 8.0
                },
                |chip| chip.min.x - ATTENTION_PILL_GAP,
            );
            paint_attention_titlebar_pill(ui, bar, right_edge, word, remote.attention);
        }
    }
}

fn attention_border_color(attention: Attention) -> Option<Color32> {
    match attention {
        Attention::NeedsYou => Some(theme::PALETTE_YELLOW()),
        Attention::Done => Some(theme::ACCENT()),
        Attention::Idle | Attention::Working | Attention::Background => None,
    }
}

fn attention_pill_color(attention: Attention) -> Color32 {
    match attention {
        Attention::NeedsYou => theme::PALETTE_YELLOW(),
        Attention::Done => theme::ACCENT(),
        Attention::Working | Attention::Background => theme::PALETTE_GREEN(),
        Attention::Idle => theme::FG_DIM(),
    }
}

fn paint_attention_titlebar_pill(ui: &Ui, bar: Rect, right_edge: f32, word: &str, attention: Attention) {
    let tint = attention_pill_color(attention);
    let font = FontId::proportional(10.0);
    let painter = ui.painter_at(bar);
    let galley = painter.layout_no_wrap(word.to_owned(), font.clone(), tint);
    let width = galley.size().x + 18.0;
    let left = right_edge - width;
    if left < bar.min.x + 64.0 || right_edge <= left + 18.0 {
        return;
    }
    let pill = Rect::from_min_size(
        Pos2::new(left, bar.center().y - ATTENTION_PILL_HEIGHT * 0.5),
        Vec2::new(width, ATTENTION_PILL_HEIGHT),
    );
    let fill = theme::blend(theme::PANEL_BG_ALT(), tint, 0.16);
    let stroke = Stroke::new(1.0, theme::alpha(tint, 175));
    painter.rect_filled(pill, CornerRadius::same(5), fill);
    painter.rect_stroke(pill, CornerRadius::same(5), stroke, StrokeKind::Inside);
    painter.circle_filled(Pos2::new(pill.min.x + 7.0, pill.center().y), 2.5, tint);
    painter.text(
        Pos2::new(pill.min.x + 13.0, pill.center().y),
        Align2::LEFT_CENTER,
        word,
        font,
        tint,
    );
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
