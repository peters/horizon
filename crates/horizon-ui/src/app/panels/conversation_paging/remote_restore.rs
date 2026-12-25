//! Reading position of a mirrored panel across restarts and temporary interruptions.
//!
//! A home restart replaces the conversation document of a mirrored panel: the older pages are
//! gone, the block ids are new, and the new live tail can start empty. The view keeps the
//! message that was at its top as a content anchor ([`ReadingPosition`]), loads older pages
//! again until the document holds that message, and holds the message at its top. Until the
//! message is loaded, the view shows the new live tail. The restore ends when the message is
//! in an older page that the view keeps. Each navigation of the person also ends it, and so
//! does `RESTORE_LIMIT`, for a new transcript that never gets the message.
//!
//! The search for a message that is gone ends by itself: a contiguous part decides each match in
//! it, a decided line is not searched again, and the view asks for no page above the first line
//! of the history.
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
use crate::conversation_view::{
    ConversationView, ConversationViewOutput, RemoteReading, RemoteRestoreState, SeenPlace,
};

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
    // A return can also start in this frame. The input of the person then ends that one too.
    let navigated = end_return_at_navigation(view);
    // The restore itself moves the view only with a pin, so an animated scroll is a jump that
    // the person started.
    let person_took_over = navigated || output.user_scrolled_this_frame || view.is_scroll_animating();
    let seen = view.seen_place();
    let to_live_end = view.goes_to_live_end();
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
            state.remote_interrupted = false;
            state.remote_reading = None;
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
        let resumed = std::mem::take(&mut state.remote_interrupted);
        let page_lost = state
            .remote_reading
            .is_some_and(|reading| lost_older_page(reading, snap, render_doc));
        if new_epoch || resumed || page_lost {
            state.last_prefetch_attempt = None;
            state.remote_restore =
                restore_to_start(state.remote_restore.take(), state.remote_reading.take(), new_epoch);
        }
    }
    let Some(mut restore) = state.remote_restore else {
        // Only a frame of a live connection with a stream epoch can move the reading
        // position.
        if epoch != 0 && remote.0.is_online() {
            // The messages that a jump to the live end passes are not a place to return to. The
            // link can go before the jump ends, and then no later frame deletes the position.
            state.remote_reading = if to_live_end {
                None
            } else {
                record(state.remote_reading, render_doc, snap, output, seen)
            };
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
        snap.has_more_above,
    ));
    let new_document = restore.searched != searched;
    if new_document {
        // The old pin can refer to an unrelated row of a new stream. Reset it only on
        // the first miss or when a previously matched message leaves the live tail.
        let reset_on_miss = restore.new_epoch && (restore.searched.is_none() || restore.found.is_some());
        restore.searched = searched;
        restore.found = restore
            .position
            .resolve_loaded(render_doc, snap.has_more_above)
            .map(|target| target.block_id);
        // A match in the live tail can slide into a gap before a page keeps it.
        // Only a search without a match rules out those lines for a later frame.
        restore.searched_lines = if restore.found.is_some() {
            None
        } else {
            if reset_on_miss && !output.is_at_bottom && !hold_older_pages {
                view.follow_new_tail();
                ui.ctx().request_repaint();
            }
            searched_lines(restore.searched_lines, &restore.position, snap, render_doc)
        };
    }
    view.paging_state_mut().remote_restore = Some(restore);
    // A replay can put the right message at the top with the wrong part visible.
    // Correct its place once per document: a shorter layout can clamp the result.
    let needs_pin = |block_id| {
        (new_document || output.first_visible_block != Some(block_id))
            && !view.is_at_seen_place(block_id, restore.place)
    };
    match restore.found {
        Some(block_id) if needs_pin(block_id) => {
            view.restore_seen_place(block_id, restore.place);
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
            state.remote_reading = record(None, render_doc, snap, output, seen);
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

/// End an active return when the person moved the view. A jump without animation, a page key,
/// or a jump from the live end itself does not show as a scroll in the output of the frame.
///
/// A reading position can wait for a return that did not start, for example while the link is
/// down. Only the live end replaces it: there is no message to return to.
///
/// Each frame of a live connection takes the record before it can start a return. An old
/// navigation, or one on an offline page, thus cannot end a later return.
fn end_return_at_navigation(view: &mut ConversationView) -> bool {
    if !view.take_navigation() {
        return false;
    }
    let at_live_end = view.goes_to_live_end();
    let state = view.paging_state_mut();
    state.remote_restore = None;
    if at_live_end {
        state.remote_reading = None;
    }
    true
}

/// Mark that this frame did not show the mirrored document of a live connection.
///
/// A scroll or another navigation by the person in that frame ends the reading position, as it
/// ends a restore.
pub(super) fn interrupt(view: &mut ConversationView, output: &ConversationViewOutput) {
    let navigated = end_return_at_navigation(view);
    let state = view.paging_state_mut();
    state.remote_interrupted = true;
    if output.user_scrolled_this_frame || navigated {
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
    let (position, place) = match active {
        Some(restore) if !new_epoch => {
            return Some(RemoteRestoreState {
                searched: None,
                ..restore
            });
        }
        Some(restore) => (restore.position, restore.place),
        None => reading.map(|reading| (reading.position, reading.place))?,
    };
    Some(RemoteRestoreState {
        position,
        place,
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
///
/// A match with a saved neighbour outside its loaded part is not searched yet: the live tail can
/// start or end exactly at the message. The range leaves that line out, so a gap that opens there
/// is searched once more. The next contiguous part holds the neighbours and decides the match.
fn searched_lines(
    last: Option<(u64, u64)>,
    position: &ReadingPosition,
    snap: &RemoteConversationSnapshot,
    render_doc: &ConversationDocument,
) -> Option<(u64, u64)> {
    let (Some(first), Some(newest)) = (render_doc.blocks.first(), render_doc.blocks.last()) else {
        return last;
    };
    let (first, mut newest) = (first.id.line(), newest.id.line());
    // Without a hole, the document is one part from its first line to the live end.
    let hole = snap.history_hole_line().zip(snap.tail_first_line());
    let (older_end, tail_first) = hole.unwrap_or((first, first));
    let mut from = match last {
        Some((from, last_newest)) if tail_first <= last_newest => from.min(tail_first),
        _ => tail_first,
    };
    if older_end >= from {
        from = from.min(first);
    }
    // The divider that marks a hole is in neither part.
    let blocks = &render_doc.blocks;
    let older = &blocks[..blocks.partition_point(|block| hole.is_some() && block.id.line() < older_end)];
    let tail = &blocks[blocks.partition_point(|block| block.id.line() < tail_first)..];
    for (part, end) in [(older, tail_first), (tail, u64::MAX)] {
        for index in position.undecided_matches(part) {
            let line = part[index].id.line();
            // An earlier search with all neighbours already ruled this line out.
            if last.is_some_and(|(from, newest)| (from..=newest).contains(&line)) {
                continue;
            }
            match part.get(index + 1) {
                Some(next) => from = from.max(next.id.line()),
                None if end == u64::MAX => newest = line.saturating_sub(1),
                None => from = from.max(end),
            }
        }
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

/// A fallback and the next full document can both arrive between frames. The receiver
/// discards the older pages even when the stream epoch stays the same. A clear ends
/// history, and a regular full document can keep the page with the saved line.
fn lost_older_page(reading: RemoteReading, snap: &RemoteConversationSnapshot, doc: &ConversationDocument) -> bool {
    reading.older_page_full.is_some_and(|full| snap.full_generation > full)
        && snap.has_more_above
        && doc.revision >= reading.key.0.tail_revision
        && doc.blocks.first().is_some_and(|first| first.id > reading.key.1)
}

/// Reading position of this frame, `None` at the live bottom. An older page can supply
/// the predecessor of the first visible block without changing the live tail revision.
fn record(
    last: Option<RemoteReading>,
    render_doc: &ConversationDocument,
    snap: &RemoteConversationSnapshot,
    output: &ConversationViewOutput,
    place: SeenPlace,
) -> Option<RemoteReading> {
    if output.is_at_bottom {
        return None;
    }
    let block_id = output.first_visible_block?;
    let view_key = HistoryViewKey {
        tail_revision: render_doc.revision,
        history_generation: snap.history_generation,
    };
    let key = (view_key, block_id);
    let position = if let Some(reading) = last.filter(|reading| reading.key == key) {
        reading.position.with_fraction(output.first_visible_fraction)
    } else {
        ReadingPosition::capture(render_doc, block_id, output.first_visible_fraction)?
    };
    Some(RemoteReading {
        key,
        position,
        place,
        older_page_full: in_kept_older_page(snap, block_id).then_some(snap.full_generation),
    })
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{Block, BlockBody};
    use horizon_core::sync::RemoteConversationState;

    use super::*;

    #[test]
    fn sync_away_view_records_neighbours_loaded_without_a_new_tail_revision() {
        let block = |line| Block {
            id: BlockId::new(line),
            body: BlockBody::Divider(format!("Section {line}")),
        };
        let mut doc = ConversationDocument::from_parts(true, vec![block(3), block(4), block(5)], None, 7, vec![]);
        let mut snap = RemoteConversationState::new().snapshot();
        let output = ConversationViewOutput {
            first_visible_block: Some(BlockId::new(3)),
            first_visible_fraction: 0.5,
            ..Default::default()
        };
        let first = record(None, &doc, &snap, &output, SeenPlace::default()).expect("at the page boundary");
        assert_eq!((first.position.before, first.position.earlier), (0, 0));
        doc.blocks.splice(0..0, [block(1), block(2)]);
        snap.history_generation += 1;
        // A restart before that page arrived would have saved only the first position.
        let restored = first
            .position
            .resolve_loaded(&doc, true)
            .expect("known following block");
        assert_eq!(restored.block_id, BlockId::new(3));
        assert_eq!(first.position.with_fraction(restored.fraction).offset, 500);
        let next = record(Some(first), &doc, &snap, &output, SeenPlace::default()).expect("after prefetch");
        assert_ne!(next.position.before, 0);
        assert_ne!(next.position.earlier, 0);
        assert_ne!(first.position.after, 0);
        assert_eq!(next.position.after, first.position.after);
        assert_eq!(next.position.offset, 500);
        assert_eq!(next.position.message, first.position.message);
    }

    #[test]
    fn sync_away_view_only_restores_a_missing_older_page_after_a_fresh_full() {
        let block = |line| Block {
            id: BlockId::new(line),
            body: BlockBody::Divider(format!("Section {line}")),
        };
        let mut tail = ConversationDocument::from_parts(true, vec![block(20)], None, 7, vec![]);
        let mut loaded = tail.clone();
        loaded.blocks.insert(0, block(10));
        let mut snap = RemoteConversationState::new().snapshot();
        snap.stream_epoch = 1;
        snap.has_more_above = true;
        snap.full_generation = 3;
        snap.status = RemoteConversationStatus::Document(Arc::new(tail.clone()));
        snap.history_document = Some(Arc::new(loaded.clone()));
        let mut output = ConversationViewOutput {
            first_visible_block: Some(BlockId::new(10)),
            ..Default::default()
        };
        let older = record(None, &loaded, &snap, &output, SeenPlace::default()).expect("reading the older page");

        // A regular full retains the page. A release alone does not replace the full.
        snap.full_generation += 1;
        assert!(!lost_older_page(older, &snap, &loaded));
        let retained =
            record(Some(older), &loaded, &snap, &output, SeenPlace::default()).expect("same line and revision");
        snap.history_document = None;
        assert!(!lost_older_page(retained, &snap, &tail));

        // The same or a later revision can resume after fallback. A lower one cannot.
        snap.full_generation += 1;
        assert!(lost_older_page(retained, &snap, &tail));
        tail.revision -= 1;
        assert!(!lost_older_page(retained, &snap, &tail));
        tail.revision += 2;
        assert!(lost_older_page(retained, &snap, &tail));
        snap.has_more_above = false;
        assert!(!lost_older_page(retained, &snap, &tail), "a clear ends history");

        output.first_visible_block = Some(BlockId::new(20));
        let live = record(None, &tail, &snap, &output, SeenPlace::default()).expect("reading a message in the tail");
        snap.has_more_above = true;
        snap.full_generation += 1;
        tail.blocks[0] = block(30);
        assert!(!lost_older_page(live, &snap, &tail));
        output.is_at_bottom = true;
        assert!(record(Some(live), &tail, &snap, &output, SeenPlace::default()).is_none());
    }

    fn block(line: u64) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Divider(format!("Section {line}")),
        }
    }

    /// Snapshot and document of the live tail `tail` with the older lines `older` and the start
    /// of the gap between them.
    fn loaded(
        older: &[u64],
        gap: Option<u64>,
        tail: &[u64],
    ) -> (RemoteConversationSnapshot, Arc<ConversationDocument>) {
        let doc = |blocks: Vec<Block>| Arc::new(ConversationDocument::from_parts(true, blocks, None, 7, vec![]));
        let mut snap = RemoteConversationState::new().snapshot();
        snap.has_more_above = true;
        snap.history_gap_start = gap;
        snap.status = RemoteConversationStatus::Document(doc(tail.iter().copied().map(block).collect()));
        let hole = gap.map(|line| Block {
            id: BlockId::new(line),
            body: BlockBody::Divider("Gap".into()),
        });
        let blocks = older.iter().copied().map(block);
        let render_doc = doc(blocks.chain(hole).chain(tail.iter().copied().map(block)).collect());
        (snap, render_doc)
    }

    #[test]
    fn sync_away_view_searches_a_gap_again_when_the_tail_started_at_the_message() {
        let whole = loaded(&[], None, &[1, 2, 3, 4, 5, 6]).1;
        let search = |last, line, (snap, doc): (RemoteConversationSnapshot, Arc<ConversationDocument>)| {
            let position = ReadingPosition::capture(&whole, BlockId::new(line), 0.5).expect("message");
            assert!(position.resolve_loaded(&doc, true).is_none());
            let lines = searched_lines(last, &position, &snap, &doc);
            (lines, hole_needs_search(&snap, lines))
        };

        // The tail starts at the message, or directly above it. The gap then opens there.
        for edge in [3, 4] {
            let (lines, _) = search(None, 4, loaded(&[], None, &(edge..=8).collect::<Vec<_>>()));
            assert_eq!(lines, Some((5, 8)), "tail from line {edge}");
            let (_, again) = search(lines, 4, loaded(&(1..edge).collect::<Vec<_>>(), Some(edge), &[7, 8, 9]));
            assert!(again, "tail from line {edge}");
        }
        // The tail ends at the message, and the next tail starts there.
        let (lines, _) = search(None, 4, loaded(&[], None, &[1, 2, 3, 4]));
        assert_eq!(lines, Some((1, 3)));
        assert_eq!(search(lines, 4, loaded(&[], None, &[4, 5])).0, Some((5, 5)));
        // An older page ends at the message, below a gap that an earlier search ruled out.
        assert!(search(Some((5, 8)), 4, loaded(&[1, 2, 3, 4], Some(5), &[7, 8])).1);
    }

    #[test]
    fn sync_away_view_keeps_a_gap_that_a_search_with_all_neighbours_ruled_out() {
        // The recorded message has the text of section 4, but a different message above it.
        let mut position =
            ReadingPosition::capture(&loaded(&[], None, &[1, 2, 3, 4, 5, 6]).1, BlockId::new(4), 0.5).expect("message");
        position.before ^= 1;
        let (snap, doc) = loaded(&[], None, &[1, 2, 3, 4, 5, 6]);
        let lines = searched_lines(None, &position, &snap, &doc);
        assert_eq!(lines, Some((1, 6)));
        // The tail now starts at the copy. The earlier search decided it, so nothing starts again.
        let (snap, doc) = loaded(&[0, 1], Some(2), &[4, 5, 6, 7]);
        let lines = searched_lines(lines, &position, &snap, &doc);
        assert_eq!(lines, Some((0, 7)));
        assert!(!hole_needs_search(&snap, lines));
    }
}
