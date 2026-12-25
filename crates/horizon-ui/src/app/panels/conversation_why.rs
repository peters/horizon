//! Panel-body glue for the Conversation view session why strip.
//!
//! Resolves once per frame whether the why strip shows for a panel so Goal-row
//! suppression and strip display always make one decision in the same frame,
//! allocates the fixed 34-point flush row above the scrolled list without
//! altering PTY sizing or composer sizing (`CONV-51`), paints the overlay sheet
//! after the list and the composer, routes jump links solely through
//! [`ConversationView::scroll_to_block`], and computes composer focus
//! preservation and keyboard-ownership flags.

use std::sync::Arc;
use std::time::Instant;

use egui::{Rect, Ui, Vec2, pos2};
use horizon_conversation::{BlockId, ConversationDocument, StatusLine, WhySummary};
use horizon_core::sync::{RemoteConversationStatus, SyncSubscriber};
use horizon_core::{ConversationFallback, Panel, PanelAgentState, PanelId, PanelView};

use super::super::HorizonApp;
use super::layout::{panel_head_band_rect, panel_head_band_top};
use crate::conversation_composer::delivery::Deliveries;
use crate::conversation_view::{BlockAlign, ConversationView, ScrollToBlock, why_strip};

/// The board needs the fallback before it paints the tabs. The body
/// reuses the update even when the Why strip is off or its summary is empty.
pub(super) struct PreparedLocalView {
    pub fallback: Option<ConversationFallback>,
    summary: Option<Arc<WhySummary>>,
}

/// Remote conversation snapshot fields reused between Goal-row preparation and body paint.
pub(super) struct PreparedRemoteDoc {
    pub doc: Arc<ConversationDocument>,
    pub tail_omits_older: bool,
    pub stream_epoch: u64,
    pub full_generation: u64,
    pub unobserved_since: Option<Instant>,
}

/// Tracks document preparation for the tabs and Goal row so the body
/// does not poll the worker again.
pub(super) enum PreparedConversationDoc {
    /// Neither the tabs nor the Goal row inspected the source this frame.
    Unchecked,
    /// Local `panel.update_conversation` already ran once in this frame.
    LocalUpdated,
    /// Remote conversation snapshot was already read once in this frame.
    RemoteSnapshot(Option<PreparedRemoteDoc>),
}

/// Per-frame Goal-row suppression and Conversation body geometry handoff.
///
/// One function ([`HorizonApp::prepare_panel_goal_and_why`]) decides both
/// whether the panel Goal row is hidden and which non-empty [`WhySummary`]
/// [`show_why_strip_row`] renders, while keeping `pty_body_size` equal to the
/// unchanged `PanelFrame` / `panel_content_layout` body size so PTY rows and
/// columns never shift when the Goal row hides.
pub(super) struct WhyGoalFrame {
    pub body_rect: Rect,
    pub pty_body_size: Vec2,
    pub why_strip_enabled: bool,
    pub resolved_summary: Option<Arc<WhySummary>>,
    pub prepared_doc: PreparedConversationDoc,
}

impl HorizonApp {
    /// Decide once for this frame whether the why strip replaces the Goal row,
    /// paint the Goal row when it stays visible, and return the effective body
    /// rect, unchanged PTY body size, and resolved summary for the panel body.
    #[expect(clippy::too_many_arguments, reason = "panel body goal/why preparation entry point")]
    pub(super) fn prepare_panel_goal_and_why(
        &mut self,
        ui: &mut Ui,
        panel_id: PanelId,
        goal_bar: Option<Rect>,
        body_rect: Rect,
        goal_height: f32,
        pty_body_size: Vec2,
        boost: f32,
        local_view: Option<PreparedLocalView>,
    ) -> WhyGoalFrame {
        let why_strip_enabled = self.template_config.features.conversation_why_strip;
        let (resolved_summary, prepared_doc) = match local_view {
            Some(local) => (local.summary, PreparedConversationDoc::LocalUpdated),
            None => self.resolve_panel_why_for_frame(ui.ctx(), panel_id),
        };
        let effective_body_rect = if resolved_summary.is_some() {
            Rect::from_min_max(
                pos2(body_rect.min.x, body_rect.min.y - goal_height.max(0.0)),
                body_rect.max,
            )
        } else {
            if let Some(goal_rect) = goal_bar {
                self.render_panel_goal_line(ui, panel_id, goal_rect, boost);
            }
            body_rect
        };
        WhyGoalFrame {
            body_rect: effective_body_rect,
            pty_body_size,
            why_strip_enabled,
            resolved_summary,
            prepared_doc,
        }
    }

