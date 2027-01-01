//! Panel Goal line, cached single-line text galleys, waiting outline, and the
//! unified bottom prompt bar shared by local agent panels and away mirror
//! panels.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use egui::{
    Align, Color32, CornerRadius, FontId, Id, Key, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit,
    Ui, UiBuilder, Vec2,
};
use horizon_core::agent_work::BlockedCause;
use horizon_core::sync::{PROMPT_SUBMIT_ENTER_DELAY, SyncActivePrompt, SyncPromptAction, split_prompt_submit_bytes};
use horizon_core::{Config, PanelId, SYNC_PROMPT_LABEL_INPUT, TitlePermission};

use crate::app::HorizonApp;
use crate::app::sync::prompt::{SyncPromptBarOutcome, format_prompt_detail_tooltip};
use crate::text::single_line_label_job;
use crate::theme;

mod first_id;
mod kept_page;
mod local_permission;
mod screen_row;

/// Height of the single-line `Goal` strip directly under the panel title bar.
pub(in crate::app) const GOAL_LINE_HEIGHT: f32 = 26.0;
/// Height of the bottom prompt bar for permission prompts (text + Deny + Allow).
pub(in crate::app) const PERMISSION_PROMPT_BAR_HEIGHT: f32 = 46.0;
/// Height of the bottom prompt bar for questions or free-text replies.
pub(in crate::app) const REPLY_PROMPT_BAR_HEIGHT: f32 = 66.0;

const GOAL_LABEL_TEXT: &str = "Goal";
const GOAL_FONT_SIZE: f32 = 12.5;
const GOAL_HORIZONTAL_PAD: f32 = 12.0;
const GOAL_LABEL_GAP: f32 = 8.0;

const PROMPT_FONT_SIZE: f32 = 12.5;
const PROMPT_HORIZONTAL_PAD: f32 = 12.0;
const PROMPT_BUTTON_HEIGHT: f32 = 28.0;
const PROMPT_BUTTON_GAP: f32 = 8.0;
const PROMPT_ALLOW_WIDTH: f32 = 60.0;
const PROMPT_DENY_WIDTH: f32 = 56.0;
const PROMPT_SEND_BUTTON_WIDTH: f32 = 52.0;

#[derive(Clone, Copy)]
struct ReplyScale {
    controls: f32,
    rows: f32,
}

/// Which controls the bottom prompt bar renders for a waiting panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum PromptBarControls {
    /// Permission prompt with Deny and Allow buttons.
    PermissionButtons,
    /// The composer is visible. Keep the detail and its full tooltip.
    ReplyDetail,
    /// Question or free-text prompt with the Reply input and Send button.
    ReplyField,
}

/// Decides whether the prompt bar shows Allow/Deny buttons or the reply field.
///
/// Desktop shows Allow/Deny for every permission prompt (harmless or not) that
/// has approve/reject bytes on the shared prompt-action path. Questions and
/// generic waiting prompts use the reply field.
#[must_use]
pub(in crate::app) const fn prompt_bar_controls(
    cause: Option<BlockedCause>,
    has_approve_reject_bytes: bool,
) -> PromptBarControls {
    match cause {
        Some(BlockedCause::Permission) if has_approve_reject_bytes => PromptBarControls::PermissionButtons,
        _ => PromptBarControls::ReplyField,
    }
}

#[must_use]
pub(in crate::app) const fn prompt_bar_height(controls: PromptBarControls) -> f32 {
    match controls {
        PromptBarControls::PermissionButtons => PERMISSION_PROMPT_BAR_HEIGHT,
        PromptBarControls::ReplyField => REPLY_PROMPT_BAR_HEIGHT,
        PromptBarControls::ReplyDetail => 32.0,
    }
}

/// Picks the single-line plain text shown at the left of the prompt bar.
#[must_use]
pub(in crate::app) fn prompt_display_text<'a>(detail: &'a str, label: &'a str) -> &'a str {
    if let Some(first_line) = detail.lines().map(str::trim).find(|line| !line.is_empty()) {
        return first_line;
    }
    let trimmed_label = label.trim();
    if trimmed_label.is_empty() {
        SYNC_PROMPT_LABEL_INPUT
    } else {
        trimmed_label
    }
}

/// Slot key for cached single-line brief/prompt galleys per panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::app) enum BriefLineSlot {
    Goal,
    PromptText,
}

/// Cache key for a single-line truncated panel galley.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct BriefGalleyKey {
    pub(in crate::app) text: String,
    pub(in crate::app) max_width_px: u32,
    pub(in crate::app) ppp_bits: u32,
    pub(in crate::app) font_size_bits: u32,
    pub(in crate::app) color: Color32,
}

impl BriefGalleyKey {
    #[must_use]
    pub(in crate::app) fn matches(
        &self,
        text: &str,
        max_width_px: u32,
        ppp_bits: u32,
        font_size_bits: u32,
        color: Color32,
    ) -> bool {
        self.max_width_px == max_width_px
            && self.ppp_bits == ppp_bits
            && self.font_size_bits == font_size_bits
            && self.color == color
            && self.text == text
    }
}

struct CachedLineGalley {
    key: BriefGalleyKey,
    galley: Arc<egui::Galley>,
}

