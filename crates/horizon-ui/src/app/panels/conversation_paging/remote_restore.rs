//! Reading position of a mirrored panel across a new stream epoch.
//!
//! A home restart replaces the conversation document of a mirrored panel: the older pages are
//! gone, the block ids are new, and the new live tail can start empty. The view keeps the
//! message that was at its top as a content anchor ([`ReadingPosition`]), loads older pages
//! again until the document holds that message, and holds the message at its top. Until the
//! message is loaded, the view shows the new live tail. The restore ends when the message is
//! in an older page that the view keeps. A scroll or a jump by the person also ends it, and so
//! does `RESTORE_LIMIT`, for a new transcript that never gets the message.
//!
//! Frames that do not show the mirrored document, such as the terminal mirror of a lost
//! connection, move the view without the person. The first frame with the mirrored document
//! starts the same restore from the last reading position.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Ui;
use horizon_conversation::{BlockId, ConversationDocument};
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncSubscriber};
use horizon_core::{HistoryViewKey, ReadingPosition};

use super::request_older_remote_page;
use crate::conversation_view::{ConversationView, ConversationViewOutput, RemoteReading, RemoteRestoreState};

/// Longest time that a restore waits for its message after the new epoch starts.
const RESTORE_LIMIT: Duration = Duration::from_secs(90);

/// Record the reading position of a mirrored panel and drive an active restore.
///
/// `hold_older_pages` is `true` while another function, such as Find, needs the loaded older
/// pages; the restore then releases none.
///
/// Returns `true` while a restore owns the scroll position and the page requests of this frame.
pub(super) fn drive(
    ui: &Ui,
    remote: (&SyncSubscriber, &str, &str),
    snap: &RemoteConversationSnapshot,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    output: &ConversationViewOutput,
    hold_older_pages: bool,
) -> bool {
    let frame = ui.ctx().cumulative_frame_nr();
    // The restore itself moves the view only with a pin, so an animated scroll is a jump that
    // the person started.
    let person_took_over = output.user_scrolled_this_frame || view.is_scroll_animating();
    let state = view.paging_state_mut();
    // A frame that did not show the mirrored document can show another document, for example
    // the terminal mirror while the connection is lost. That document moves the scroll
    // position, and the person did not ask for that.
    if std::mem::replace(&mut state.remote_last_frame, frame).saturating_add(1) < frame {
        state.remote_interrupted = true;
    }
    // A live update can arrive between paint and paging. This frame still showed the
    // mirror, but its blocks cannot supply a reading position for the newer snapshot.
    if !snapshot_document_is(snap, render_doc) {
        if person_took_over {
            state.remote_restore = None;
            if std::mem::take(&mut state.remote_interrupted) {
                state.remote_reading = None;
            }
            return false;
        }
        return state.remote_restore.is_some();
    }
    // A snapshot without a stream epoch (`0`) comes between two epochs of a home restart. It
    // neither replaces the last epoch nor moves the reading position.
    let epoch = snap.stream_epoch;
    if epoch != 0 {
        let previous_epoch = std::mem::replace(&mut state.remote_stream_epoch, epoch);
        let new_epoch = previous_epoch != 0 && previous_epoch != epoch;
        // The same restore puts the message back at the top after an interruption.
        let resumed = std::mem::take(&mut state.remote_interrupted);
        if new_epoch || resumed {
            state.last_prefetch_attempt = None;
            state.remote_restore =
                restore_to_start(state.remote_restore.take(), state.remote_reading.take(), new_epoch);
        }
    }
    let Some(mut restore) = state.remote_restore else {
        // Only a frame of a live connection with a stream epoch can move the reading
        // position.
        if epoch != 0 && remote.0.is_online() {
            state.remote_reading = record(state.remote_reading, render_doc, snap.history_generation, output);
        }
        return false;
    };
    if person_took_over || restore.started.elapsed() >= RESTORE_LIMIT {
        view.paging_state_mut().remote_restore = None;
        return false;
    }
    let searched = Some((
        std::ptr::from_ref(render_doc).addr(),
        render_doc.revision,
        render_doc.blocks.len(),
    ));
    let new_document = restore.searched != searched;
    if new_document {
        restore.searched = searched;
        restore.found = restore.position.resolve(render_doc).map(|target| target.block_id);
        // A match in the live tail can slide into a gap before a page keeps it.
        // Only a search without a match rules out those lines for a later frame.
        restore.searched_lines = if restore.found.is_some() {
            None
        } else {
            searched_lines(restore.searched_lines, snap, render_doc)
        };
    }
    view.paging_state_mut().remote_restore = Some(restore);
    match restore.found {
        Some(block_id) if output.first_visible_block != Some(block_id) => {
            view.restore_reading_position(block_id, restore.position.fraction());
            if new_document {
                ui.ctx().request_repaint();
            }
        }
        // The message is in an older page that the view keeps, so new output cannot move it
        // out of the document. A message in the live tail of a new stream epoch can still
        // leave it.
        Some(block_id) if !restore.new_epoch || in_kept_older_page(snap, block_id) => {
            // The cached document can finish a restore one frame before the new epoch arrives.
            let state = view.paging_state_mut();
            state.remote_reading = record(None, render_doc, snap.history_generation, output);
            state.remote_restore = None;
        }
        // Keep paging toward older messages across a gap that the restore already ruled out.
        // A skipped range or a match that left the live tail needs a search from the new tail.
        None if !hold_older_pages && hole_needs_search(snap, restore.searched_lines) => {
            if remote.0.release_older_conversation_pages(remote.1, remote.2) {
                view.paging_state_mut().last_prefetch_attempt = None;
                ui.ctx().request_repaint();
            }
        }
        // New output can put the message arbitrarily far from the old end. The home
        // tells us when paging stops. A short initial tail can still grow later.
        None => request_older_remote_page(remote, snap, view, render_doc),
        Some(_) => {}
    }
    true
}

