//! Hold of the reading position while an agent prints its transcript again.
//!
//! The agent clears the scrollback and prints each message again, so the line
//! numbers of all messages change and the new transcript arrives in parts. The
//! view shows the last painted document until the new one, with its older
//! pages, holds the text that the person reads.

use std::sync::Arc;
use std::time::Duration;

use egui::Ui;
use horizon_conversation::ConversationDocument;
use horizon_core::sync::RemoteConversationSnapshot;
use horizon_core::{ConversationWorker, PageRequestStatus, Panel};

use super::{LocalConversationDocs, MAX_REFLOW_RESTORE_STEPS, history_extent_input};
use crate::conversation_view::{ConversationView, ConversationViewOutput, HistoryExtentInput, PlaceFit};

/// Seconds without a change after which a shorter transcript is complete.
const QUIET_SECONDS: f64 = 0.5;
/// Time between two attempts while the terminal still prints.
const RETRY_TIME: Duration = Duration::from_millis(50);

/// Hold the last painted document, or go to the newest messages when the view
/// has not painted one.
pub(super) fn start(view: &mut ConversationView, after_reflow: bool) {
    if view.is_following_tail() || !view.place_hold.start(after_reflow) {
        view.place_hold.release();
        view.jump_to_latest();
    }
}

/// Replace the documents of this frame by the held one until they hold the
/// reading position.
pub(super) fn apply(panel: &Panel, view: &mut ConversationView, docs: &mut LocalConversationDocs) {
    if view.is_following_tail() {
        view.place_hold.release();
    }
    let loses_text = !view.place_hold.is_shown(&docs.render_doc) && view.loses_tail_text(&docs.render_doc);
    if view.place_hold.hold_tail(loses_text) {
        show_held(view, docs);
        return;
    }
    let source = panel.conversation();
    if view.place_hold.active().is_some() {
        let waits = source.is_awaiting_post_reset_tail();
        if !waits
            && view
                .place_hold
                .active()
                .is_some_and(|hold| hold.is_unchecked(&docs.render_doc))
        {
            let fit = view.place_fit(&docs.render_doc);
            if let Some(hold) = view.place_hold.active_mut() {
                hold.note_checked(&docs.render_doc, fit);
            }
        }
        if !waits && may_release(panel, view) {
            view.place_hold.release();
        } else if show_held(view, docs) {
            return;
        }
    }
    view.place_hold
        .note_shown(&docs.render_doc, history_extent_input(panel, None, false));
}

fn show_held(view: &ConversationView, docs: &mut LocalConversationDocs) -> bool {
    let Some(held) = view.place_hold.held() else {
        return false;
    };
    docs.render_doc = Arc::clone(&held.document);
    docs.history_generation = held.extent.history_generation;
    true
}

fn may_release(panel: &Panel, view: &ConversationView) -> bool {
    view.place_hold.active().is_none_or(|hold| match hold.fit {
        PlaceFit::Kept => true,
        // The new transcript is shorter, for example without a status row.
        PlaceFit::Partial => hold.is_quiet && panel.conversation_is_settled(),
        PlaceFit::Gone => false,
    })
}

/// History extent of the document that the view shows.
#[must_use]
pub(in crate::app::panels) fn shown_extent(
    view: &ConversationView,
    panel: &Panel,
    remote_snapshot: Option<&RemoteConversationSnapshot>,
    is_remote: bool,
) -> HistoryExtentInput {
    view.place_hold.held().map_or_else(
        || history_extent_input(panel, remote_snapshot, is_remote),
        |held| held.extent,
    )
}

/// Load the older pages that can hold the reading position. Returns `false`
/// without an active hold.
pub(super) fn drive(
    ui: &Ui,
    panel: &mut Panel,
    worker: &ConversationWorker,
    view: &mut ConversationView,
    render_doc: &ConversationDocument,
    output: &ConversationViewOutput,
) -> bool {
    let Some(hold) = view.place_hold.active() else {
        return false;
    };
    let shows_held = view
        .place_hold
        .held()
        .is_some_and(|held| std::ptr::eq(Arc::as_ptr(&held.document), render_doc));
    if output.is_at_bottom || view.is_following_tail() {
        // The person left the held text, so the newest messages can show.
        view.place_hold.release();
        view.jump_to_latest();
        ui.ctx().request_repaint();
        return true;
    }
    let source = panel.conversation();
    if !shows_held || source.is_awaiting_post_reset_tail() || source.is_page_job_in_flight() {
        return true;
    }
    if hold.exhausted {
        finish_without_more_pages(ui, panel, view);
        return true;
    }
    if hold.steps >= MAX_REFLOW_RESTORE_STEPS || !source.has_more_history_above() {
        set_exhausted(ui, view);
        return true;
    }
    match panel.request_older_conversation_page(worker) {
        PageRequestStatus::Scheduled => {
            if let Some(hold) = view.place_hold.active_mut() {
                hold.steps += 1;
            }
        }
        PageRequestStatus::InFlight => {}
        PageRequestStatus::NotLoaded if !panel.conversation_is_settled() => {
            ui.ctx().request_repaint_after(RETRY_TIME);
        }
        PageRequestStatus::NotLoaded | PageRequestStatus::AlreadyLoaded | PageRequestStatus::NoMoreHistory => {
            set_exhausted(ui, view);
        }
    }
    true
}

fn set_exhausted(ui: &Ui, view: &mut ConversationView) {
    if let Some(hold) = view.place_hold.active_mut() {
        hold.exhausted = true;
    }
    ui.ctx().request_repaint();
}

/// The document is as complete as it can be now. A later change of the
/// terminal starts the comparison again.
fn finish_without_more_pages(ui: &Ui, panel: &Panel, view: &mut ConversationView) {
    let Some(hold) = view.place_hold.active_mut() else {
        return;
    };
    if !panel.conversation_is_settled() {
        ui.ctx().request_repaint_after(RETRY_TIME);
        return;
    }
    match hold.fit {
        PlaceFit::Gone if hold.after_reflow => {
            view.place_hold.release();
            view.jump_to_latest();
            ui.ctx().request_repaint();
        }
        // The held text stays until the person goes to the newest messages.
        PlaceFit::Gone => {}
        PlaceFit::Kept | PlaceFit::Partial => {
            let now = ui.input(|input| input.time);
            let quiet = now - *hold.complete_since.get_or_insert(now);
            hold.is_quiet = quiet >= QUIET_SECONDS;
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64((QUIET_SECONDS - quiet).max(0.0)));
        }
    }
}
