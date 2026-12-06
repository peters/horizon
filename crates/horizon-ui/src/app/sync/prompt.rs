//! Mirrored panel remote attention state, sidebar Threads integration, titlebar/border attention overlays,
//! and the View & approve prompt approval bar.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Margin, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2,
};
use horizon_core::agent_work::{AgentBrief, BlockedCause};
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
const LINKED_PILL_MAX_LABEL_CHARS: usize = 18;
const PROMPT_SEND_BUTTON_WIDTH: f32 = 52.0;
const PROMPT_BAR_BOTTOM_GAP: f32 = 6.0;

pub(in crate::app) const VIEW_AND_APPROVE_NOTICE: &str =
    "View & approve mode: terminal input is disabled; use the prompt controls to answer.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct RemoteMirrorState {
    pub(in crate::app) node_id: String,
    pub(in crate::app) remote_panel_id: String,
    pub(in crate::app) panel_name: String,
    pub(in crate::app) sort_order: u32,
    pub(in crate::app) attention: Attention,
    pub(in crate::app) exited: bool,
    pub(in crate::app) attention_updated_at_ms: i64,
    pub(in crate::app) active_prompt_id: String,
    pub(in crate::app) active_prompt_label: String,
    pub(in crate::app) prompt_detail: String,
    pub(in crate::app) prompt_tool: String,
    pub(in crate::app) prompt_harmless: bool,
    pub(in crate::app) owner_panel_id: Option<String>,
    pub(in crate::app) owner_updated_at_ms: u64,
    pub(in crate::app) brief: AgentBrief,
}

