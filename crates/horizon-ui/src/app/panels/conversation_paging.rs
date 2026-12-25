//! Paged-history orchestration between [`horizon_core::Panel`] and
//! [`crate::conversation_view::ConversationView`].
//!
//! Keeps [`super::conversation_body`] small and isolates S5 paging rules:
//! - selects [`horizon_core::ConversationSource::history_view`] when older
//!   history is loaded and the live tail [`horizon_core::ConversationSource::current`]
//!   otherwise (preserving live-tail isolation for sync, cards, and working state);
//! - handles `history_generation` transitions, including bounded
//!   `request_page_containing` restore after coordinate-preserving PTY width
//!   reflows and clean return to latest when coordinates were not preserved;
//! - holds the last painted document while an agent prints its transcript again;
//! - triggers once-per-page older prefetch at 2.5 viewports, reloads released
//!   middle gaps near the viewport, and releases far older pages when back at
//!   the live bottom;
//! - loads older pages at the live bottom while the loaded text of a local panel
//!   does not fill the viewport.

mod hold;
mod remote_restore;

use std::sync::Arc;

use egui::Ui;
use horizon_conversation::{BlockId, ConversationDocument, LineRange, MAX_LOADED_HISTORY_PAGES};
use horizon_core::sync::{RemoteConversationSnapshot, SyncSubscriber};
use horizon_core::{
    ConversationSource, ConversationWorker, HistoryGenerationChangeReason, PageRequestStatus, Panel, ReadingTarget,
};

use crate::conversation_view::{
    ConversationView, ConversationViewOutput, HistoryExtentInput, HistoryStart, PrefetchTarget, ReflowRestoreState,
    ScrollToBlock,
};

pub(super) use hold::shown_extent;

/// Maximum bounded `request_page_containing` worker steps during one PTY
/// width-reflow restore (covers 64 * 512 = 32,768 lines, above the 24k cap).
pub(super) const MAX_REFLOW_RESTORE_STEPS: usize = 64;

/// Maximum consecutive `NotLoaded` results tolerated while waiting for a live
/// terminal sync (`NeedsSync`) during a reflow restore before falling back.
const MAX_REFLOW_SYNC_RETRIES: u8 = 8;

/// Live-tail and render documents selected for one local conversation frame.
pub(super) struct LocalConversationDocs {
    /// Live tail document (`current()`), used for agent state, composer cards,
    /// status text, and `StopGuard` isolation (I4).
    pub(super) tail_doc: Arc<ConversationDocument>,
    /// Document rendered by [`ConversationView`] (`history_view()` when older
    /// history is loaded, otherwise `tail_doc`).
    pub(super) render_doc: Arc<ConversationDocument>,
    /// Monotonic `history_generation` paired with `render_doc`.
    pub(super) history_generation: u64,
}

/// Observe `history_generation` transitions and select the live-tail and render
/// documents for a local conversation panel.
#[must_use]
pub(super) fn select_local_conversation_doc(
    panel: &Panel,
    view: &mut ConversationView,
) -> Option<LocalConversationDocs> {
    observe_history_generation_change(panel, view);
    let source = panel.conversation();
    let tail_doc = source.current()?;
    let render_doc = if source.has_older_history_loaded() {
        source
            .history_view()
            .map_or_else(|| Arc::clone(&tail_doc), |view| view.document)
    } else {
        Arc::clone(&tail_doc)
    };
    let mut docs = LocalConversationDocs {
        tail_doc,
        render_doc,
        history_generation: source.history_generation(),
    };
    hold::apply(panel, view, &mut docs);
    Some(docs)
}

/// Whether a panel's conversation source supports older-history paging.
///
/// Local panels always support paging; away panels support paging only when the
/// hub advertises `conversation-history-v1` and the home stamped non-zero
/// `loaded_history_rows` (an older home leaves `loaded_history_rows == 0`).
#[must_use]
pub(super) fn history_paging_supported_for_panel(
    is_remote: bool,
    remote_history_supported: bool,
    remote_snapshot: Option<&RemoteConversationSnapshot>,
) -> bool {
    !is_remote || (remote_history_supported && remote_snapshot.is_some_and(|s| s.loaded_history_rows > 0))
}

