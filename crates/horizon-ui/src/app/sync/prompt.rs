//! Mirrored panel remote attention state, sidebar Threads integration, titlebar/border attention overlays,
//! and the View & approve prompt approval bar.

use std::time::Instant;

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Id, Key, Margin, Pos2, Rect, RichText, Stroke, StrokeKind, TextEdit,
    Ui, Vec2,
};
use horizon_core::agent_work::BlockedCause;
use horizon_core::sync::{SyncDeviceRole, SyncPanelSummary, SyncPromptAction};
use horizon_core::{
    Attention, Config, OpenPanelThread, OpenThreadInput, PanelId, SYNC_PROMPT_LABEL_INPUT,
    SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION, ThreadWorkspace, agent_task_title,
};

use super::{NOTICE_TTL, SyncController};
use crate::app::HorizonApp;
use crate::theme;

const ATTENTION_PILL_GAP: f32 = 6.0;
const ATTENTION_PILL_HEIGHT: f32 = 18.0;
const PROMPT_SEND_BUTTON_WIDTH: f32 = 52.0;
const PROMPT_BAR_BOTTOM_GAP: f32 = 6.0;

pub(in crate::app) const VIEW_AND_APPROVE_NOTICE: &str =
    "View & approve mode: terminal input is disabled; use the prompt controls to answer.";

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
        match self.active_prompt_label.as_str() {
            SYNC_PROMPT_LABEL_PERMISSION => Some(BlockedCause::Permission),
            SYNC_PROMPT_LABEL_QUESTION => Some(BlockedCause::Question),
            _ => None,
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

    pub(in crate::app) fn is_mirror_input_blocked(&self, id: PanelId) -> bool {
        self.is_mirror_panel(id)
            && self
                .pub_sub
                .1
                .as_ref()
                .is_some_and(|sub| sub.role() == SyncDeviceRole::ViewAndApprove)
    }

    pub(in crate::app) fn show_view_and_approve_notice(&mut self) {
        self.notice = Some((VIEW_AND_APPROVE_NOTICE.to_owned(), Instant::now() + NOTICE_TTL));
    }

    pub(super) fn upsert_remote_state(&mut self, id: PanelId, ps: &SyncPanelSummary) -> bool {
        let next = RemoteMirrorState::from_summary(ps);
        let prev = self.remote_state.get(&id);
        if prev == Some(&next) {
            return false;
        }
        let prompt_changed = prev.is_some_and(|old| old.active_prompt_id != next.active_prompt_id);
        if prompt_changed || next.active_prompt_id.is_empty() {
            self.prompt_replies.remove(&id);
        }
        self.remote_state.insert(id, next);
        self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
        true
    }

    pub(super) fn remove_remote_state(&mut self, id: PanelId) -> bool {
        self.prompt_replies.remove(&id);
        if self.remote_state.remove(&id).is_some() {
            self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct SyncPromptBarOutcome {
    /// True when the user interacted with a prompt bar control.
    pub(in crate::app) interacted: bool,
    /// True when the prompt bar owned or consumed keyboard events this frame.
    pub(in crate::app) consumed_keyboard: bool,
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

    /// Renders the compact prompt approval bar inside a mirror panel when the home panel
    /// publishes an active prompt.
    pub(in crate::app) fn render_sync_prompt_bar(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        interactive: bool,
    ) -> SyncPromptBarOutcome {
        let Some(remote) = self.sync.remote_state(id) else {
            return SyncPromptBarOutcome::default();
        };
        if remote.exited || remote.active_prompt_id.is_empty() {
            return SyncPromptBarOutcome::default();
        }
        let node_id = remote.node_id.clone();
        let remote_panel_id = remote.remote_panel_id.clone();
        let prompt_id = remote.active_prompt_id.clone();
        let prompt_label = if remote.active_prompt_label.trim().is_empty() {
            SYNC_PROMPT_LABEL_INPUT.to_owned()
        } else {
            remote.active_prompt_label.clone()
        };
        let allow_approve_reject = remote.blocked_cause() == Some(BlockedCause::Permission);
        let view_only = self.sync.is_mirror_input_blocked(id);
        let mut pending_action: Option<SyncPromptAction> = None;
        let mut outcome = SyncPromptBarOutcome::default();

        let stroke = Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 180));
        let fill = theme::blend(theme::BG_ELEVATED(), theme::PALETTE_YELLOW(), 0.08);
        Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                render_prompt_bar_header(ui, &prompt_label, view_only);
                let reply_draft = self.sync.prompt_replies.entry(id).or_default();
                let (action, bar_outcome) =
                    render_prompt_bar_controls(ui, id, &prompt_id, allow_approve_reject, interactive, reply_draft);
                pending_action = action;
                outcome = bar_outcome;
            });
        ui.add_space(PROMPT_BAR_BOTTOM_GAP);

        if let Some(action) = pending_action {
            self.dispatch_sync_prompt_action(&node_id, &remote_panel_id, action, ui.ctx());
        }
        outcome
    }

    pub(super) fn dispatch_sync_prompt_action(
        &mut self,
        node_id: &str,
        remote_panel_id: &str,
        action: SyncPromptAction,
        ctx: &egui::Context,
    ) {
        let Some(sub) = &self.sync.pub_sub.1 else {
            self.sync.notice = Some((
                "Sync is not connected; prompt action was not sent.".to_owned(),
                Instant::now() + NOTICE_TTL,
            ));
            return;
        };
        if let Err(err) = sub.send_prompt_action(node_id, remote_panel_id, action) {
            self.sync.notice = Some((
                format!("Prompt action was not sent: {err}"),
                Instant::now() + NOTICE_TTL,
            ));
        }
        ctx.request_repaint();
    }
}