impl RemoteMirrorState {
    pub(super) fn from_summary(ps: &SyncPanelSummary) -> Self {
        let (attention, exited) = Config::from_sync_attention(ps.attention);
        let owner_panel_id =
            (!ps.owner_panel_id.is_empty() && ps.owner_panel_id != ps.panel_id).then(|| ps.owner_panel_id.clone());
        let owner_updated_at_ms = if owner_panel_id.is_some() {
            ps.owner_updated_at_ms
        } else {
            0
        };
        let panel_name = if !ps.name.trim().is_empty() {
            ps.name.trim().to_owned()
        } else if !ps.title.trim().is_empty() {
            ps.title.trim().to_owned()
        } else {
            Config::from_sync_panel_kind(ps.kind).display_name().to_owned()
        };
        let has_prompt = !ps.active_prompt_id.is_empty();
        Self {
            node_id: ps.node_id.clone(),
            remote_panel_id: ps.panel_id.clone(),
            panel_name,
            sort_order: ps.sort_order,
            attention,
            exited,
            attention_updated_at_ms: i64::try_from(ps.attention_updated_at_ms).unwrap_or(0),
            active_prompt_id: ps.active_prompt_id.clone(),
            active_prompt_label: ps.active_prompt_label.clone(),
            prompt_detail: if has_prompt {
                ps.prompt_detail.clone()
            } else {
                String::new()
            },
            prompt_tool: if has_prompt {
                ps.prompt_tool.clone()
            } else {
                String::new()
            },
            prompt_harmless: has_prompt && ps.prompt_harmless,
            owner_panel_id,
            owner_updated_at_ms,
            brief: AgentBrief {
                goal: ps.brief_goal.clone(),
                now: ps.brief_now.clone(),
                result: ps.brief_result.clone(),
            },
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
        let had_owner = prev.is_some_and(|old| old.owner_panel_id.is_some());
        let now_owned = next.owner_panel_id.is_some();
        match (had_owner, now_owned) {
            (false, true) => self.remote_owner_link_count = self.remote_owner_link_count.saturating_add(1),
            (true, false) => self.remote_owner_link_count = self.remote_owner_link_count.saturating_sub(1),
            _ => {}
        }
        let links_affected = prev.is_none_or(|old| {
            old.owner_panel_id != next.owner_panel_id
                || old.panel_name != next.panel_name
                || old.sort_order != next.sort_order
        });
        if links_affected {
            self.owner_links_dirty = true;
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
        if let Some(removed) = self.remote_state.remove(&id) {
            if removed.owner_panel_id.is_some() {
                self.remote_owner_link_count = self.remote_owner_link_count.saturating_sub(1);
            }
            self.owner_links_dirty = true;
            self.remote_attention_version = self.remote_attention_version.wrapping_add(1);
            true
        } else {
            false
        }
    }

    /// Rebuilds the cached per-panel ownership link index and precomputed pill
    /// labels/tooltips in one `O(N)` pass when mirror panels or ownership metadata
    /// change, keeping per-frame rendering `O(1)` with zero allocations.
    pub(super) fn rebuild_owner_links_if_dirty(&mut self) {
        if !self.owner_links_dirty {
            return;
        }
        self.owner_links_dirty = false;
        if self.remote_owner_link_count == 0 {
            self.owner_links.clear();
            return;
        }
        let live_by_key: HashMap<(&str, &str), PanelId> = self
            .panels
            .iter()
            .map(|((nid, pid), &(local_pid, _, _))| ((nid.as_str(), pid.as_str()), local_pid))
            .collect();

        let mut owner_of: HashMap<PanelId, PanelId> = HashMap::new();
        let mut owned_by: HashMap<PanelId, Vec<(u32, &str, &str, PanelId)>> = HashMap::new();
        for (&child_pid, child) in &self.remote_state {
            let Some(owner_remote_id) = child.owner_panel_id.as_deref() else {
                continue;
            };
            if owner_remote_id == child.remote_panel_id
                || live_by_key.get(&(child.node_id.as_str(), child.remote_panel_id.as_str())) != Some(&child_pid)
            {
                continue;
            }
            let Some(&owner_pid) = live_by_key.get(&(child.node_id.as_str(), owner_remote_id)) else {
                continue;
            };
            if owner_pid == child_pid || !self.remote_state.contains_key(&owner_pid) {
                continue;
            }
            owner_of.insert(child_pid, owner_pid);
            owned_by.entry(owner_pid).or_default().push((
                child.sort_order,
                child.panel_name.as_str(),
                child.remote_panel_id.as_str(),
                child_pid,
            ));
        }

        let mut next_links = HashMap::with_capacity(owner_of.len() + owned_by.len());
        for (child_pid, owner_pid) in owner_of {
            next_links.insert(child_pid, self.build_owner_link_entry(child_pid, owner_pid));
        }
        for (owner_pid, mut children) in owned_by {
            if next_links.contains_key(&owner_pid) {
                continue;
            }
            children.sort_by(|a, b| (a.0, a.1, a.2, a.3.0).cmp(&(b.0, b.1, b.2, b.3.0)));
            let child_ids: Vec<PanelId> = children.into_iter().map(|(_, _, _, pid)| pid).collect();
            next_links.insert(owner_pid, self.build_owned_link_entry(owner_pid, child_ids));
        }
        self.owner_links = next_links;
    }

    fn build_owner_link_entry(&self, child_pid: PanelId, owner_pid: PanelId) -> CachedSyncLink {
        let title = self.remote_panel_display_name(owner_pid);
        let label = format!("← {}", truncate_pill_label(title, LINKED_PILL_MAX_LABEL_CHARS));
        let tooltip = format!("Driven by {title} — click to jump");
        let cached_galley = self.reuse_link_galley(child_pid, &label);
        CachedSyncLink {
            targets: SyncLinkTargets::Owner(owner_pid),
            label,
            tooltip,
            cached_galley,
        }
    }

    fn build_owned_link_entry(&self, owner_pid: PanelId, child_ids: Vec<PanelId>) -> CachedSyncLink {
        let (label, tooltip) = if let [only_id] = child_ids.as_slice() {
            let title = self.remote_panel_display_name(*only_id);
            (
                format!("→ {}", truncate_pill_label(title, LINKED_PILL_MAX_LABEL_CHARS)),
                format!("Driving {title} — click to jump"),
            )
        } else {
            let names: Vec<&str> = child_ids
                .iter()
                .map(|&pid| self.remote_panel_display_name(pid))
                .collect();
            (
                format!("→ {} linked", child_ids.len()),
                format!("Driving {} — click to choose", names.join(", ")),
            )
        };
        let cached_galley = self.reuse_link_galley(owner_pid, &label);
        CachedSyncLink {
            targets: SyncLinkTargets::Owned(child_ids),
            label,
            tooltip,
            cached_galley,
        }
    }

    fn remote_panel_display_name(&self, pid: PanelId) -> &str {
        self.remote_state
            .get(&pid)
            .map(|state| state.panel_name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Panel")
    }

    fn reuse_link_galley(&self, pid: PanelId, label: &str) -> Option<(u32, Color32, Arc<egui::Galley>)> {
        self.owner_links
            .get(&pid)
            .filter(|prev| prev.label == label)
            .and_then(|prev| prev.cached_galley.clone())
    }

    /// Resolves a mirror panel's remote `owner_panel_id` to the local mirror
    /// [`PanelId`] on the same `node_id` in `O(1)`.
    pub(in crate::app) fn linked_owner_panel(&self, mirror_pid: PanelId) -> Option<PanelId> {
        match &self.owner_links.get(&mirror_pid)?.targets {
            SyncLinkTargets::Owner(owner_pid) => Some(*owner_pid),
            SyncLinkTargets::Owned(_) => None,
        }
    }

    /// Lists all live mirror panels on the same `node_id` whose `owner_panel_id`
    /// points at `agent_pid`'s remote `panel_id`, sorted deterministically by
    /// board order and title.
    pub(in crate::app) fn linked_owned_panels(&self, agent_pid: PanelId) -> Vec<PanelId> {
        match self.owner_links.get(&agent_pid).map(|entry| &entry.targets) {
            Some(SyncLinkTargets::Owned(owned)) => owned.clone(),
            _ => Vec::new(),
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
            let since_millis = horizon_core::panel_since_millis(panel, remote.attention_updated_at_ms);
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
                    last_activity_millis: horizon_core::panel_last_activity_millis(panel, since_millis),
                },
            });
        }
    }

