//! Fixed session "why" strip and expandable overlay sheet for [`super::ConversationView`].
//!
//! Displays the newest person message of the current session directly above the
//! scrolled conversation list, with optional short-answer context (`to «…»`)
//! and right-aligned `Asked you` text when the agent waits for the person.
//! Clicking (or pressing Enter/Space while focused) opens an overlay sheet over
//! the top of the conversation without pushing the scrolled list.
//!
//! All text layouts are cached by summary, width, zoom, theme, and font-atlas
//! epoch so steady frames perform zero shaping and request zero repaints; hover
//! changes paint only.

mod layout;
mod paint;
mod plan;
mod started_with;

pub(super) use layout::single_line_elide_job;

use std::sync::Arc;

use egui::{
    Align, Color32, CornerRadius, CursorIcon, Layout, Pos2, Rect, Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};
use horizon_conversation::{
    BlockId, ConversationDocument, LaneState, WhyQuestion, WhyQuestionKind, WhySummary, derive_why_summary,
};

use crate::theme::{self, ResolvedTheme};

use super::exact_hovered;
use super::style::{self, muted_text};
use layout::{
    SheetLayoutCache, SheetLayoutParams, StripLayoutCache, StripLayoutParams, build_sheet_layout, build_strip_layout,
    sheet_layout_key, strip_layout_key, summary_matches,
};
use paint::{
    SheetPaintCtx, StripPaintCtx, consume_escape_key, paint_bottom_border, paint_sheet_contents, paint_sheet_shadow,
    paint_strip, pointer_targets_rect, primary_press_local_pos, primary_release_local_pos,
};
#[cfg(test)]
use paint::{SheetPaintProbe, StripLanePaintProbe, StripPaintProbe};
use plan::PlanPalette;
#[cfg(test)]
use plan::PlanSheetPaintProbe;
use started_with::StartedWithGoalCache;
#[cfg(test)]
pub use started_with::StartedWithPaintProbe;

/// Fixed height of the closed/header why strip at body zoom 1.0 (logical points).
pub const WHY_STRIP_HEIGHT: f32 = 34.0;
/// Least height at zoom 1.0 that shows the one line of a closed strip whole,
/// with its accents and descenders.
pub const SUMMARY_LINE: f32 = 18.0;
/// Left-edge status bar width at zoom 1.0 (logical points).
const EDGE_BAR_WIDTH: f32 = 3.0;
/// Fraction of the edge color blended into `PANEL_BG` for the strip fill (A3).
const STRIP_TINT_AMOUNT: f32 = 0.07;
/// Fraction of accent blended into `PANEL_BG_ALT` for the sheet quote box fill.
const QUOTE_BOX_FILL_TINT: f32 = 0.10;
/// Fraction of accent blended into `BORDER_SUBTLE` for the sheet quote box border.
const QUOTE_BOX_BORDER_TINT: f32 = 0.28;
/// Maximum open sheet height as a fraction of the conversation body height (A4).
const SHEET_MAX_HEIGHT_RATIO: f32 = 0.60;

const STRIP_PAD_X: f32 = 12.0;
const STRIP_WHY_GAP: f32 = 10.0;
const STRIP_MIDDLE_GAP: f32 = 12.0;
const STRIP_CHEVRON_BOX: f32 = 16.0;
const STRIP_CHEVRON_GAP: f32 = 8.0;

const SHEET_PAD_X: f32 = 12.0;
const SHEET_PAD_Y: f32 = 14.0;
const SHEET_QUOTE_RADIUS: f32 = 9.0;
const SHEET_QUOTE_PAD_Y: f32 = 10.0;
const SHEET_QUOTE_PAD_X: f32 = 13.0;
const SHEET_HEADING_GAP: f32 = 6.0;
const SHEET_SECTION_GAP: f32 = 12.0;
const SHEET_ROW_PAD_Y: f32 = 5.0;
const SHEET_ROW_PAD_X: f32 = 8.0;
const SHEET_ROW_GAP: f32 = 4.0;
const SHEET_JUMP_GAP: f32 = 10.0;
const MIN_CONTENT_WIDTH: f32 = 40.0;