fn render_prompt_bar_header(ui: &mut Ui, prompt_label: &str, view_only: bool) {
    ui.horizontal(|ui| {
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.2, theme::PALETTE_YELLOW());
        ui.label(RichText::new(prompt_label).size(11.5).strong().color(theme::FG()));
        if view_only {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("View & approve").size(10.0).color(theme::FG_DIM()));
            });
        }
    });
}

fn render_prompt_bar_controls(
    ui: &mut Ui,
    id: PanelId,
    prompt_id: &str,
    allow_approve_reject: bool,
    interactive: bool,
    reply_draft: &mut String,
) -> (Option<SyncPromptAction>, SyncPromptBarOutcome) {
    let mut pending_action = None;
    let mut outcome = SyncPromptBarOutcome::default();
    ui.horizontal(|ui| {
        if allow_approve_reject {
            let approve_btn = egui::Button::new(RichText::new("Approve").size(11.0).strong().color(theme::BG()))
                .fill(theme::PALETTE_GREEN())
                .corner_radius(CornerRadius::same(6));
            if ui.add_enabled(interactive, approve_btn).clicked() {
                pending_action = Some(SyncPromptAction::approve(prompt_id));
                outcome.interacted = true;
            }

            let reject_btn = egui::Button::new(RichText::new("Reject").size(11.0).color(theme::PALETTE_RED()))
                .fill(theme::alpha(theme::PALETTE_RED(), 28))
                .stroke(Stroke::new(1.0, theme::alpha(theme::PALETTE_RED(), 140)))
                .corner_radius(CornerRadius::same(6));
            if ui.add_enabled(interactive, reject_btn).clicked() {
                pending_action = Some(SyncPromptAction::reject(prompt_id));
                outcome.interacted = true;
            }
        }

        let edit_width = (ui.available_width() - PROMPT_SEND_BUTTON_WIDTH - 8.0).max(72.0);
        let reply_id = Id::unique(("sync_prompt_reply", id.0));
        let had_reply_focus = ui.memory(|memory| memory.has_focus(reply_id));
        let edit = TextEdit::singleline(reply_draft)
            .id(reply_id)
            .hint_text("Reply…")
            .desired_width(edit_width)
            .interactive(interactive);
        let edit_resp = ui.add(edit);
        if edit_resp.gained_focus() || edit_resp.clicked() {
            outcome.interacted = true;
        }
        let submit_enter =
            interactive && had_reply_focus && edit_resp.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let can_send = interactive && !reply_draft.trim().is_empty();
        let send_btn =
            egui::Button::new(RichText::new("Send").size(11.0).color(theme::FG())).corner_radius(CornerRadius::same(6));
        let submit_click = ui.add_enabled(can_send, send_btn).clicked();
        if (submit_enter || submit_click) && !reply_draft.trim().is_empty() {
            let text = reply_draft.trim().to_owned();
            reply_draft.clear();
            pending_action = Some(SyncPromptAction::reply_text(prompt_id, text));
            outcome.interacted = true;
        }
        if had_reply_focus || edit_resp.has_focus() || outcome.interacted {
            outcome.consumed_keyboard = true;
        }
    });
    (pending_action, outcome)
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