    fn resolve_panel_why_for_frame(
        &mut self,
        ctx: &egui::Context,
        panel_id: PanelId,
    ) -> (Option<Arc<WhySummary>>, PreparedConversationDoc) {
        if !self.template_config.features.conversation_view || !self.template_config.features.conversation_why_strip {
            return (None, PreparedConversationDoc::Unchecked);
        }
        let in_conversation_view = self.board.panel(panel_id).is_some_and(|panel| {
            panel.sync_placeholder().is_none() && panel.effective_view(true) == PanelView::Conversation
        });
        if !in_conversation_view {
            return (None, PreparedConversationDoc::Unchecked);
        }

        if let Some(sub) = self.sync.subscriber()
            && let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id)
            && let Some(display) = ConversationView::remote_display(
                self.panel_render_caches.conversation_views.get(&panel_id),
                sub,
                &node_id,
                &remote_panel_id,
            )
        {
            // In a long turn the message is above the tail, and the home names it. A tail with no rows above it is
            // a new session, and the catalog can still name the old one.
            let named = display.snapshot.as_ref().and_then(|snap| {
                let omits_older = snap.has_more_above || snap.history_document.is_some();
                let remote = self.sync.remote_state(panel_id).filter(|_| omits_older);
                remote.and_then(|remote| remote.why.clone())
            });
            // Pages with a gap below them can miss the newest message, so only pages that join the tail count.
            // Without `named` the strip is not there, and a page that joins must not add it and move the text.
            let joined = display.snapshot.as_ref().filter(|_| named.is_some()).and_then(|snap| {
                let document = snap.history_document.as_ref();
                document.filter(|_| snap.history_gap_start.is_none()).map(Arc::clone)
            });
            let remote_doc = display.snapshot.and_then(|snap| match snap.status {
                RemoteConversationStatus::Document(doc) => Some(PreparedRemoteDoc {
                    doc,
                    tail_omits_older: snap.has_more_above || snap.history_document.is_some(),
                    stream_epoch: snap.stream_epoch,
                    full_generation: snap.full_generation,
                    unobserved_since: snap.unobserved_since,
                }),
                RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
            });
            let summary = remote_doc.as_ref().and_then(|prepared| {
                let agent_active = prepared.doc.status.as_ref().is_some_and(StatusLine::is_active_work);
                let view = self
                    .panel_render_caches
                    .conversation_views
                    .entry(panel_id)
                    .or_insert_with(|| ConversationView::new(panel_id.0));
                let resolved = view.why_strip_mut().resolve_remote_summary(
                    &node_id,
                    &remote_panel_id,
                    prepared.stream_epoch,
                    &prepared.doc,
                    joined.as_deref(),
                    agent_active,
                );
                if resolved.is_empty() {
                    // A held document keeps the strip too, so that a break of the link does not move the rows.
                    named
                } else {
                    Some(resolved)
                }
            });
            // The body may see a new connection before it paints. Never pass a
            // disconnected tail to that connection as a live composer document.
            if !display.live {
                return (summary, PreparedConversationDoc::Unchecked);
            }
            return (summary, PreparedConversationDoc::RemoteSnapshot(remote_doc));
        }