/// Build the per-frame [`HistoryExtentInput`] from one atomic source snapshot
/// (local [`horizon_core::ConversationSource`] or synced away [`RemoteConversationSnapshot`]).
#[must_use]
pub(super) fn history_extent_input(
    panel: &Panel,
    remote_snapshot: Option<&RemoteConversationSnapshot>,
    is_remote: bool,
) -> HistoryExtentInput {
    if is_remote {
        return remote_snapshot.map_or_else(HistoryExtentInput::default, |snap| HistoryExtentInput {
            history_generation: snap.history_generation,
            loaded_rows: snap.loaded_history_rows,
            unloaded_older_rows: snap.unloaded_older_rows,
            has_more_above: snap.has_more_above,
            loading_older: snap.loading_older,
        });
    }
    let source = panel.conversation();
    HistoryExtentInput {
        history_generation: source.history_generation(),
        loaded_rows: source.loaded_history_rows(),
        unloaded_older_rows: source.unloaded_older_rows(),
        has_more_above: source.has_more_history_above(),
        loading_older: source.is_page_job_in_flight(),
    }
}

/// What the source of the panel knows about the first loaded line.
///
/// A local panel proves the true start while its terminal kept each row. An
/// away panel has no fact from the home that proves or disproves it.
#[must_use]
pub(super) fn history_start_for_panel(panel: &Panel, is_remote: bool) -> HistoryStart {
    if is_remote || panel.conversation().history_start_is_uncertain() {
        HistoryStart::Unknown
    } else if panel.conversation().history_start_is_kept() {
        HistoryStart::Proven
    } else if let Some(first_new_line) = panel.conversation().first_line_after_screen_clear() {
        HistoryStart::RetainedScreen { first_new_line }
    } else {
        HistoryStart::RowsDropped
    }
}

/// The next older page of a local panel. An attempt that the view recorded is not
/// made again before the text or the loaded history changes.
fn older_page_attempt(source: &ConversationSource) -> (u64, u64, PrefetchTarget) {
    let view_key = source.history_view_key();
    (
        view_key.tail_revision,
        view_key.history_generation,
        PrefetchTarget::OlderAbove(source.oldest_loaded_line()),
    )
}

/// Whether no older page can arrive now. A page that is only slow does not count.
///
/// A local request that ended without a page leaves its attempt in the paging state.
/// A mirror repeats a failed request, so only an offline home counts there.
#[must_use]
pub(super) fn older_history_is_stalled(
    panel: &Panel,
    view: &ConversationView,
    is_remote: bool,
    home_offline: bool,
) -> bool {
    if is_remote {
        return home_offline;
    }
    let source = panel.conversation();
    !source.is_page_job_in_flight()
        && !source.is_awaiting_post_reset_tail()
        && view.paging_state().last_prefetch_attempt == Some(older_page_attempt(source))
}