const LABEL_WHY: &str = "WHY";
const LABEL_ASKED_YOU: &str = "Asked you";
const LABEL_GO_TO_MESSAGE: &str = "Go to the message";
const LABEL_EARLIER: &str = "EARLIER IN THIS SESSION";
const LABEL_JUMP: &str = "Go";

/// Semantic state controlling the 3 pt left edge bar and 7 % strip tint (A3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripEdgeKind {
    /// The agent is waiting on a question or permission prompt from the person.
    Asking,
    /// The agent is actively working.
    Working,
    /// The agent is idle with no open question.
    Idle,
}

/// Colors derived strictly from `theme.rs` tokens for the why strip and sheet.
#[derive(Clone, Copy, Debug)]
pub struct WhyStripPalette {
    pub edge: Color32,
    pub strip_fill: Color32,
    pub strip_hover_fill: Color32,
    pub dim_label: Color32,
    pub quote_text: Color32,
    pub soft_text: Color32,
    pub accent: Color32,
    pub sheet_fill: Color32,
    pub quote_box_fill: Color32,
    pub quote_box_border: Color32,
    pub border: Color32,
    pub lane_state_words: theme::LaneStateWordColors,
}

impl WhyStripPalette {
    /// Resolve all why-strip colors for `edge_kind` and `resolved_theme`.
    #[must_use]
    pub fn resolve(edge_kind: StripEdgeKind, resolved_theme: ResolvedTheme) -> Self {
        let edge = match edge_kind {
            StripEdgeKind::Asking => theme::ACCENT(),
            StripEdgeKind::Working => theme::PALETTE_GREEN(),
            StripEdgeKind::Idle => theme::BORDER_STRONG(),
        };
        let strip_fill = theme::blend(theme::PANEL_BG(), edge, STRIP_TINT_AMOUNT);
        let strip_hover_fill = theme::blend(strip_fill, theme::FG(), 0.03);
        let accent = theme::ACCENT();
        let border = theme::BORDER_SUBTLE();
        Self {
            edge,
            strip_fill,
            strip_hover_fill,
            dim_label: muted_text(resolved_theme),
            quote_text: theme::FG(),
            soft_text: theme::FG_SOFT(),
            accent,
            sheet_fill: theme::BG_ELEVATED(),
            quote_box_fill: theme::blend(theme::PANEL_BG_ALT(), accent, QUOTE_BOX_FILL_TINT),
            quote_box_border: theme::blend(border, accent, QUOTE_BOX_BORDER_TINT),
            border,
            lane_state_words: theme::LaneStateWordColors::for_theme(resolved_theme),
        }
    }
}

/// Pure scaled strip height for a conversation body rect.
#[must_use]
pub fn strip_height_for_body(zoom: f32, available_height: f32) -> f32 {
    let z = style::clamp_zoom(zoom);
    (WHY_STRIP_HEIGHT * z).min(available_height.max(0.0))
}

/// Select the active question shown on the right of the strip, suppressing
/// prose-only questions while the panel's live state reports active work.
#[must_use]
pub fn effective_asked(summary: &WhySummary, agent_active: bool) -> Option<&WhyQuestion> {
    summary
        .asked
        .as_ref()
        .filter(|q| !agent_active || q.kind != WhyQuestionKind::AgentMessage)
}

/// Classify the strip edge state from the summary, fresh lane state, and live
/// working state.
#[must_use]
pub fn strip_edge_kind(summary: &WhySummary, agent_active: bool) -> StripEdgeKind {
    let fresh_lane_state = summary.lane.as_ref().filter(|lane| lane.fresh).map(|lane| lane.state);
    if effective_asked(summary, agent_active).is_some() || fresh_lane_state == Some(LaneState::NeedsYou) {
        StripEdgeKind::Asking
    } else if agent_active || fresh_lane_state == Some(LaneState::Working) {
        StripEdgeKind::Working
    } else {
        StripEdgeKind::Idle
    }
}

/// Inputs passed to [`WhyStripState::show_strip`] and [`WhyStripState::show_sheet`].
pub struct WhyStripInput<'a> {
    pub id_salt: u64,
    pub strip_rect: Rect,
    pub body_rect: Rect,
    pub summary: &'a Arc<WhySummary>,
    pub doc_revision: u64,
    pub stream_epoch: u64,
    pub agent_active: bool,
    pub zoom: f32,
    pub is_focused: bool,
    pub interactive: bool,
    pub pointer_interactive: bool,
    pub composer_has_focus: bool,
}

