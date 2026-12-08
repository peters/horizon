//! Mirrored panel remote attention state, sidebar Threads integration, titlebar/border attention overlays,
//! and the View & approve prompt approval bar.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use egui::{Color32, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke, StrokeKind, Ui};
use horizon_core::agent_work::{AgentBrief, BlockedCause};
use horizon_core::sync::{SyncDeviceRole, SyncPanelSummary, SyncPromptAction};
use horizon_core::{
    Attention, Config, OpenPanelThread, OpenThreadInput, PanelId, SYNC_PROMPT_LABEL_PERMISSION,
    SYNC_PROMPT_LABEL_QUESTION, ThreadWorkspace, agent_task_title,
};

use super::ui::origin_display_text;
use super::{NOTICE_TTL, SyncController};
use crate::app::HorizonApp;
use crate::app::panel_chrome::{
    HeadToolStyle, LINKED_MAX_TEXT_WIDTH, MirrorHeadInput, MirrorHeadLayout, MirrorItemSlot, ORIGIN_MAX_TEXT_WIDTH,
    PANEL_CORNER_RADIUS, PanelHead, TOOL_FONT_SIZE, TOOL_PAD_X, UPLOAD_MAX_TEXT_WIDTH, head_tool_word_color,
    paint_head_tool_galley, paint_link_glyph,
};
use crate::theme;

