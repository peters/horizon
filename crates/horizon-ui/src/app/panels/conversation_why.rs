//! Panel-body glue for the Conversation view session why strip.
//!
//! Resolves the local worker summary or cached remote summary, allocates the
//! fixed 34-point flush row above the scrolled list without altering composer
//! sizing (`CONV-51`), paints the overlay sheet after the list, routes jump
//! links solely through [`ConversationView::scroll_to_block`], and computes
//! composer focus preservation and keyboard-ownership flags.

use std::sync::Arc;

use egui::{Rect, Ui, pos2};
use horizon_conversation::{BlockId, ConversationDocument, StatusLine, WhySummary};
use horizon_core::sync::SyncSubscriber;
use horizon_core::{Panel, PanelAgentState};

use super::super::PANEL_PADDING;
use crate::conversation_view::{BlockAlign, ConversationView, ScrollToBlock, why_strip};

/// Borrowed frame inputs needed to render the session why strip for one panel.
pub(super) struct WhyFrameInput<'a> {
    pub doc: &'a ConversationDocument,
    pub remote_sync: Option<(&'a SyncSubscriber, &'a str, &'a str)>,
    pub remote_stream_epoch: u64,
    pub agent_state: PanelAgentState,
    pub why_strip_enabled: bool,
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
    list_bottom_y: f32,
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
    pub(super) fn pointer_in_sheet(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.outcome.pointer_in_sheet)
    }

    #[must_use]
    pub(super) fn press_in_ui(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.outcome.press_in_why_ui)
    }

    /// Keep composer focus when the person clicks the why strip or inside the
    /// open sheet while already typing in the composer (C8).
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
    pub(super) fn show_sheet_and_apply_jump(&self, ui: &mut Ui, conversation_view: &mut ConversationView) -> bool {
        let sheet_outcome = if let Some(active) = &self.active {
            let input = why_strip::WhyStripInput {
                id_salt: active.panel_id,
                strip_rect: active.strip_rect,
                body_rect: active.body_rect,
                list_bottom_y: active.list_bottom_y,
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
            && conversation_view.scroll_to_block(target_block, BlockAlign::Top) == ScrollToBlock::Scheduled
        {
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
/// before the scrolled conversation list receives its rect (C4).
pub(super) fn show_why_strip_row(
    ui: &mut Ui,
    panel: &Panel,
    conversation_view: &mut ConversationView,
    ctx: &WhyFrameInput<'_>,
) -> WhyStripFrame {
    let agent_active = if ctx.remote_sync.is_some() {
        ctx.doc.status.as_ref().is_some_and(StatusLine::is_active_work)
    } else {
        ctx.agent_state == PanelAgentState::Working
    };

    let Some(summary) = resolve_why_summary(panel, conversation_view, ctx, agent_active) else {
        conversation_view.why_strip_mut().reset_hidden();
        return WhyStripFrame {
            list_rect: ctx.conv_rect,
            composer_has_focus: ctx.composer_has_focus,
            active: None,
        };
    };

    let strip_top = ctx.body_rect.min.y - PANEL_PADDING;
    let strip_left = ctx.body_rect.min.x - PANEL_PADDING + 1.0;
    let strip_right = (ctx.body_rect.max.x + PANEL_PADDING - 1.0).max(strip_left);
    let strip_h = why_strip::strip_height_for_body(1.0, (ctx.conv_rect.max.y - strip_top).max(0.0));
    let strip_rect = Rect::from_min_max(
        pos2(strip_left, strip_top),
        pos2(strip_right, (strip_top + strip_h).min(ctx.conv_rect.max.y)),
    );
    let list_top = strip_rect.max.y.max(ctx.conv_rect.min.y);
    let list_rect = Rect::from_min_max(pos2(ctx.conv_rect.min.x, list_top), ctx.conv_rect.max);

    let input = why_strip::WhyStripInput {
        id_salt: panel.id.0,
        strip_rect,
        body_rect: ctx.body_rect,
        list_bottom_y: ctx.conv_rect.max.y,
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
    let outcome = conversation_view
        .why_strip_mut()
        .show_strip(ui, &input, |block_id| doc_contains_block(ctx.doc, block_id));

    WhyStripFrame {
        list_rect,
        composer_has_focus: ctx.composer_has_focus,
        active: Some(ActiveWhyStrip {
            panel_id: panel.id.0,
            summary,
            strip_rect,
            body_rect: ctx.body_rect,
            list_bottom_y: ctx.conv_rect.max.y,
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

fn resolve_why_summary(
    panel: &Panel,
    conversation_view: &mut ConversationView,
    ctx: &WhyFrameInput<'_>,
    agent_active: bool,
) -> Option<Arc<WhySummary>> {
    if !ctx.why_strip_enabled {
        return None;
    }
    if let Some((sub, node_id, remote_panel_id)) = ctx.remote_sync
        && sub.hub_supports_conversation()
    {
        Some(conversation_view.why_strip_mut().resolve_remote_summary(
            node_id,
            remote_panel_id,
            ctx.remote_stream_epoch,
            ctx.doc,
            agent_active,
        ))
    } else {
        panel.conversation().why_summary()
    }
    .filter(|summary| !summary.is_empty())
}

fn doc_contains_block(doc: &ConversationDocument, block_id: BlockId) -> bool {
    // Block ids are absolute line numbers in document order, so the blocks are sorted by id.
    doc.blocks.binary_search_by_key(&block_id, |b| b.id).is_ok()
}