/// Outcome returned by [`WhyStripState::show_strip`] before the conversation
/// list paints.
#[derive(Clone, Copy, Debug, Default)]
pub struct WhyStripOutcome {
    /// Whether the pointer is targeting the open sheet (blocks list pointer input).
    pub pointer_in_sheet: bool,
    /// Whether a primary press landed inside the strip or open sheet this frame.
    pub press_in_why_ui: bool,
    /// Whether a primary press or release landed inside the strip or open sheet
    /// this frame (used to keep composer focus when opening or using the sheet).
    pub pointer_click_in_why_ui: bool,
    /// Whether the strip currently holds keyboard focus.
    pub strip_has_focus: bool,
    /// Whether Escape was consumed to close the sheet before other handlers.
    pub consumed_escape: bool,
}

/// Outcome returned by [`WhyStripState::show_sheet`] after the conversation
/// list paints.
#[derive(Clone, Copy, Debug, Default)]
pub struct WhySheetOutcome {
    /// Block to jump to via `ConversationView::scroll_to_block`, if activated.
    pub jump_to_block: Option<BlockId>,
    /// Whether a control inside the open sheet holds keyboard focus.
    pub sheet_has_focus: bool,
}

struct StripFrameEnv {
    palette: WhyStripPalette,
    zoom: f32,
    resolved_theme: ResolvedTheme,
    atlas_epoch: u64,
}

struct CachedRemoteWhy {
    node_id: String,
    remote_panel_id: String,
    stream_epoch: u64,
    doc_revision: u64,
    /// An older page joins the document without a new revision.
    first_block: Option<BlockId>,
    agent_active: bool,
    summary: Option<Arc<WhySummary>>,
}

/// Stateful UI controller, remote summary cache, and cached text layouts for
/// one panel's why strip and expandable sheet.
#[derive(Default)]
pub struct WhyStripState {
    open: bool,
    remote_cache: Option<CachedRemoteWhy>,
    started_with_cache: StartedWithGoalCache,
    strip_cache: Option<StripLayoutCache>,
    sheet_cache: Option<SheetLayoutCache>,
    last_strip_rect: Option<Rect>,
    last_sheet_rect: Option<Rect>,
    #[cfg(test)]
    last_strip_screen_rect: Option<Rect>,
    #[cfg(test)]
    strip_layout_rebuilds: u64,
    #[cfg(test)]
    sheet_layout_rebuilds: u64,
    #[cfg(test)]
    strip_probe: StripPaintProbe,
    #[cfg(test)]
    sheet_probe: SheetPaintProbe,
}

fn loaded_mask(summary: &WhySummary, is_block_loaded: &impl Fn(BlockId) -> bool) -> u16 {
    let asks = summary.asks.iter().take(16).enumerate();
    asks.filter(|(_, ask)| is_block_loaded(ask.block))
        .fold(0, |mask, (idx, _)| mask | 1 << idx)
}

impl WhyStripState {
    /// Whether the expandable sheet is currently open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Clip controls below the full-width sheet without changing their layout.
    /// A covered scroll area can otherwise consume the wheel before the sheet.
    #[must_use]
    pub fn uncovered_body(&self, mut body: Rect) -> Rect {
        if let Some(sheet) = self.last_sheet_rect {
            body.min.y = body.min.y.max(sheet.bottom());
        }
        body
    }

    /// Close the expandable sheet.
    pub fn close(&mut self) {
        self.open = false;
        self.last_sheet_rect = None;
        #[cfg(test)]
        {
            self.sheet_probe = SheetPaintProbe::default();
        }
    }

    /// Close the sheet and clear recorded frame rects (used when flag is off or
    /// the document has no person messages).
    pub fn reset_hidden(&mut self) {
        self.close();
        self.last_strip_rect = None;
        #[cfg(test)]
        {
            self.last_strip_screen_rect = None;
            self.strip_probe = StripPaintProbe::default();
        }
    }

    /// Release cached text galleys when the panel goes off-screen or switches
    /// away from Conversation view, while preserving open/closed state.
    pub fn release_layout_cache(&mut self) {
        self.strip_cache = None;
        self.sheet_cache = None;
    }