/// Per-panel galley cache for Goal lines and prompt-bar text so idle and
/// pointer-only frames avoid per-frame string building and text layout.
#[derive(Default)]
pub(in crate::app) struct PanelBriefGalleyCache {
    atlas_epoch: u64,
    screen_rows: HashMap<PanelId, Option<Instant>>,
    first_ids: HashMap<PanelId, first_id::FirstId>,
    entries: HashMap<(PanelId, BriefLineSlot), CachedLineGalley>,
    goal_label: Option<((u32, u32, Color32), Arc<egui::Galley>)>,
}

/// Layout parameters for one cached single-line brief or prompt galley.
#[derive(Clone, Copy)]
pub(in crate::app) struct BriefLineSpec<'a> {
    pub(in crate::app) panel_id: PanelId,
    pub(in crate::app) slot: BriefLineSlot,
    pub(in crate::app) text: &'a str,
    pub(in crate::app) font_size: f32,
    pub(in crate::app) color: Color32,
    pub(in crate::app) max_width: f32,
}

impl PanelBriefGalleyCache {
    fn sync_atlas_epoch(&mut self, ctx: &egui::Context) {
        let epoch = crate::typeface::font_atlas_epoch(ctx);
        if self.atlas_epoch != epoch {
            self.entries.clear();
            self.goal_label = None;
            self.atlas_epoch = epoch;
        }
    }

    pub(in crate::app) fn remove_panel(&mut self, panel_id: PanelId) {
        self.entries.remove(&(panel_id, BriefLineSlot::Goal));
        self.entries.remove(&(panel_id, BriefLineSlot::PromptText));
        self.screen_rows.remove(&panel_id);
        self.first_ids.remove(&panel_id);
    }

    fn goal_label_galley(&mut self, ui: &Ui, color: Color32, boost: f32) -> Arc<egui::Galley> {
        self.sync_atlas_epoch(ui.ctx());
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let font_size = GOAL_FONT_SIZE * boost;
        let size_bits = font_size.to_bits();
        if let Some(((cached_ppp, cached_size, cached_color), galley)) = &self.goal_label
            && *cached_ppp == ppp_bits
            && *cached_size == size_bits
            && *cached_color == color
        {
            return Arc::clone(galley);
        }
        let font = FontId::proportional(font_size);
        let galley = ui.painter().layout_no_wrap(GOAL_LABEL_TEXT.to_owned(), font, color);
        self.goal_label = Some(((ppp_bits, size_bits, color), Arc::clone(&galley)));
        galley
    }