        match self.prepare_local_conversation(ctx, panel_id) {
            Some(local) => (local.summary, PreparedConversationDoc::LocalUpdated),
            None => (None, PreparedConversationDoc::Unchecked),
        }
    }

    pub(super) fn prepare_local_conversation(
        &mut self,
        ctx: &egui::Context,
        panel_id: PanelId,
    ) -> Option<PreparedLocalView> {
        let repaint_hook = self.ensure_conversation_repaint_hook(ctx);
        let panel = self
            .board
            .panel_mut(panel_id)
            .filter(|panel| panel.sync_placeholder().is_none())?;
        panel.conversation_mut().set_repaint_hook(Some(repaint_hook));
        panel.update_conversation(&self.conversation_worker, true, true);
        let summary = if self.template_config.features.conversation_why_strip {
            panel.conversation().why_summary().filter(|summary| !summary.is_empty())
        } else {
            None
        };
        Some(PreparedLocalView {
            fallback: panel.conversation().fallback_reason(),
            summary,
        })
    }
}

/// Borrowed frame inputs needed to render the session why strip for one panel.
pub(super) struct WhyFrameInput<'a> {
    pub doc: &'a ConversationDocument,
    pub remote_sync: Option<(&'a SyncSubscriber, &'a str, &'a str)>,
    pub remote_stream_epoch: u64,
    pub agent_state: PanelAgentState,
    pub resolved_summary: Option<Arc<WhySummary>>,
    pub started_with: Option<&'a str>,
    pub body_rect: Rect,
    pub conv_rect: Rect,
    pub is_focused: bool,
    pub interactive: bool,
    pub pointer_interactive: bool,
    pub composer_has_focus: bool,
}

struct ActiveWhyStrip {
    panel_id: u64,
    summary: Arc<WhySummary>,
    strip_rect: Rect,
    body_rect: Rect,
    doc_revision: u64,
    stream_epoch: u64,
    agent_active: bool,
    is_focused: bool,
    interactive: bool,
    pointer_interactive: bool,
    composer_has_focus: bool,
    outcome: why_strip::WhyStripOutcome,
}

/// Per-frame strip outcome carried across the conversation list render so the
/// overlay sheet can paint on top of the list and handle jumps cleanly.
pub(super) struct WhyStripFrame {
    pub list_rect: Rect,
    composer_has_focus: bool,
    active: Option<ActiveWhyStrip>,
}

impl WhyStripFrame {
    #[must_use]
    pub(super) fn strip_bottom_y(&self) -> Option<f32> {
        self.active.as_ref().map(|_| self.list_rect.min.y)
    }

    #[must_use]
    pub(super) fn pointer_in_sheet(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.outcome.pointer_in_sheet)
    }

    #[must_use]
    pub(super) fn press_in_ui(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.outcome.press_in_why_ui)
    }

    /// Keep composer focus when the person clicks the why strip or inside the
    /// open sheet while already typing in the composer.
    #[must_use]
    pub(super) fn preserves_composer_focus(&self, composer_active: bool, composer_enabled: bool) -> bool {
        self.active.as_ref().is_some_and(|a| a.outcome.pointer_click_in_why_ui)
            && self.composer_has_focus
            && composer_active
            && composer_enabled
    }

    /// Paint the open overlay sheet on top of the list, apply any scheduled
    /// jump link through [`ConversationView::scroll_to_block`], and report
    /// whether the why strip or sheet currently claims panel keyboard input.
    pub(super) fn show_sheet_and_apply_jump(
        &self,
        ui: &mut Ui,
        conversation_view: &mut ConversationView,
        deliveries: &mut Deliveries,
    ) -> bool {
        let sheet_outcome = if let Some(active) = &self.active {
            let input = why_strip::WhyStripInput {
                id_salt: active.panel_id,
                strip_rect: active.strip_rect,
                body_rect: active.body_rect,
                summary: &active.summary,
                doc_revision: active.doc_revision,
                stream_epoch: active.stream_epoch,
                agent_active: active.agent_active,
                zoom: 1.0,
                is_focused: active.is_focused,
                interactive: active.interactive,
                pointer_interactive: active.pointer_interactive,
                composer_has_focus: active.composer_has_focus,
            };
            conversation_view.why_strip_mut().show_sheet(ui, &input)
        } else {
            why_strip::WhySheetOutcome::default()
        };

        if let Some(target_block) = sheet_outcome.jump_to_block
            && conversation_view.scroll_to_block(target_block, BlockAlign::TopInset) == ScrollToBlock::Scheduled
        {
            conversation_view.note_navigation();
            deliveries.keep_view();
            conversation_view.why_strip_mut().close();
            ui.ctx().request_repaint();
        }

        let consumed_escape = self.active.as_ref().is_some_and(|a| a.outcome.consumed_escape);
        let strip_has_focus = self.active.as_ref().is_some_and(|a| a.outcome.strip_has_focus);
        let sheet_open = conversation_view.why_strip().is_open();
        consumed_escape || strip_has_focus || sheet_outcome.sheet_has_focus || sheet_open
    }
}