    /// Resolve a cached [`WhySummary`] for a remote synced document, recomputing
    /// only when `(node_id, remote_panel_id, stream_epoch, tail.revision, agent_active)`
    /// or the first block changes, never per frame (C1).
    ///
    /// `joined` is `tail` with older pages above it and no gap. It is read only when `tail` has no message, so a
    /// reply that streams does not make each revision read the loaded pages.
    ///
    /// `None` means that the documents do not tell: the message can be above them. An empty summary means that they
    /// show a `/clear` with no message after it.
    pub fn resolve_remote_summary(
        &mut self,
        node_id: &str,
        remote_panel_id: &str,
        stream_epoch: u64,
        tail: &ConversationDocument,
        joined: Option<&ConversationDocument>,
        agent_active: bool,
    ) -> Option<Arc<WhySummary>> {
        let first_block = joined.unwrap_or(tail).blocks.first().map(|block| block.id);
        if let Some(cached) = &self.remote_cache
            && cached.stream_epoch == stream_epoch
            && cached.doc_revision == tail.revision
            && cached.first_block == first_block
            && cached.agent_active == agent_active
            && cached.node_id == node_id
            && cached.remote_panel_id == remote_panel_id
        {
            return cached.summary.clone();
        }
        let mut summary = derive_why_summary(tail, agent_active);
        if let Some(joined) = joined.filter(|_| summary.is_empty()) {
            summary = derive_why_summary(joined, agent_active);
        }
        let is_known = !summary.is_empty() || joined.unwrap_or(tail).has_clear_divider();
        let summary = is_known.then(|| Arc::new(summary));
        self.remote_cache = Some(CachedRemoteWhy {
            node_id: node_id.to_owned(),
            remote_panel_id: remote_panel_id.to_owned(),
            stream_epoch,
            doc_revision: tail.revision,
            first_block,
            agent_active,
            summary: summary.clone(),
        });
        summary
    }

    /// Render the fixed why strip row, process Escape / outside-click / toggle
    /// input, and prepare the open sheet's rect before the scrolled list paints.
    #[cfg(test)]
    pub fn show_strip(
        &mut self,
        ui: &mut Ui,
        input: &WhyStripInput<'_>,
        is_block_loaded: impl Fn(BlockId) -> bool,
    ) -> WhyStripOutcome {
        self.show_strip_with_started_with(ui, input, None, is_block_loaded)
    }