    pub(in crate::app) fn layout_line(&mut self, ui: &Ui, spec: BriefLineSpec<'_>) -> Arc<egui::Galley> {
        self.sync_atlas_epoch(ui.ctx());
        let max_width_px = quantize_width_px(spec.max_width);
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let font_size_bits = spec.font_size.to_bits();
        if let Some(cached) = self.entries.get(&(spec.panel_id, spec.slot))
            && cached
                .key
                .matches(spec.text, max_width_px, ppp_bits, font_size_bits, spec.color)
        {
            return Arc::clone(&cached.galley);
        }
        let font = FontId::proportional(spec.font_size);
        let job = single_line_label_job(spec.text, &font, spec.color, spec.max_width.max(0.0));
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        self.entries.insert(
            (spec.panel_id, spec.slot),
            CachedLineGalley {
                key: BriefGalleyKey {
                    text: spec.text.to_owned(),
                    max_width_px,
                    ppp_bits,
                    font_size_bits,
                    color: spec.color,
                },
                galley: Arc::clone(&galley),
            },
        );
        galley
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize_width_px(width: f32) -> u32 {
    if !width.is_finite() || width <= 0.0 {
        0
    } else {
        width.clamp(0.0, 65_535.0).round() as u32
    }
}

pub(super) fn prompt_reply_id(panel_id: PanelId) -> Id {
    Id::unique(("sync_prompt_reply", panel_id.0))
}

/// Active prompt state for either a local agent panel or an away mirror panel.
pub(in crate::app) struct PanelPromptState {
    pub(in crate::app) prompt_id: String,
    pub(in crate::app) label: String,
    pub(in crate::app) detail: String,
    pub(in crate::app) tool: String,
    pub(in crate::app) controls: PromptBarControls,
    pub(in crate::app) view_only: bool,
    pub(in crate::app) target: PromptDispatchTarget,
}

pub(in crate::app) enum PromptDispatchTarget {
    Local(SyncActivePrompt),
    Remote {
        node_id: String,
        remote_panel_id: String,
        connection: Option<u64>,
    },
}

/// Paints the yellow outline around a local panel waiting for user input.
pub(in crate::app) fn paint_waiting_panel_outline(ui: &Ui, panel_rect: Rect) {
    let painter = ui.painter_at(panel_rect.expand(2.0));
    painter.rect_stroke(
        panel_rect,
        CornerRadius::same(super::super::panel_chrome::PANEL_CORNER_RADIUS),
        Stroke::new(1.5, theme::alpha(theme::PALETTE_YELLOW(), 210)),
        StrokeKind::Outside,
    );
}

impl HorizonApp {
    /// Returns the Goal line height (`0.0` when the panel has no Goal).
    pub(in crate::app) fn panel_goal_height(&self, panel: &horizon_core::Panel) -> f32 {
        if self.panel_brief(panel).is_some_and(|brief| !brief.goal.is_empty()) {
            GOAL_LINE_HEIGHT
        } else {
            0.0
        }
    }

    pub(in crate::app) fn prompt_input_clear(&self, id: PanelId) -> bool {
        !self.has_pending_model_switch(id)
            && !self.delayed_composer_writes.has_pending_for_panel(id)
            && !self.pending_prompt_submits.iter().any(|(panel, _, _)| *panel == id)
    }

    fn mirror_conversation_panel(&self, panel_id: PanelId) -> Option<&horizon_core::Panel> {
        self.board.panel(panel_id).filter(|panel| {
            self.template_config.features.conversation_view
                && panel.sync_placeholder().is_none()
                && panel.effective_view(true) == horizon_core::PanelView::Conversation
        })
    }

    fn mirror_reply_controls(&self, panel_id: PanelId, view_only: bool, detail: &str) -> Option<PromptBarControls> {
        let Some(panel) = self.mirror_conversation_panel(panel_id) else {
            return Some(PromptBarControls::ReplyField);
        };
        let input = super::conversation_body::current_conversation_input(panel, &self.sync, panel_id);
        if input.inactive == Some(horizon_core::PanelAgentState::Exited) {
            return None;
        }
        let composer_visible = input.document.is_some()
            || self.shows_page_after_a_miss(panel)
            || self
                .panel_render_caches
                .conversation_composers
                .get(&panel_id)
                .is_some_and(|composer| composer.stays_docked_in_fallback(true, false));
        if view_only || !composer_visible {
            return Some(PromptBarControls::ReplyField);
        }
        (!detail.trim().is_empty()).then_some(PromptBarControls::ReplyDetail)
    }

    /// Resolves the active prompt state for a local agent panel or away mirror
    /// panel, if it is currently waiting for user action.
    pub(in crate::app) fn panel_prompt_state(&self, panel_id: PanelId) -> Option<PanelPromptState> {
        if self
            .board
            .panel(panel_id)
            .is_some_and(local_permission::asks_on_own_screen)
        {
            return None;
        }
        if let Some(remote) = self.sync.remote_state(panel_id) {
            if remote.exited || remote.active_prompt_id.is_empty() {
                return None;
            }
            let connection = if TitlePermission::recognizes_id(&remote.active_prompt_id) {
                if !self.prompt_input_clear(panel_id) {
                    return None;
                }
                Some(self.sync.subscriber()?.screen_prompt_connection(
                    &remote.node_id,
                    &remote.remote_panel_id,
                    &remote.active_prompt_id,
                )?)
            } else {
                None
            };
            let cause = remote.blocked_cause();
            let view_only = self.sync.is_mirror_input_blocked(panel_id);
            // The home sends no prompt bytes. It gives a recognized screen its own prompt ID.
            let has_keys = connection.is_some()
                || self
                    .board
                    .panel(panel_id)
                    .is_some_and(|panel| horizon_core::permission_keys_are_known(panel.kind));
            let mut controls = prompt_bar_controls(cause, has_keys);
            if controls == PromptBarControls::ReplyField {
                controls = self.mirror_reply_controls(panel_id, view_only, &remote.prompt_detail)?;
            }
            let label = if remote.active_prompt_label.trim().is_empty() {
                SYNC_PROMPT_LABEL_INPUT.to_owned()
            } else {
                remote.active_prompt_label.clone()
            };
            return Some(PanelPromptState {
                prompt_id: remote.active_prompt_id.clone(),
                label,
                detail: remote.prompt_detail.clone(),
                tool: remote.prompt_tool.clone(),
                controls,
                view_only,
                target: PromptDispatchTarget::Remote {
                    node_id: remote.node_id.clone(),
                    remote_panel_id: remote.remote_panel_id.clone(),
                    connection,
                },
            });
        }

        let panel = self.board.panel(panel_id)?;
        if !panel.kind.is_agent() || panel.child_exited() || panel.terminal().is_none() {
            return None;
        }
        if self.template_config.features.conversation_view
            && panel.effective_view(true) == horizon_core::PanelView::Conversation
            && (panel.conversation().current()).is_some_and(|doc| doc.has_conversation_form)
        {
            return None;
        }
        let (attention, since_ms) = self.panel_attention_and_since(panel);
        if !self.panel_waits_for_input(panel, attention) {
            return None;
        }
        let source = self.attention.board();
        let cause = source.needs_you_cause(&panel.local_id);
        let title_wait = source.waits_on_title(&panel.local_id);
        let active_prompt = if title_wait {
            let approval = self.published_title_permission(panel)?;
            if !approval.is_current(panel.terminal()?) {
                return None;
            }
            approval.prompt()
        } else {
            let since_u64 = u64::try_from(since_ms.max(0)).unwrap_or(0);
            let number = source.prompt_number(&panel.local_id);
            Config::sync_active_prompt_for_attention(panel.kind, &panel.local_id, since_u64, number, cause)
        };
        let has_bytes = !active_prompt.approve_bytes.is_empty() && !active_prompt.reject_bytes.is_empty();
        let controls = prompt_bar_controls(cause, has_bytes);
        let (detail, tool) = self
            .attention
            .prompt_detail(&panel.local_id)
            .filter(|_| !title_wait)
            .map_or((String::new(), String::new()), |d| (d.detail.clone(), d.tool.clone()));
        Some(PanelPromptState {
            prompt_id: active_prompt.prompt_id.clone(),
            label: active_prompt.label.clone(),
            detail,
            tool,
            controls,
            view_only: false,
            target: PromptDispatchTarget::Local(active_prompt),
        })
    }

    /// Includes the empty space of a just-withdrawn screen decision.
    pub(in crate::app) fn panel_prompt_bar_height(&self, panel_id: PanelId) -> f32 {
        if let Some(state) = self.panel_prompt_state(panel_id) {
            prompt_bar_height(state.controls)
        } else if self
            .panel_render_caches
            .brief_galleys
            .screen_rows
            .contains_key(&panel_id)
        {
            PERMISSION_PROMPT_BAR_HEIGHT
        } else {
            0.0
        }
    }

    /// Paints the single-line `Goal` strip directly under the title bar.
    pub(in crate::app) fn render_panel_goal_line(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        goal_rect: Rect,
        boost: f32,
    ) {
        let Some(goal) = self
            .board
            .panel(panel_id)
            .and_then(|panel| self.panel_brief(panel))
            .map(|brief| brief.goal.clone())
            .filter(|goal| !goal.is_empty())
        else {
            return;
        };

        let boost = horizon_core::sanitize_chrome_boost(boost);
        let painter = ui.painter_at(goal_rect);
        painter.line_segment(
            [
                Pos2::new(goal_rect.min.x, goal_rect.max.y),
                Pos2::new(goal_rect.max.x, goal_rect.max.y),
            ],
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
        );

        let label_galley = self
            .panel_render_caches
            .brief_galleys
            .goal_label_galley(ui, theme::FG_DIM(), boost);
        let pad_x = GOAL_HORIZONTAL_PAD * boost;
        let label_x = goal_rect.min.x + pad_x;
        let center_y = goal_rect.center().y;
        let text_x = label_x + label_galley.size().x + GOAL_LABEL_GAP * boost;
        let max_text_width = (goal_rect.max.x - pad_x - text_x).max(0.0);
        let text_galley = self.panel_render_caches.brief_galleys.layout_line(
            ui,
            BriefLineSpec {
                panel_id,
                slot: BriefLineSlot::Goal,
                text: &goal,
                font_size: GOAL_FONT_SIZE * boost,
                color: theme::FG_SOFT(),
                max_width: max_text_width,
            },
        );

        painter.galley(
            Pos2::new(label_x, center_y - label_galley.size().y * 0.5),
            label_galley,
            Color32::TRANSPARENT,
        );
        painter.galley(
            Pos2::new(text_x, center_y - text_galley.size().y * 0.5),
            text_galley,
            Color32::TRANSPARENT,
        );

        let resp = ui.interact(
            goal_rect,
            ui.make_persistent_id(("panel_goal_line", panel_id.0)),
            Sense::hover(),
        );
        if resp.hovered() {
            resp.on_hover_text(goal);
        }
    }

    /// Renders the unified bottom prompt bar inside `bar_rect` for either a
    /// local waiting agent panel or an away mirror panel.
    #[expect(clippy::too_many_arguments, reason = "panel prompt bar entry point")]
    pub(in crate::app) fn render_panel_prompt_bar(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        bar_rect: Rect,
        interactive: bool,
        right_clearance: f32,
        boost: f32,
        fullscreen: bool,
    ) -> SyncPromptBarOutcome {
        let Some(state) = self.panel_prompt_state(panel_id) else {
            // A row that goes away changes the size of the terminal. The program draws its open menu again after each
            // change, so the row keeps its place while the program waits.
            let waits = self
                .board
                .panel(panel_id)
                .is_some_and(|panel| self.attention.board().waits_on_title(&panel.local_id));
            self.panel_render_caches
                .brief_galleys
                .keep_empty_screen_row(ui, panel_id, bar_rect, waits);
            return SyncPromptBarOutcome::default();
        };
        let rows = &mut self.panel_render_caches.brief_galleys.screen_rows;
        if TitlePermission::recognizes_id(&state.prompt_id) {
            rows.insert(panel_id, None);
        } else {
            rows.remove(&panel_id);
        }

        // The first key on the fallback frame belongs to the previously
        // focused composer. It may keep the field docked (CONV-102).
        if state.controls == PromptBarControls::ReplyField
            && !state.view_only
            && matches!(state.target, PromptDispatchTarget::Remote { .. })
            && self.mirror_conversation_panel(panel_id).is_some()
            && self
                .panel_render_caches
                .conversation_composers
                .get(&panel_id)
                .is_some_and(|composer| composer.has_focus(ui.ctx()))
        {
            ui.ctx().request_repaint();
            return SyncPromptBarOutcome::default();
        }
        let boost = horizon_core::sanitize_chrome_boost(boost);
        let fill = theme::blend(theme::BG_ELEVATED(), theme::PALETTE_YELLOW(), 0.08);
        let corner = if fullscreen {
            CornerRadius::same(8)
        } else {
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 16,
                se: 16,
            }
        };
        let painter = ui.painter_at(bar_rect);
        painter.rect_filled(bar_rect, corner, fill);
        painter.line_segment(
            [bar_rect.left_top(), bar_rect.right_top()],
            Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 120)),
        );