/// Allocate and paint the fixed why strip flush below the panel title bar
/// before the scrolled conversation list receives its rect.
pub(super) fn show_why_strip_row(
    ui: &mut Ui,
    panel: &Panel,
    conversation_view: &mut ConversationView,
    ctx: WhyFrameInput<'_>,
) -> WhyStripFrame {
    let agent_active = if ctx.remote_sync.is_some() {
        ctx.doc.status.as_ref().is_some_and(StatusLine::is_active_work)
    } else {
        ctx.agent_state == PanelAgentState::Working
    };

    let Some(summary) = ctx.resolved_summary.filter(|summary| !summary.is_empty()) else {
        conversation_view.why_strip_mut().reset_hidden();
        return WhyStripFrame {
            list_rect: ctx.conv_rect,
            composer_has_focus: ctx.composer_has_focus,
            active: None,
        };
    };

    let strip_top = panel_head_band_top(ctx.body_rect);
    // The open sheet owns its close control even if the composer fills the body.
    let strip_limit = if conversation_view.why_strip().is_open() {
        ctx.body_rect.max.y
    } else {
        ctx.conv_rect.max.y
    };
    let strip_h = why_strip::strip_height_for_body(1.0, strip_limit - strip_top);
    let strip_rect = panel_head_band_rect(ctx.body_rect, strip_top, strip_h, strip_limit);
    let list_top = strip_rect.max.y.clamp(ctx.conv_rect.min.y, ctx.conv_rect.max.y);
    let list_rect = Rect::from_min_max(pos2(ctx.conv_rect.min.x, list_top), ctx.conv_rect.max);

    let input = why_strip::WhyStripInput {
        id_salt: panel.id.0,
        strip_rect,
        body_rect: ctx.body_rect,
        summary: &summary,
        doc_revision: ctx.doc.revision,
        stream_epoch: ctx.remote_stream_epoch,
        agent_active,
        zoom: 1.0,
        is_focused: ctx.is_focused,
        interactive: ctx.interactive,
        pointer_interactive: ctx.pointer_interactive,
        composer_has_focus: ctx.composer_has_focus,
    };
    let outcome =
        conversation_view
            .why_strip_mut()
            .show_strip_with_started_with(ui, &input, ctx.started_with, |block_id| {
                doc_contains_block(ctx.doc, block_id)
            });

    WhyStripFrame {
        list_rect,
        composer_has_focus: ctx.composer_has_focus,
        active: Some(ActiveWhyStrip {
            panel_id: panel.id.0,
            summary,
            strip_rect,
            body_rect: ctx.body_rect,
            doc_revision: ctx.doc.revision,
            stream_epoch: ctx.remote_stream_epoch,
            agent_active,
            is_focused: ctx.is_focused,
            interactive: ctx.interactive,
            pointer_interactive: ctx.pointer_interactive,
            composer_has_focus: ctx.composer_has_focus,
            outcome,
        }),
    }
}

fn doc_contains_block(doc: &ConversationDocument, block_id: BlockId) -> bool {
    // Block ids are absolute line numbers in document order, so the blocks are sorted by id.
    doc.blocks.binary_search_by_key(&block_id, |b| b.id).is_ok()
}

#[cfg(test)]
mod goal_tests;