    /// Render the fixed why strip row and prepare the open sheet with optional
    /// session initial goal text (`started_with`), performing no work on
    /// `started_with` while the sheet is closed.
    pub fn show_strip_with_started_with(
        &mut self,
        ui: &mut Ui,
        input: &WhyStripInput<'_>,
        started_with: Option<&str>,
        is_block_loaded: impl Fn(BlockId) -> bool,
    ) -> WhyStripOutcome {
        let mut outcome = WhyStripOutcome::default();
        self.last_strip_rect = Some(input.strip_rect);
        #[cfg(test)]
        {
            let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
            self.last_strip_screen_rect = Some(to_global.map_or(input.strip_rect, |t| t * input.strip_rect));
        }
        // An open card can leave less than one line. An empty row is better than a cut one.
        let least_height = if self.open {
            1.0
        } else {
            SUMMARY_LINE * style::clamp_zoom(input.zoom) - 0.1
        };
        if input.summary.is_empty() || input.strip_rect.height() < least_height || input.strip_rect.width() < 1.0 {
            self.close();
            return outcome;
        }

        // C8: Escape closes the open sheet before any other Escape handling of the view.
        if self.open && input.is_focused && input.interactive && consume_escape_key(ui.ctx()) {
            self.close();
            outcome.consumed_escape = true;
        }

        // A4: A click outside the strip and open sheet closes the sheet immediately.
        let press_pos = input.pointer_interactive.then(|| primary_press_local_pos(ui)).flatten();
        if self.open
            && let Some(pos) = press_pos
            && !input.strip_rect.contains(pos)
            && !self.last_sheet_rect.is_some_and(|rect| rect.contains(pos))
        {
            self.close();
        }

        let resolved_theme = theme::current_theme();
        let edge_kind = strip_edge_kind(input.summary, input.agent_active);
        let env = StripFrameEnv {
            palette: WhyStripPalette::resolve(edge_kind, resolved_theme),
            zoom: style::clamp_zoom(input.zoom),
            resolved_theme,
            atlas_epoch: crate::typeface::font_atlas_epoch(ui.ctx()),
        };

        self.ensure_strip_layout(
            ui,
            &StripLayoutParams {
                strip_width: input.strip_rect.width(),
                summary: input.summary,
                doc_revision: input.doc_revision,
                stream_epoch: input.stream_epoch,
                agent_active: input.agent_active,
                edge_kind,
                palette: &env.palette,
                zoom: env.zoom,
                resolved_theme: env.resolved_theme,
                atlas_epoch: env.atlas_epoch,
            },
        );

        let response = self.interact_strip(ui, input);
        let hovered = input.pointer_interactive && exact_hovered(&response, input.strip_rect);
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if let Some(cache) = &self.strip_cache {
            let paint_ctx = StripPaintCtx {
                strip_rect: input.strip_rect,
                palette: &env.palette,
                plan_palette: PlanPalette::resolve(&env.palette, env.resolved_theme),
                zoom: env.zoom,
                open: self.open,
                hovered,
                focused: response.has_focus(),
            };
            paint_strip(
                ui,
                cache,
                &paint_ctx,
                #[cfg(test)]
                &mut self.strip_probe,
            );
        }

        self.prepare_open_sheet(ui, input, started_with, &env, &is_block_loaded, &mut outcome);

        let in_why_ui =
            |pos: Pos2| input.strip_rect.contains(pos) || self.last_sheet_rect.is_some_and(|rect| rect.contains(pos));
        let release_pos = input
            .pointer_interactive
            .then(|| primary_release_local_pos(ui))
            .flatten();
        outcome.press_in_why_ui = press_pos.is_some_and(in_why_ui);
        outcome.pointer_click_in_why_ui = outcome.press_in_why_ui || release_pos.is_some_and(in_why_ui);
        outcome.strip_has_focus = response.has_focus();
        outcome
    }

    fn interact_strip(&mut self, ui: &mut Ui, input: &WhyStripInput<'_>) -> egui::Response {
        let strip_id = ui.make_persistent_id(("conv_why_strip", input.id_salt));
        let sense = if input.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(input.strip_rect, strip_id, sense);
        if let Some(newest) = input.summary.newest() {
            response
                .widget_info(|| WidgetInfo::selected(Role::Button, input.interactive, self.open, newest.text.as_str()));
        }
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(self.open));