        // The small mirrored question gives up vertical padding first.
        // Keep the text, edit width and click targets at the user's zoom.
        let row_boost = boost;
        let boost = if !fullscreen && state.view_only && state.controls == PromptBarControls::ReplyField {
            self.panel_chrome_boost()
        } else {
            row_boost
        };
        let pad_x = PROMPT_HORIZONTAL_PAD * boost;
        let pad_y = 6.0 * row_boost;
        let right_pad = pad_x.max(right_clearance);
        let inner = Rect::from_min_max(
            Pos2::new(bar_rect.min.x + pad_x, bar_rect.min.y + pad_y),
            Pos2::new(
                (bar_rect.max.x - right_pad).max(bar_rect.min.x + pad_x),
                bar_rect.max.y - pad_y,
            ),
        );

        let (pending_action, outcome) = match state.controls {
            PromptBarControls::PermissionButtons => {
                self.render_permission_prompt_row(ui, panel_id, inner, &state, boost, interactive)
            }
            PromptBarControls::ReplyField | PromptBarControls::ReplyDetail => self.render_reply_prompt_rows(
                ui,
                panel_id,
                inner,
                &state,
                ReplyScale {
                    controls: boost,
                    rows: row_boost,
                },
                interactive,
            ),
        };

        if let Some(action) = pending_action {
            self.dispatch_panel_prompt_action(panel_id, state.target, action, ui.ctx());
        }
        outcome
    }

    fn render_permission_prompt_row(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        inner: Rect,
        state: &PanelPromptState,
        boost: f32,
        interactive: bool,
    ) -> (Option<SyncPromptAction>, SyncPromptBarOutcome) {
        let mut pending_action = None;
        let mut outcome = SyncPromptBarOutcome::default();

        let deny_w = PROMPT_DENY_WIDTH * boost;
        let allow_w = PROMPT_ALLOW_WIDTH * boost;
        let btn_gap = PROMPT_BUTTON_GAP * boost;
        let btn_h = PROMPT_BUTTON_HEIGHT * boost;
        let buttons_width = deny_w + btn_gap + allow_w;
        let text_right = (inner.max.x - buttons_width - 10.0 * boost).max(inner.min.x);
        let text_rect = Rect::from_min_max(inner.min, Pos2::new(text_right, inner.max.y));

        let display_text = prompt_display_text(&state.detail, &state.label);
        let galley = self.panel_render_caches.brief_galleys.layout_line(
            ui,
            BriefLineSpec {
                panel_id,
                slot: BriefLineSlot::PromptText,
                text: display_text,
                font_size: PROMPT_FONT_SIZE * boost,
                color: theme::FG(),
                max_width: text_rect.width(),
            },
        );
        let elided = galley.elided;
        let text_pos = Pos2::new(text_rect.min.x, text_rect.center().y - galley.size().y * 0.5);
        ui.painter_at(text_rect).galley(text_pos, galley, Color32::TRANSPARENT);

        let text_resp = ui.interact(
            text_rect,
            ui.make_persistent_id(("panel_prompt_text", panel_id.0)),
            Sense::hover(),
        );
        if text_resp.hovered()
            && let Some(tip) = prompt_hover_tooltip(&state.tool, &state.detail, display_text, elided, state.view_only)
        {
            text_resp.on_hover_text(tip);
        }

        let button_y = inner.center().y - btn_h * 0.5;
        let allow_rect = Rect::from_min_size(Pos2::new(inner.max.x - allow_w, button_y), Vec2::new(allow_w, btn_h));
        let deny_rect = Rect::from_min_size(
            Pos2::new(allow_rect.min.x - btn_gap - deny_w, button_y),
            Vec2::new(deny_w, btn_h),
        );

        let btn_font_size = 12.5 * boost;
        let deny_btn = egui::Button::new(RichText::new("Deny").size(btn_font_size).strong().color(theme::FG()))
            .fill(theme::PANEL_BG_ALT())
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
            .corner_radius(CornerRadius::same(8));
        let connection = match &state.target {
            PromptDispatchTarget::Remote { connection, .. } => *connection,
            PromptDispatchTarget::Local(_) => None,
        };
        let deny_resp = ui
            .scope_builder(
                UiBuilder::new()
                    .id_salt(("deny", &state.prompt_id, connection))
                    .max_rect(deny_rect),
                |ui| {
                    ui.add_enabled_ui(interactive, |ui| ui.add_sized(deny_rect.size(), deny_btn))
                        .inner
                },
            )
            .inner;
        if deny_resp.clicked() {
            deny_resp.surrender_focus();
            pending_action = Some(SyncPromptAction::reject(&state.prompt_id));
            outcome.interacted = true;
            outcome.consumed_keyboard = true;
        }

        let allow_btn = egui::Button::new(RichText::new("Allow").size(btn_font_size).strong().color(theme::BG()))
            .fill(theme::PALETTE_YELLOW())
            .corner_radius(CornerRadius::same(8));
        let allow_resp = ui
            .scope_builder(
                UiBuilder::new()
                    .id_salt(("allow", &state.prompt_id, connection))
                    .max_rect(allow_rect),
                |ui| {
                    ui.add_enabled_ui(interactive, |ui| ui.add_sized(allow_rect.size(), allow_btn))
                        .inner
                },
            )
            .inner;
        if allow_resp.clicked() {
            allow_resp.surrender_focus();
            pending_action = Some(SyncPromptAction::approve(&state.prompt_id));
            outcome.interacted = true;
            outcome.consumed_keyboard = true;
        }

        (pending_action, outcome)
    }

    fn render_reply_prompt_header(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        inner: Rect,
        state: &PanelPromptState,
        scale: ReplyScale,
    ) -> Rect {
        let boost = scale.controls;
        let display_text = prompt_display_text(&state.detail, &state.label);
        let header_height = 20.0 * scale.rows;
        let header_rect = Rect::from_min_max(inner.min, Pos2::new(inner.max.x, inner.min.y + header_height));

        let dot_center = Pos2::new(header_rect.min.x + 4.0 * boost, header_rect.center().y);
        ui.painter_at(header_rect)
            .circle_filled(dot_center, 3.2 * boost, theme::PALETTE_YELLOW());
        let text_x = header_rect.min.x + 14.0 * boost;
        let view_only_reserve = if state.view_only { 92.0 * boost } else { 0.0 };
        let text_max_w = (header_rect.max.x - view_only_reserve - text_x).max(0.0);
        let galley = self.panel_render_caches.brief_galleys.layout_line(
            ui,
            BriefLineSpec {
                panel_id,
                slot: BriefLineSlot::PromptText,
                text: display_text,
                font_size: 11.5 * boost,
                color: theme::FG(),
                max_width: text_max_w,
            },
        );
        let elided = galley.elided;
        ui.painter_at(header_rect).galley(
            Pos2::new(text_x, header_rect.center().y - galley.size().y * 0.5),
            galley,
            Color32::TRANSPARENT,
        );
        let text_rect = Rect::from_min_max(
            Pos2::new(text_x, header_rect.min.y),
            Pos2::new(text_x + text_max_w, header_rect.max.y),
        );
        let text_resp = ui.interact(
            text_rect,
            ui.make_persistent_id(("panel_prompt_header", panel_id.0)),
            Sense::hover(),
        );
        if text_resp.hovered()
            && let Some(tip) = prompt_hover_tooltip(&state.tool, &state.detail, display_text, elided, false)
        {
            text_resp.on_hover_text(tip);
        }
        if state.view_only {
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(header_rect)
                    .layout(Layout::right_to_left(Align::Center)),
                |ui| {
                    ui.label(
                        RichText::new("View & approve")
                            .size(11.0 * boost)
                            .color(theme::FG_DIM()),
                    );
                },
            );
        }

        header_rect
    }

    fn render_reply_prompt_rows(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        inner: Rect,
        state: &PanelPromptState,
        scale: ReplyScale,
        interactive: bool,
    ) -> (Option<SyncPromptAction>, SyncPromptBarOutcome) {
        let boost = scale.controls;
        let header_rect = self.render_reply_prompt_header(ui, panel_id, inner, state, scale);
        if state.controls == PromptBarControls::ReplyDetail {
            return (None, SyncPromptBarOutcome::default());
        }
        let controls_rect = Rect::from_min_max(Pos2::new(inner.min.x, header_rect.max.y + 4.0 * scale.rows), inner.max);
        let mut pending_action = None;
        let mut outcome = SyncPromptBarOutcome {
            reply_in_bar: true,
            ..SyncPromptBarOutcome::default()
        };
        let reply_draft = self.sync.prompt_reply_draft_mut(panel_id);
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(controls_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0 * boost, 0.0);
                let send_btn_w = PROMPT_SEND_BUTTON_WIDTH * boost;
                let edit_width = (ui.available_width() - send_btn_w - 8.0 * boost).max(72.0);
                let reply_id = prompt_reply_id(panel_id);
                let had_reply_focus = ui.memory(|memory| memory.has_focus(reply_id));
                let edit = TextEdit::singleline(reply_draft)
                    .id(reply_id)
                    .font(FontId::proportional(PROMPT_FONT_SIZE * boost))
                    .hint_text("Reply…")
                    .desired_width(edit_width)
                    .interactive(interactive);
                let edit_resp = ui.add(edit);
                if edit_resp.gained_focus() || edit_resp.clicked() {
                    outcome.interacted = true;
                }
                let submit_enter = interactive
                    && had_reply_focus
                    && edit_resp.lost_focus()
                    && ui.input(|input| input.key_pressed(Key::Enter));
                let can_send = interactive && !reply_draft.trim().is_empty();
                let send_btn = egui::Button::new(RichText::new("Send").size(11.0 * boost).color(theme::FG()))
                    .corner_radius(CornerRadius::same(6));
                let submit_click = ui.add_enabled(can_send, send_btn).clicked();
                if (submit_enter || submit_click) && !reply_draft.trim().is_empty() {
                    let text = reply_draft.trim().to_owned();
                    reply_draft.clear();
                    pending_action = Some(SyncPromptAction::reply_text(&state.prompt_id, text));
                    outcome.interacted = true;
                }
                if had_reply_focus || edit_resp.has_focus() || outcome.interacted {
                    outcome.consumed_keyboard = true;
                }
            },
        );

        (pending_action, outcome)
    }

    fn dispatch_panel_prompt_action(
        &mut self,
        panel_id: PanelId,
        target: PromptDispatchTarget,
        action: SyncPromptAction,
        ctx: &egui::Context,
    ) {
        match target {
            PromptDispatchTarget::Remote {
                node_id,
                remote_panel_id,
                connection,
            } => {
                if let Some(connection) = connection {
                    let sent = self.prompt_input_clear(panel_id)
                        && self
                            .sync
                            .remote_panel_key(panel_id)
                            .is_some_and(|(node, panel)| node == node_id && panel == remote_panel_id)
                        && self.sync.subscriber().is_some_and(|sub| {
                            sub.send_screen_decision(&node_id, &remote_panel_id, action, connection)
                                .is_ok()
                        });
                    if !sent {
                        self.sync.set_notice(
                            "Check the live prompt and any earlier input before trying again.".into(),
                            Instant::now(),
                        );
                    }
                    ctx.request_repaint();
                } else {
                    self.dispatch_sync_prompt_action(&node_id, &remote_panel_id, action, ctx);
                }
            }
            PromptDispatchTarget::Local(active_prompt) => {
                let refused_reply = || self.local_reply_refusal(panel_id, &action).map(Err);
                let key = self.local_permission_key(panel_id, &active_prompt, &action);
                let bytes = match key.or_else(refused_reply) {
                    Some(Err(reason)) => {
                        if !action.reply_text.is_empty() {
                            *self.sync.prompt_reply_draft_mut(panel_id) = action.reply_text;
                        }
                        self.sync
                            .set_notice(format!("No key was sent: {reason}."), Instant::now());
                        ctx.request_repaint();
                        return;
                    }
                    Some(Ok(key)) => Some(key),
                    None => active_prompt.resolve_action_bytes(&action),
                };
                if TitlePermission::recognizes_id(&active_prompt.prompt_id) {
                    if let Some([key]) = bytes.as_deref()
                        && active_prompt.prompt_id == action.prompt_id
                        && self.answer_title_permission(panel_id, &action.prompt_id, *key)
                    {
                        ctx.request_repaint();
                    }
                } else if let Some(bytes) = bytes
                    && let Some(panel) = self.board.panel_mut(panel_id)
                {
                    let (head, tail) = split_prompt_submit_bytes(&bytes);
                    panel.write_input(head);
                    if let Some(tail) = tail {
                        self.pending_prompt_submits.push((
                            panel_id,
                            Instant::now() + PROMPT_SUBMIT_ENTER_DELAY,
                            tail.to_vec(),
                        ));
                        ctx.request_repaint_after(PROMPT_SUBMIT_ENTER_DELAY);
                    }
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Send `key` to the menu that the home proved on the screen, after one more look at it.
    fn answer_title_permission(&self, id: PanelId, prompt_id: &str, key: u8) -> bool {
        self.board.panel(id).is_some_and(|panel| {
            !panel.child_exited()
                && self.published_title_permission(panel).is_some_and(|approval| {
                    panel
                        .terminal()
                        .is_some_and(|term| approval.answer_local(prompt_id, key, term))
                })
        })
    }

    pub(in crate::app) fn poll_pending_prompt_submits(&mut self, ctx: &egui::Context) {
        if self.pending_prompt_submits.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut next_due: Option<Instant> = None;
        let pending = std::mem::take(&mut self.pending_prompt_submits);
        for (panel_id, due_at, bytes) in pending {
            if now < due_at {
                next_due = Some(next_due.map_or(due_at, |prev| prev.min(due_at)));
                self.pending_prompt_submits.push((panel_id, due_at, bytes));
            } else if let Some(panel) = self.board.panel_mut(panel_id) {
                panel.write_input(&bytes);
                ctx.request_repaint();
            }
        }
        if let Some(due_at) = next_due {
            ctx.request_repaint_after(due_at.saturating_duration_since(now));
        }
    }
}

fn prompt_hover_tooltip(tool: &str, detail: &str, display_text: &str, elided: bool, view_only: bool) -> Option<String> {
    let base = format_prompt_detail_tooltip(tool, detail).or_else(|| elided.then(|| display_text.to_owned()));
    match (base, view_only) {
        (Some(tip), true) => Some(format!("{tip}\nView & approve")),
        (Some(tip), false) => Some(tip),
        (None, true) => Some("View & approve".to_owned()),
        (None, false) => None,
    }
}

#[cfg(test)]
mod first_id_tests;

#[cfg(test)]
mod permission_tests;

#[cfg(test)]
mod title_row_tests;

#[cfg(test)]
mod title_tests;

#[cfg(test)]
mod tests {
    use egui::{Color32, Pos2, Rect, Vec2};
    use horizon_core::agent_work::BlockedCause;

    use super::{
        BriefGalleyKey, GOAL_LINE_HEIGHT, PERMISSION_PROMPT_BAR_HEIGHT, PromptBarControls, REPLY_PROMPT_BAR_HEIGHT,
        prompt_bar_controls, prompt_bar_height, prompt_display_text, quantize_width_px,
    };
    use crate::terminal_widget::terminal_viewport_size;

    #[test]
    fn prompt_bar_controls_choose_buttons_only_for_permission_with_bytes() {
        assert_eq!(
            prompt_bar_controls(Some(BlockedCause::Permission), true),
            PromptBarControls::PermissionButtons
        );
        assert_eq!(
            prompt_bar_controls(Some(BlockedCause::Permission), false),
            PromptBarControls::ReplyField
        );
        assert_eq!(
            prompt_bar_controls(Some(BlockedCause::Question), true),
            PromptBarControls::ReplyField
        );
        assert_eq!(prompt_bar_controls(None, true), PromptBarControls::ReplyField);
    }

    #[test]
    fn prompt_display_text_prefers_first_non_empty_detail_line_then_label() {
        assert_eq!(
            prompt_display_text("horizon home migrate --to 14\nsecond line", "Approve agent action?"),
            "horizon home migrate --to 14"
        );
        assert_eq!(
            prompt_display_text("\n  \n", "Approve agent action?"),
            "Approve agent action?"
        );
        assert_eq!(prompt_display_text("", "  "), horizon_core::SYNC_PROMPT_LABEL_INPUT);
    }

    #[test]
    fn galley_key_matches_only_when_text_width_dpi_font_and_color_match() {
        let key = BriefGalleyKey {
            text: "Away devices reconnect".into(),
            max_width_px: quantize_width_px(320.4),
            ppp_bits: 1.0_f32.to_bits(),
            font_size_bits: 12.0_f32.to_bits(),
            color: Color32::WHITE,
        };
        assert!(key.matches(
            "Away devices reconnect",
            320,
            1.0_f32.to_bits(),
            12.0_f32.to_bits(),
            Color32::WHITE,
        ));
        assert!(!key.matches(
            "Different goal",
            320,
            1.0_f32.to_bits(),
            12.0_f32.to_bits(),
            Color32::WHITE,
        ));
        assert!(!key.matches(
            "Away devices reconnect",
            321,
            1.0_f32.to_bits(),
            12.0_f32.to_bits(),
            Color32::WHITE,
        ));
        assert!(!key.matches(
            "Away devices reconnect",
            320,
            2.0_f32.to_bits(),
            12.0_f32.to_bits(),
            Color32::WHITE,
        ));
    }

    #[test]
    fn goal_line_and_prompt_bar_subtract_exact_rows_from_terminal_body() {
        use super::super::{PanelBodyInsets, PanelFrame};

        let panel_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        let base_body = PanelFrame::with_insets(panel_rect, false, PanelBodyInsets::ZERO).body;
        let with_goal = PanelFrame::with_insets(panel_rect, false, PanelBodyInsets::new(GOAL_LINE_HEIGHT, 0.0)).body;
        let with_both = PanelFrame::with_insets(
            panel_rect,
            false,
            PanelBodyInsets::new(
                GOAL_LINE_HEIGHT,
                prompt_bar_height(PromptBarControls::PermissionButtons),
            ),
        )
        .body;
        let with_reply = PanelFrame::with_insets(
            panel_rect,
            false,
            PanelBodyInsets::new(GOAL_LINE_HEIGHT, prompt_bar_height(PromptBarControls::ReplyField)),
        )
        .body;

        assert!((base_body.height() - with_goal.height() - GOAL_LINE_HEIGHT).abs() < f32::EPSILON);
        assert!(
            (base_body.height() - with_both.height() - (GOAL_LINE_HEIGHT + PERMISSION_PROMPT_BAR_HEIGHT)).abs()
                < f32::EPSILON
        );
        assert!(
            (base_body.height() - with_reply.height() - (GOAL_LINE_HEIGHT + REPLY_PROMPT_BAR_HEIGHT)).abs()
                < f32::EPSILON
        );

        let char_w = 7.8;
        let line_h = 16.9;
        let base_rows = terminal_viewport_size(base_body.size(), char_w, line_h).rows;
        let goal_rows = terminal_viewport_size(with_goal.size(), char_w, line_h).rows;
        let both_rows = terminal_viewport_size(with_both.size(), char_w, line_h).rows;
        assert!(goal_rows < base_rows);
        assert!(both_rows < goal_rows);
    }

    #[test]
    fn panel_brief_galley_cache_invalidates_when_font_atlas_resets() {
        use std::sync::Arc;

        use super::{BriefLineSlot, BriefLineSpec, PanelBriefGalleyCache};
        use crate::app::bootstrap::configure_fonts;
        use crate::test_egui::DiscardTextures as _;

        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let mut cache = PanelBriefGalleyCache::default();
        let panel_id = horizon_core::PanelId(1);

        let sample = |cache: &mut PanelBriefGalleyCache| -> (Arc<egui::Galley>, Arc<egui::Galley>) {
            let mut label = None;
            let mut line = None;
            let _ = ctx
                .run_ui(egui::RawInput::default(), |ui| {
                    label = Some(cache.goal_label_galley(ui, Color32::WHITE, 1.0));
                    line = Some(cache.layout_line(
                        ui,
                        BriefLineSpec {
                            panel_id,
                            slot: BriefLineSlot::Goal,
                            text: "Ship theme switch fix",
                            font_size: 12.0,
                            color: Color32::WHITE,
                            max_width: 320.0,
                        },
                    ));
                })
                .discard_textures();
            (label.expect("label galley"), line.expect("line galley"))
        };

        let (label_1, line_1) = sample(&mut cache);
        let (label_2, line_2) = sample(&mut cache);
        assert!(Arc::ptr_eq(&label_1, &label_2));
        assert!(Arc::ptr_eq(&line_1, &line_2));

        ctx.set_fonts(egui::FontDefinitions::default());
        let (label_3, line_3) = sample(&mut cache);
        assert!(!Arc::ptr_eq(&label_2, &label_3));
        assert!(!Arc::ptr_eq(&line_2, &line_3));
    }
}