/// Drive post-show paging actions: reflow restore, once-per-page older
/// prefetch (local and synced away), released-gap reload, and far-page release
/// at the live bottom.
#[expect(
    clippy::too_many_arguments,
    reason = "adds pure hold_older_pages flag from find state without storing state in paging"
)]
pub(super) fn drive_conversation_paging_post_show(
    ui: &Ui,
    panel: &mut Panel,
    worker: &ConversationWorker,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    output: &ConversationViewOutput,
    remote_sync: Option<(&SyncSubscriber, &str, &str)>,
    hold_older_pages: bool,
) {
    if let Some(remote) = remote_sync {
        drive_remote_conversation_paging(ui, remote, view, render_doc, output, hold_older_pages);
        return;
    }
    // Only an away view returns to a message, so a local view keeps no record.
    let _ = view.take_navigation();

    if hold::drive(ui, panel, worker, view, render_doc, output) {
        return;
    }

    // The restore itself moves the view only with a pin, so an animated scroll is a jump that
    // the person started.
    if output.user_scrolled_this_frame || output.is_at_bottom || view.is_scroll_animating() {
        view.paging_state_mut().reflow_restore = None;
    }

    if view.paging_state().reflow_restore.is_none() {
        if output.is_at_bottom {
            view.paging_state_mut().last_reading_anchor = None;
        } else if let Some(first_block) = output.first_visible_block {
            view.paging_state_mut().last_reading_anchor = Some(ReadingTarget {
                block_id: first_block,
                fraction: output.first_visible_fraction,
            });
        }
    }

    if let Some(restore) = view.paging_state().reflow_restore {
        drive_reflow_restore(ui, panel, worker, view, render_doc, restore);
        return;
    }

    if output.is_at_bottom {
        if !hold_older_pages {
            release_older_pages_at_live_bottom(panel, worker, view, output);
        }
        let fills_the_view = !view.has_room_above(None);
        if fills_the_view
            || view.is_scroll_animating()
            || panel.conversation().older_page_count() >= MAX_LOADED_HISTORY_PAGES
        {
            return;
        }
    }

    let source = panel.conversation();
    if source.is_page_job_in_flight() || source.is_awaiting_post_reset_tail() {
        return;
    }

    // At the end only the room above a short text asks for an older page.
    if (output.request_older_history || output.is_at_bottom) && source.has_more_history_above() {
        let attempt = older_page_attempt(source);
        if view.paging_state().last_prefetch_attempt != Some(attempt) {
            let status = panel.request_older_conversation_page(worker);
            if should_record_prefetch_attempt(status, panel.conversation_is_settled()) {
                view.paging_state_mut().last_prefetch_attempt = Some(attempt);
                if status != PageRequestStatus::Scheduled {
                    // No worker reply paints the frame that ends a wait at the top.
                    ui.ctx().request_repaint();
                }
            }
        }
        return;
    }

    if let Some(gap_right_start) = find_nearby_gap_right_start(source.loaded_page_ranges(), view, output) {
        let view_key = source.history_view_key();
        let attempt = (
            view_key.tail_revision,
            view_key.history_generation,
            PrefetchTarget::GapBefore(gap_right_start),
        );
        if view.paging_state().last_prefetch_attempt != Some(attempt) {
            let target_line = gap_right_start.saturating_sub(1);
            let status = panel.request_conversation_page_containing(target_line, worker);
            if should_record_prefetch_attempt(status, panel.conversation_is_settled()) {
                view.paging_state_mut().last_prefetch_attempt = Some(attempt);
            }
        }
        return;
    }

    if source.older_page_count() > MAX_LOADED_HISTORY_PAGES
        && let Some(visible_range) = output.visible_line_range
    {
        let _ = panel.enforce_conversation_history_window(visible_range, MAX_LOADED_HISTORY_PAGES, worker);
    }
}

fn drive_remote_conversation_paging(
    ui: &Ui,
    (sub, node_id, remote_panel_id): (&SyncSubscriber, &str, &str),
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    output: &ConversationViewOutput,
    hold_older_pages: bool,
) {
    if !sub.hub_supports_conversation_history() {
        remote_restore::interrupt(view, output);
        return;
    }
    let Some(snap) = sub.remote_conversation(node_id, remote_panel_id) else {
        remote_restore::interrupt(view, output);
        return;
    };
    let remote = (sub, node_id, remote_panel_id);
    if remote_restore::drive(ui, remote, &snap, view, render_doc, output, hold_older_pages) {
        return;
    }
    if output.is_at_bottom {
        if !hold_older_pages
            && !keep_remote_history_at_live_bottom(&snap, view, render_doc, output)
            && sub.release_older_conversation_pages(node_id, remote_panel_id)
        {
            view.paging_state_mut().last_prefetch_attempt = None;
        }
        return;
    }
    if !output.request_older_history {
        return;
    }
    request_older_remote_page(remote, &snap, view, render_doc);
}

/// Loaded pages stay at the bottom while the live tail does not fill the view.
/// A gap before the tail still releases them.
fn keep_remote_history_at_live_bottom(
    snap: &RemoteConversationSnapshot,
    view: &ConversationView,
    render_doc: &ConversationDocument,
    output: &ConversationViewOutput,
) -> bool {
    let (Some(current), Some(tail_first_line)) = (snap.history_document.as_deref(), snap.tail_first_line()) else {
        return false;
    };
    if snap.history_hole_line().is_some() {
        return false;
    }
    // A replacement that arrived during paint needs its own layout before we release it.
    !std::ptr::eq(current, render_doc) || needs_text_above_tail(view, output, tail_first_line)
}