        let pointer_clicked = input.pointer_interactive
            && response.clicked()
            && response
                .interact_pointer_pos()
                .is_some_and(|pos| input.strip_rect.contains(pos));
        let keyboard_activated = input.interactive
            && !input.composer_has_focus
            && response.has_focus()
            && response.clicked()
            && response.interact_pointer_pos().is_none();
        if pointer_clicked || keyboard_activated {
            self.open = !self.open;
        }
        response
    }

    fn prepare_open_sheet(
        &mut self,
        ui: &Ui,
        input: &WhyStripInput<'_>,
        started_with: Option<&str>,
        env: &StripFrameEnv,
        is_block_loaded: &impl Fn(BlockId) -> bool,
        outcome: &mut WhyStripOutcome,
    ) {
        if !self.open {
            self.last_sheet_rect = None;
            #[cfg(test)]
            {
                self.sheet_probe = SheetPaintProbe::default();
            }
            return;
        }
        // Not cached: an older page joins and leaves the document without a new revision.
        let loaded_mask = loaded_mask(input.summary, is_block_loaded);
        let (sanitized_goal, goal_fingerprint) = self.started_with_cache.sync(started_with);
        ensure_sheet_layout_cache(
            ui,
            &mut self.sheet_cache,
            #[cfg(test)]
            &mut self.sheet_layout_rebuilds,
            &SheetLayoutParams {
                sheet_width: input.strip_rect.width(),
                summary: input.summary,
                sanitized_goal,
                goal_fingerprint,
                doc_revision: input.doc_revision,
                stream_epoch: input.stream_epoch,
                loaded_mask,
                palette: &env.palette,
                zoom: env.zoom,
                resolved_theme: env.resolved_theme,
                atlas_epoch: env.atlas_epoch,
            },
        );
        let sheet_rect = self.compute_sheet_rect(input.strip_rect, input.body_rect);
        self.last_sheet_rect = Some(sheet_rect);
        outcome.pointer_in_sheet = input.pointer_interactive && pointer_targets_rect(ui, sheet_rect);
    }

    /// Paint the open sheet over the conversation list and composer and handle
    /// jump clicks without pushing the scrolled list.
    pub fn show_sheet(&mut self, ui: &mut Ui, input: &WhyStripInput<'_>) -> WhySheetOutcome {
        let mut outcome = WhySheetOutcome::default();
        let Some(sheet_rect) = self.last_sheet_rect.filter(|_| self.open) else {
            return outcome;
        };
        if sheet_rect.height() < 1.0 || sheet_rect.width() < 1.0 {
            return outcome;
        }

        let resolved_theme = theme::current_theme();
        let edge_kind = strip_edge_kind(input.summary, input.agent_active);
        let palette = WhyStripPalette::resolve(edge_kind, resolved_theme);
        let z = style::clamp_zoom(input.zoom);

        paint_sheet_shadow(ui, sheet_rect, input.body_rect, resolved_theme);

        // Background swallows pointer input so clicks inside the sheet do not
        // fall through to the conversation list underneath.
        let bg_id = ui.make_persistent_id(("conv_why_sheet_bg", input.id_salt));
        let bg_sense = if input.pointer_interactive {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let _ = ui.interact(sheet_rect, bg_id, bg_sense);

        let painter = ui.painter_at(sheet_rect);
        painter.rect_filled(sheet_rect, CornerRadius::ZERO, palette.sheet_fill);

        let edge_w = (EDGE_BAR_WIDTH * z).max(2.0);
        painter.rect_filled(
            Rect::from_min_max(sheet_rect.min, pos2(sheet_rect.min.x + edge_w, sheet_rect.max.y)),
            CornerRadius::ZERO,
            palette.edge,
        );

        let Some(cache) = &self.sheet_cache else {
            return outcome;
        };
        let inner_rect = Rect::from_min_max(
            pos2(sheet_rect.min.x + edge_w, sheet_rect.min.y),
            pos2(sheet_rect.max.x, (sheet_rect.max.y - 1.0).max(sheet_rect.min.y)),
        );
        let needs_scroll = cache.content_height > inner_rect.height() + 0.5;
        let paint_ctx = SheetPaintCtx {
            palette: &palette,
            plan_palette: PlanPalette::resolve(&palette, resolved_theme),
            zoom: z,
            id_salt: input.id_salt,
            interactive: input.interactive,
            pointer_interactive: input.pointer_interactive,
            composer_has_focus: input.composer_has_focus,
        };
        #[cfg(test)]
        let mut sheet_probe = SheetPaintProbe {
            needs_scroll,
            ..SheetPaintProbe::default()
        };

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(inner_rect));
                let mut paint_inner = |ui: &mut Ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(inner_rect));
                    paint_sheet_contents(
                        ui,
                        cache,
                        &paint_ctx,
                        &mut outcome,
                        #[cfg(test)]
                        &mut sheet_probe,
                    );
                };
                if needs_scroll {
                    ScrollArea::vertical()
                        .id_salt(("conv_why_sheet_scroll", input.id_salt))
                        .min_scrolled_height(inner_rect.height())
                        .max_height(inner_rect.height())
                        .auto_shrink([false, false])
                        .show(ui, paint_inner);
                } else {
                    paint_inner(ui);
                }
            },
        );

        #[cfg(test)]
        {
            self.sheet_probe = sheet_probe;
        }
        paint_bottom_border(ui, sheet_rect, palette.border);
        outcome
    }

    fn compute_sheet_rect(&self, strip_rect: Rect, body_rect: Rect) -> Rect {
        let top = strip_rect.max.y;
        let max_by_ratio = body_rect.height() * SHEET_MAX_HEIGHT_RATIO;
        let max_by_body = (body_rect.max.y - top).max(0.0);
        let desired = self.sheet_cache.as_ref().map_or(0.0, |c| c.content_height + 1.0);
        let height = desired.min(max_by_ratio).min(max_by_body).max(0.0);
        Rect::from_min_size(pos2(strip_rect.min.x, top), vec2(strip_rect.width(), height))
    }

    fn ensure_strip_layout(&mut self, ui: &Ui, p: &StripLayoutParams<'_>) {
        let key = strip_layout_key(ui, p);
        if let Some(cached) = &self.strip_cache
            && cached.key == key
            && summary_matches(&cached.summary, p.summary)
        {
            return;
        }
        self.strip_cache = Some(build_strip_layout(ui, key, p));
        #[cfg(test)]
        {
            self.strip_layout_rebuilds = self.strip_layout_rebuilds.saturating_add(1);
        }
    }
}