    /// Paints the mirror `On <device>` origin chip, mirrored attention border accent,
    /// titlebar attention pill, and clickable linked-panel pill for synced mirror panels (`SYNC-42`, `SYNC-58`).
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
        let mut right_edge = chip_rect.map_or_else(
            || {
                let controls_left = [close.min.x, close.min.x - 26.0][usize::from(cfg!(target_os = "linux"))];
                controls_left - 8.0
            },
            |chip| chip.min.x - ATTENTION_PILL_GAP,
        );
        if !remote.exited {
            if let Some(border_color) = attention_border_color(remote.attention) {
                let painter = ui.painter_at(panel_rect.expand(2.0));
                painter.rect_stroke(
                    panel_rect,
                    CornerRadius::same(16),
                    Stroke::new(2.0, theme::alpha(border_color, 210)),
                    StrokeKind::Outside,
                );
            }
            if let Some(word) = remote.attention.word()
                && let Some(pill_rect) = paint_attention_titlebar_pill(ui, bar, right_edge, word, remote.attention)
            {
                right_edge = pill_rect.min.x - ATTENTION_PILL_GAP;
            }
        }
        self.paint_sync_linked_pill(ui, id, bar, right_edge);
    }

    fn paint_sync_linked_pill(&mut self, ui: &mut Ui, id: PanelId, bar: Rect, right_edge: f32) {
        self.sync.rebuild_owner_links_if_dirty();
        if self.sync.owner_links.is_empty() {
            return;
        }
        let tint = theme::PALETTE_CYAN();
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let (galley, pill_width) = {
            let Some(entry) = self.sync.owner_links.get_mut(&id) else {
                return;
            };
            let galley = match &entry.cached_galley {
                Some((bits, color, galley)) if *bits == ppp_bits && *color == tint => Arc::clone(galley),
                _ => {
                    let font = FontId::proportional(10.0);
                    let laid = ui.painter_at(bar).layout_no_wrap(entry.label.clone(), font, tint);
                    entry.cached_galley = Some((ppp_bits, tint, Arc::clone(&laid)));
                    laid
                }
            };
            let width = galley.size().x + 14.0;
            (galley, width)
        };
        let left = right_edge - pill_width;
        if left < bar.min.x + 64.0 || right_edge <= left + 14.0 {
            return;
        }
        let pill = Rect::from_min_size(
            Pos2::new(left, bar.center().y - ATTENTION_PILL_HEIGHT * 0.5),
            Vec2::new(pill_width, ATTENTION_PILL_HEIGHT),
        );
        let sense = if self.canvas_pan_input_claimed {
            Sense::hover()
        } else {
            Sense::click()
        };
        let resp = ui
            .interact(pill, ui.make_persistent_id(("sync_link_btn", id.0)), sense)
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = resp.hovered();
        if let Some(entry) = self.sync.owner_links.get(&id) {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, entry.label.clone()));
            if hovered {
                resp.clone().on_hover_text(entry.tooltip.as_str());
            }
        }
        let fill = theme::blend(theme::PANEL_BG_ALT(), tint, if hovered { 0.26 } else { 0.14 });
        let stroke = Stroke::new(1.0, theme::alpha(tint, if hovered { 235 } else { 170 }));
        let painter = ui.painter_at(bar);
        painter.rect_filled(pill, CornerRadius::same(5), fill);
        painter.rect_stroke(pill, CornerRadius::same(5), stroke, StrokeKind::Inside);
        let text_pos = pill.center() - galley.size() * 0.5;
        painter.galley(text_pos, galley, Color32::TRANSPARENT);

        if let Some(target) = self.handle_sync_link_click(ui.ctx(), &resp, id) {
            self.reveal_selected_panel(ui.ctx(), target);
            ui.ctx().request_repaint();
        }
    }

    fn handle_sync_link_click(&self, ctx: &egui::Context, resp: &egui::Response, id: PanelId) -> Option<PanelId> {
        if let Some(target) = self.sync.linked_owner_panel(id) {
            return resp.clicked().then_some(target);
        }
        let popup = egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if !resp.clicked() && !egui::Popup::is_id_open(ctx, popup.get_id()) {
            return None;
        }
        let owned = self.sync.linked_owned_panels(id);
        if let [only_id] = owned.as_slice() {
            return resp.clicked().then_some(*only_id);
        }
        if owned.is_empty() {
            return None;
        }
        let mut chosen = None;
        let _ = popup.show(|ui| {
            ui.set_min_width(140.0);
            for &pid in &owned {
                let title = self.sync.remote_panel_display_name(pid);
                if ui.button(title).clicked() {
                    chosen = Some(pid);
                    ui.close();
                }
            }
        });
        chosen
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
        let prompt_detail = remote.prompt_detail.clone();
        let prompt_tool = remote.prompt_tool.clone();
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
                render_prompt_bar_header(ui, &prompt_label, &prompt_tool, &prompt_detail, view_only);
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

pub(super) fn format_prompt_detail_tooltip(tool: &str, detail: &str) -> Option<String> {
    let tool = tool.trim();
    let detail = detail.trim();
    match (tool.is_empty(), detail.is_empty()) {
        (true, true) => None,
        (true, false) => Some(detail.to_owned()),
        (false, true) => Some(tool.to_owned()),
        (false, false) => Some(format!("{tool}: {detail}")),
    }
}

fn render_prompt_bar_header(ui: &mut Ui, prompt_label: &str, prompt_tool: &str, prompt_detail: &str, view_only: bool) {
    ui.horizontal(|ui| {
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.2, theme::PALETTE_YELLOW());
        let label_resp = ui.label(RichText::new(prompt_label).size(11.5).strong().color(theme::FG()));
        if let Some(tip) = format_prompt_detail_tooltip(prompt_tool, prompt_detail) {
            label_resp.on_hover_text(tip);
        }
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

fn paint_attention_titlebar_pill(
    ui: &Ui,
    bar: Rect,
    right_edge: f32,
    word: &str,
    attention: Attention,
) -> Option<Rect> {
    let tint = attention_pill_color(attention);
    let font = FontId::proportional(10.0);
    let painter = ui.painter_at(bar);
    let galley = painter.layout_no_wrap(word.to_owned(), font.clone(), tint);
    let width = galley.size().x + 18.0;
    let left = right_edge - width;
    if left < bar.min.x + 64.0 || right_edge <= left + 18.0 {
        return None;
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
    Some(pill)
}

pub(super) struct CachedSyncLink {
    pub(super) targets: SyncLinkTargets,
    pub(super) label: String,
    pub(super) tooltip: String,
    pub(super) cached_galley: Option<(u32, Color32, Arc<egui::Galley>)>,
}

pub(super) enum SyncLinkTargets {
    Owner(PanelId),
    Owned(Vec<PanelId>),
}

fn truncate_pill_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Panel".to_owned();
    }
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