/// Whether the live tail that starts at `tail_first_line` leaves older text in view, or room for it.
fn needs_text_above_tail(view: &ConversationView, output: &ConversationViewOutput, tail_first_line: u64) -> bool {
    output
        .visible_line_range
        .is_some_and(|visible| visible.start_line < tail_first_line)
        || view.has_room_above(Some(tail_first_line))
}

/// Ask the home for the next older page, one time for each loaded state.
fn request_older_remote_page(
    (sub, node_id, remote_panel_id): (&SyncSubscriber, &str, &str),
    snap: &RemoteConversationSnapshot,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
) {
    if !snap.has_more_above || snap.loading_older {
        return;
    }
    let oldest_loaded_line = render_doc.blocks.first().map(|b| b.id.line());
    let attempt = (
        render_doc.revision,
        snap.history_generation,
        PrefetchTarget::OlderAbove(oldest_loaded_line),
    );
    if view.paging_state().last_prefetch_attempt != Some(attempt)
        && sub.request_older_conversation_page(node_id, remote_panel_id)
    {
        view.paging_state_mut().last_prefetch_attempt = Some(attempt);
    }
}

fn should_record_prefetch_attempt(status: PageRequestStatus, is_settled: bool) -> bool {
    match status {
        PageRequestStatus::Scheduled | PageRequestStatus::NoMoreHistory | PageRequestStatus::AlreadyLoaded => true,
        PageRequestStatus::NotLoaded => is_settled,
        PageRequestStatus::InFlight => false,
    }
}

fn observe_history_generation_change(panel: &Panel, view: &mut ConversationView) {
    let source = panel.conversation();
    let current_gen = source.history_generation();
    if current_gen == view.paging_state().last_seen_generation {
        return;
    }
    view.paging_state_mut().last_seen_generation = current_gen;
    view.paging_state_mut().last_prefetch_attempt = None;

    let Some(change) = source.last_history_generation_change() else {
        return;
    };
    match change.reason {
        HistoryGenerationChangeReason::WidthReflow => {
            if change.coordinates_preserved {
                if !view.is_following_tail()
                    && !view.is_scroll_animating()
                    && let Some(anchor) = view.paging_state().last_reading_anchor
                {
                    view.paging_state_mut().reflow_restore = Some(ReflowRestoreState {
                        target_line: anchor.block_id.line(),
                        steps_taken: 0,
                        sync_retries: 0,
                    });
                }
            } else {
                view.paging_state_mut().reflow_restore = None;
                view.paging_state_mut().last_reading_anchor = None;
                hold::start(view, true);
            }
        }
        HistoryGenerationChangeReason::MonotonicRestart => {
            view.paging_state_mut().reflow_restore = None;
            view.paging_state_mut().last_reading_anchor = None;
            if !view.is_following_tail() {
                hold::start(view, false);
            }
        }
        HistoryGenerationChangeReason::SessionCleared | HistoryGenerationChangeReason::TerminalReset => {
            view.paging_state_mut().reflow_restore = None;
            view.paging_state_mut().last_reading_anchor = None;
            view.place_hold.forget();
            if !view.is_following_tail() {
                view.jump_to_latest();
            }
        }
        HistoryGenerationChangeReason::PageLoaded
        | HistoryGenerationChangeReason::PagesReleased
        | HistoryGenerationChangeReason::EvictedAtCap => {}
    }
}