fn ensure_sheet_layout_cache(
    ui: &Ui,
    sheet_cache: &mut Option<SheetLayoutCache>,
    #[cfg(test)] sheet_layout_rebuilds: &mut u64,
    p: &SheetLayoutParams<'_>,
) {
    let key = sheet_layout_key(ui, p);
    if let Some(cached) = sheet_cache.as_ref()
        && cached.key == key
        && summary_matches(&cached.summary, p.summary)
    {
        return;
    }
    *sheet_cache = build_sheet_layout(ui, key, p);
    if sheet_cache.is_some() {
        #[cfg(test)]
        {
            *sheet_layout_rebuilds = sheet_layout_rebuilds.saturating_add(1);
        }
    }
}

#[cfg(test)]
impl WhyStripState {
    #[must_use]
    pub const fn strip_layout_rebuilds(&self) -> u64 {
        self.strip_layout_rebuilds
    }

    #[must_use]
    pub const fn sheet_layout_rebuilds(&self) -> u64 {
        self.sheet_layout_rebuilds
    }

    #[must_use]
    pub const fn last_strip_rect(&self) -> Option<Rect> {
        self.last_strip_rect
    }

    #[must_use]
    pub const fn last_strip_screen_rect(&self) -> Option<Rect> {
        self.last_strip_screen_rect
    }

    #[must_use]
    pub const fn last_sheet_rect(&self) -> Option<Rect> {
        self.last_sheet_rect
    }

    #[must_use]
    pub const fn last_chevron_rect(&self) -> Option<Rect> {
        self.strip_probe.chevron_rect
    }

    #[must_use]
    pub const fn last_left_text_rect(&self) -> Option<Rect> {
        self.strip_probe.left_text_rect
    }

    #[must_use]
    pub const fn last_right_text_rect(&self) -> Option<Rect> {
        self.strip_probe.right_text_rect
    }

    #[must_use]
    pub const fn last_left_elided(&self) -> bool {
        self.strip_probe.left_elided
    }

    #[must_use]
    pub const fn last_quote_box_rect(&self) -> Option<Rect> {
        self.sheet_probe.quote_box_rect
    }

    #[must_use]
    pub const fn last_go_to_message_rect(&self) -> Option<Rect> {
        self.sheet_probe.go_to_message_rect
    }

    #[must_use]
    pub fn last_earlier_rows(&self) -> &[(BlockId, Rect, bool)] {
        &self.sheet_probe.earlier_rows
    }

    #[must_use]
    pub const fn last_lane_strip(&self) -> &StripLanePaintProbe {
        &self.strip_probe.lane
    }

    #[must_use]
    pub const fn last_plan_sheet(&self) -> &PlanSheetPaintProbe {
        &self.sheet_probe.plan
    }

    #[must_use]
    pub const fn last_sheet_two_columns(&self) -> bool {
        self.sheet_probe.two_columns
    }

    #[must_use]
    pub const fn last_sheet_content_height(&self) -> f32 {
        self.sheet_probe.content_height
    }

    #[must_use]
    pub const fn last_sheet_needs_scroll(&self) -> bool {
        self.sheet_probe.needs_scroll
    }

    #[must_use]
    pub const fn last_started_with_sheet(&self) -> &StartedWithPaintProbe {
        &self.sheet_probe.started_with
    }

    #[must_use]
    pub const fn last_earlier_heading_shown(&self) -> bool {
        self.sheet_probe.earlier_heading_shown
    }

    #[must_use]
    pub const fn started_with_fingerprint_recomputations(&self) -> u64 {
        self.started_with_cache.recomputations()
    }
}

#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod started_with_tests;