/// Mark that this frame did not show the mirrored document of a live connection.
///
/// A scroll by the person in that frame ends the reading position, as it ends a restore.
pub(super) fn interrupt(view: &mut ConversationView, output: &ConversationViewOutput) {
    let state = view.paging_state_mut();
    state.remote_interrupted = true;
    if output.user_scrolled_this_frame {
        state.remote_reading = None;
        state.remote_restore = None;
    }
}

/// Keep the message across restarts. A pause within an epoch keeps the original deadline
/// and the searched lines, even if the document needs another search.
fn restore_to_start(
    active: Option<RemoteRestoreState>,
    reading: Option<RemoteReading>,
    new_epoch: bool,
) -> Option<RemoteRestoreState> {
    let position = match active {
        Some(restore) if !new_epoch => {
            return Some(RemoteRestoreState {
                searched: None,
                ..restore
            });
        }
        Some(restore) => restore.position,
        None => reading?.position,
    };
    Some(RemoteRestoreState {
        position,
        searched: None,
        found: None,
        searched_lines: None,
        started: Instant::now(),
        new_epoch,
    })
}

/// First and newest block lines of a contiguous range that the restore searched
/// without a match up to the live end.
///
/// The live tail of `render_doc` adds to the last searched lines while the newest block of the
/// last search is still in the tail. A tail that jumped past that block can have skipped lines,
/// so the searched lines then start again at the tail. The loaded older pages add to the
/// searched lines when no unsearched line is between them.
fn searched_lines(
    last: Option<(u64, u64)>,
    snap: &RemoteConversationSnapshot,
    render_doc: &ConversationDocument,
) -> Option<(u64, u64)> {
    let (Some(first), Some(newest)) = (render_doc.blocks.first(), render_doc.blocks.last()) else {
        return last;
    };
    let (first, newest) = (first.id.line(), newest.id.line());
    // Without a hole, the document is one part from its first line to the live end.
    let (older_end, tail_first) = snap
        .history_hole_line()
        .zip(snap.tail_first_line())
        .unwrap_or((first, first));
    let mut from = match last {
        Some((from, last_newest)) if tail_first <= last_newest => from.min(tail_first),
        _ => tail_first,
    };
    if older_end >= from {
        from = from.min(first);
    }
    Some((from, newest))
}

/// The gap can contain the message unless previous searches ruled out every line in it.
fn hole_needs_search(snap: &RemoteConversationSnapshot, searched: Option<(u64, u64)>) -> bool {
    snap.history_hole_line()
        .is_some_and(|hole| searched.is_none_or(|(from, _)| hole < from))
}

/// `true` when `render_doc` is the document that `snap` holds.
fn snapshot_document_is(snap: &RemoteConversationSnapshot, render_doc: &ConversationDocument) -> bool {
    let current = snap.history_document.as_ref().or(match &snap.status {
        RemoteConversationStatus::Document(doc) => Some(doc),
        RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
    });
    current.is_some_and(|doc| std::ptr::eq(Arc::as_ptr(doc), render_doc))
}

/// `true` when `block_id` is in a loaded older page, above the live tail.
fn in_kept_older_page(snap: &RemoteConversationSnapshot, block_id: BlockId) -> bool {
    snap.history_document.is_some()
        && snap
            .tail_first_line()
            .is_some_and(|tail_first| block_id.line() < tail_first)
}

/// Reading position of this frame, `None` at the live bottom. An older page can supply
/// the predecessor of the first visible block without changing the live tail revision.
fn record(
    last: Option<RemoteReading>,
    render_doc: &ConversationDocument,
    history_generation: u64,
    output: &ConversationViewOutput,
) -> Option<RemoteReading> {
    if output.is_at_bottom {
        return None;
    }
    let block_id = output.first_visible_block?;
    let view_key = HistoryViewKey {
        tail_revision: render_doc.revision,
        history_generation,
    };
    let key = (view_key, block_id);
    if let Some(mut reading) = last.filter(|reading| reading.key == key) {
        reading.position = reading.position.with_fraction(output.first_visible_fraction);
        return Some(reading);
    }
    let position = ReadingPosition::capture(render_doc, block_id, output.first_visible_fraction)?;
    Some(RemoteReading { key, position })
}