fn drive_reflow_restore(
    ui: &Ui,
    panel: &mut Panel,
    worker: &ConversationWorker,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    restore: ReflowRestoreState,
) {
    if panel.conversation().is_awaiting_post_reset_tail() || panel.conversation().is_page_job_in_flight() {
        return;
    }

    let already_loaded = panel
        .conversation()
        .loaded_page_ranges()
        .iter()
        .any(|range| range.contains_line(restore.target_line));
    if already_loaded {
        finish_reflow_restore_with_scroll(ui, view, render_doc, restore.target_line);
        return;
    }

    if restore.steps_taken >= MAX_REFLOW_RESTORE_STEPS {
        abort_reflow_restore_to_latest(ui, view);
        return;
    }

    match panel.request_conversation_page_containing(restore.target_line, worker) {
        PageRequestStatus::AlreadyLoaded => {
            finish_reflow_restore_with_scroll(ui, view, render_doc, restore.target_line);
        }
        PageRequestStatus::Scheduled => {
            view.paging_state_mut().reflow_restore = Some(ReflowRestoreState {
                target_line: restore.target_line,
                steps_taken: restore.steps_taken.saturating_add(1),
                sync_retries: 0,
            });
        }
        PageRequestStatus::InFlight => {}
        PageRequestStatus::NotLoaded => {
            if !panel.conversation_is_settled() && restore.sync_retries < MAX_REFLOW_SYNC_RETRIES {
                view.paging_state_mut().reflow_restore = Some(ReflowRestoreState {
                    target_line: restore.target_line,
                    steps_taken: restore.steps_taken,
                    sync_retries: restore.sync_retries.saturating_add(1),
                });
            } else {
                abort_reflow_restore_to_latest(ui, view);
            }
        }
        PageRequestStatus::NoMoreHistory => {
            abort_reflow_restore_to_latest(ui, view);
        }
    }
}

fn finish_reflow_restore_with_scroll(
    ui: &Ui,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    target_line: u64,
) {
    view.paging_state_mut().reflow_restore = None;
    let Some(block_id) = resolve_anchor_block(render_doc, target_line) else {
        abort_reflow_restore_to_latest(ui, view);
        return;
    };
    // A reflow can merge the saved line into another block. Never transfer
    // the old fraction to the neighbouring block in that case.
    let target = view
        .paging_state()
        .last_reading_anchor
        .filter(|anchor| anchor.block_id == block_id && block_id.line() == target_line)
        .unwrap_or(ReadingTarget {
            block_id,
            fraction: 0.0,
        });
    match view.scroll_to_reading_target(target) {
        ScrollToBlock::Scheduled => {
            view.paging_state_mut().last_reading_anchor = Some(target);
            ui.ctx().request_repaint();
        }
        ScrollToBlock::NotLoaded => {
            abort_reflow_restore_to_latest(ui, view);
        }
    }
}

fn abort_reflow_restore_to_latest(ui: &Ui, view: &mut ConversationView) {
    view.paging_state_mut().reflow_restore = None;
    view.paging_state_mut().last_reading_anchor = None;
    view.jump_to_latest();
    ui.ctx().request_repaint();
}

#[must_use]
fn resolve_anchor_block(doc: &ConversationDocument, target_line: u64) -> Option<BlockId> {
    if doc.blocks.is_empty() {
        return None;
    }
    let idx = doc.blocks.partition_point(|block| block.id.line() <= target_line);
    if idx > 0 {
        Some(doc.blocks[idx - 1].id)
    } else {
        Some(doc.blocks[0].id)
    }
}

fn release_older_pages_at_live_bottom(
    panel: &mut Panel,
    worker: &ConversationWorker,
    view: &ConversationView,
    output: &ConversationViewOutput,
) {
    let source = panel.conversation();
    if !source.has_older_history_loaded() || source.is_page_job_in_flight() {
        return;
    }
    let Some(tail_range) = source.loaded_page_ranges().last().copied() else {
        return;
    };
    let raw_tail_first_line = source
        .current()
        .and_then(|tail_doc| tail_doc.blocks.first().map(|block| block.id.line()))
        .unwrap_or(tail_range.start_line);
    // The view would load the same pages again to fill the room above the tail.
    if !needs_text_above_tail(view, output, raw_tail_first_line) {
        let live_bottom = LineRange::new(tail_range.end_line.saturating_sub(1), tail_range.end_line);
        let _ = panel.release_conversation_pages_outside(live_bottom, worker);
    }
}

#[must_use]
fn find_nearby_gap_right_start(
    loaded_ranges: &[LineRange],
    view: &ConversationView,
    output: &ConversationViewOutput,
) -> Option<u64> {
    for pair in loaded_ranges.windows(2) {
        let left = pair[0];
        let right = pair[1];
        if left.end_line < right.start_line
            && view.is_near_line_seam(right.start_line, output.scroll_viewport_height, output.scroll_pad_top)
        {
            return Some(right.start_line);
        }
    }
    None
}