const LINKED_PILL_MAX_LABEL_CHARS: usize = 18;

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
    pub(in crate::app) fn prompt_reply_draft_mut(&mut self, id: PanelId) -> &mut String {
        self.prompt_replies.entry(id).or_default()
    }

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
        let word = truncate_pill_label(title, LINKED_PILL_MAX_LABEL_CHARS);
        let label = format!("← {word}");
        let tooltip = format!("Driven by {title} — click to jump");
        let cached_galley = self.reuse_link_galley(child_pid, &word);
        CachedSyncLink {
            targets: SyncLinkTargets::Owner(owner_pid),
            word,
            label,
            tooltip,
            cached_galley,
        }
    }

    fn build_owned_link_entry(&self, owner_pid: PanelId, child_ids: Vec<PanelId>) -> CachedSyncLink {
        let (word, label, tooltip) = if let [only_id] = child_ids.as_slice() {
            let title = self.remote_panel_display_name(*only_id);
            let word = truncate_pill_label(title, LINKED_PILL_MAX_LABEL_CHARS);
            let label = format!("→ {word}");
            (word, label, format!("Driving {title} — click to jump"))
        } else {
            let names: Vec<&str> = child_ids
                .iter()
                .map(|&pid| self.remote_panel_display_name(pid))
                .collect();
            let word = format!("{} linked", child_ids.len());
            let label = format!("→ {word}");
            (word, label, format!("Driving {} — click to choose", names.join(", ")))
        };
        let cached_galley = self.reuse_link_galley(owner_pid, &word);
        CachedSyncLink {
            targets: SyncLinkTargets::Owned(child_ids),
            word,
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

    fn reuse_link_galley(&self, pid: PanelId, word: &str) -> Option<(u64, u32, Color32, Arc<egui::Galley>)> {
        self.owner_links
            .get(&pid)
            .filter(|prev| prev.word == word)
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

    /// Measures mirrored head inputs for `HeadLayout`. Returns `None` with zero
    /// allocations or text layout for local (non-mirrored) panels.
    pub(in crate::app) fn prepare_mirror_head_input(&mut self, ui: &Ui, id: PanelId) -> Option<MirrorHeadInput> {
        if !self.sync.is_mirror_panel(id) {
            return None;
        }
        self.sync.rebuild_owner_links_if_dirty();
        let painter = ui.painter();
        let font = FontId::proportional(TOOL_FONT_SIZE);

        let (origin_text_width, online) = match self.sync.origins.get(&id) {
            Some((_, chip_text, online)) => {
                let display = origin_display_text(chip_text);
                let width = painter
                    .layout_no_wrap(display.to_owned(), font.clone(), theme::FG_SOFT())
                    .size()
                    .x
                    .ceil()
                    .min(ORIGIN_MAX_TEXT_WIDTH);
                (Some(width), *online)
            }
            None => (None, false),
        };

        let is_terminal = self.board.panel(id).is_some_and(|panel| panel.terminal().is_some());
        let fit_fitted =
            (online && is_terminal && self.template_config.sync.effective_device_role() == SyncDeviceRole::Full)
                .then(|| self.sync.is_away_panel_fitted(id));

        let upload_text_width = self.mirror_upload_head_status(id).map(|(text, _)| {
            painter
                .layout_no_wrap(text, font.clone(), theme::FG_SOFT())
                .size()
                .x
                .ceil()
                .min(UPLOAD_MAX_TEXT_WIDTH)
        });

        let linked_text_width = if self.sync.owner_links.is_empty() {
            None
        } else {
            let word_color = head_tool_word_color(theme::PALETTE_CYAN());
            self.sync.owner_links.get_mut(&id).map(|entry| {
                let galley = entry.word_galley(painter, word_color);
                galley.size().x.ceil().min(LINKED_MAX_TEXT_WIDTH)
            })
        };

        Some(MirrorHeadInput {
            origin_text_width,
            fit_fitted,
            upload_text_width,
            linked_text_width,
        })
    }

    /// Paints the mirror origin, Fit tool, mirrored attention border accent,
    /// upload status, and clickable linked-panel tool for synced mirror panels (`SYNC-42`, `SYNC-58`).
    pub(in crate::app) fn paint_sync_panel_overlays(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        panel_rect: Rect,
        head: PanelHead,
        mirror: MirrorHeadLayout,
    ) {
        self.paint_sync_origin_chip(ui, id, head.row1, mirror.origin, mirror.fit);
        let Some(remote) = self.sync.remote_state(id) else {
            return;
        };
        if !remote.exited
            && let Some(border_color) = attention_border_color(remote.attention)
        {
            let painter = ui.painter_at(panel_rect.expand(2.0));
            painter.rect_stroke(
                panel_rect,
                CornerRadius::same(PANEL_CORNER_RADIUS),
                Stroke::new(2.0, theme::alpha(border_color, 210)),
                StrokeKind::Outside,
            );
        }
        self.paint_mirror_upload_chip(ui, id, head, mirror.upload);
        if let Some(slot) = mirror.linked {
            self.paint_sync_linked_pill(ui, id, head.row1, slot);
        }
    }

    fn paint_sync_linked_pill(&mut self, ui: &mut Ui, id: PanelId, bar: Rect, slot: MirrorItemSlot) {
        self.sync.rebuild_owner_links_if_dirty();
        if self.sync.owner_links.is_empty() {
            return;
        }
        let tint = theme::PALETTE_CYAN();
        let word_color = head_tool_word_color(tint);
        let (galley, points_left) = {
            let Some(entry) = self.sync.owner_links.get_mut(&id) else {
                return;
            };
            let galley = entry.word_galley(ui.painter(), word_color);
            (galley, matches!(entry.targets, SyncLinkTargets::Owner(_)))
        };
        let sense = if self.canvas_pan_input_claimed {
            Sense::hover()
        } else {
            Sense::click()
        };
        let resp = ui
            .interact(slot.rect, ui.make_persistent_id(("sync_link_btn", id.0)), sense)
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = resp.hovered();
        if let Some(entry) = self.sync.owner_links.get(&id) {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, entry.label.clone()));
            if hovered {
                resp.clone().on_hover_text(entry.tooltip.as_str());
            }
        }
        let bg_fill = hovered.then(|| theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08));
        paint_head_tool_galley(
            &ui.painter_at(bar),
            slot.rect,
            HeadToolStyle {
                scale: 1.0,
                pad_x: TOOL_PAD_X,
                show_word: slot.show_word,
                bg_fill,
                glyph_color: tint,
                word_color,
            },
            Some(galley),
            |painter, rect, color| paint_link_glyph(painter, rect, points_left, color),
        );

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

    /// Renders the compact prompt approval bar inside a panel when it has an
    /// active prompt, delegating to the unified desktop prompt bar.
    #[cfg(test)]
    pub(in crate::app) fn render_sync_prompt_bar(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        interactive: bool,
    ) -> SyncPromptBarOutcome {
        let height = self.panel_prompt_bar_height(id);
        if height <= 0.0 {
            return SyncPromptBarOutcome::default();
        }
        let (bar_rect, _) = ui.allocate_exact_size(egui::Vec2::new(ui.available_width(), height), Sense::hover());
        self.render_panel_prompt_bar(ui, id, bar_rect, interactive, 0.0, true)
    }

    pub(in crate::app) fn dispatch_sync_prompt_action(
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

pub(in crate::app) fn format_prompt_detail_tooltip(tool: &str, detail: &str) -> Option<String> {
    let tool = tool.trim();
    let detail = detail.trim();
    match (tool.is_empty(), detail.is_empty()) {
        (true, true) => None,
        (true, false) => Some(detail.to_owned()),
        (false, true) => Some(tool.to_owned()),
        (false, false) => Some(format!("{tool}: {detail}")),
    }
}

fn attention_border_color(attention: Attention) -> Option<Color32> {
    match attention {
        Attention::NeedsYou => Some(theme::PALETTE_YELLOW()),
        Attention::Done => Some(theme::ACCENT()),
        Attention::Idle | Attention::Working | Attention::Background => None,
    }
}

pub(super) struct CachedSyncLink {
    pub(super) targets: SyncLinkTargets,
    pub(super) word: String,
    pub(super) label: String,
    pub(super) tooltip: String,
    pub(super) cached_galley: Option<(u64, u32, Color32, Arc<egui::Galley>)>,
}

impl CachedSyncLink {
    /// The laid-out word of the link, not wider than its slot in the head. It
    /// is kept until the font atlas, the display scale or the colour changes.
    pub(super) fn word_galley(&mut self, painter: &egui::Painter, word_color: Color32) -> Arc<egui::Galley> {
        let atlas_epoch = crate::typeface::font_atlas_epoch(painter.ctx());
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        match &self.cached_galley {
            Some((epoch, bits, color, galley))
                if *epoch == atlas_epoch && *bits == ppp_bits && *color == word_color =>
            {
                Arc::clone(galley)
            }
            _ => {
                // The head layout gives the word at most `LINKED_MAX_TEXT_WIDTH`,
                // so a longer word ends with an ellipsis and stays in its slot.
                let mut job = crate::text::single_line_job(LINKED_MAX_TEXT_WIDTH);
                let font = FontId::proportional(TOOL_FONT_SIZE);
                job.append(&self.word, 0.0, egui::TextFormat::simple(font, word_color));
                let laid = painter.layout_job(job);
                self.cached_galley = Some((atlas_epoch, ppp_bits, word_color, Arc::clone(&laid)));
                laid
            }
        }
    }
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
