//! The marker that Claude Code prints before it erases the screen for a clear.

use std::collections::HashMap;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi;
use horizon_pty_tap::{OpenMarkers, OutputMarker, OutputStop};

use super::ClearMark;
use super::keep::keep_view;
use crate::agent_work::{WORK_KIND_CLAUDE, WORK_KIND_ENV, WORK_OWNER_ENV};

/// The start of the title in a marker.
const TITLE_PREFIX: &str = "HORIZON_CLEAR:";

/// The sequence that the `SessionEnd` hook gives Claude Code for its terminal: a title that names the launch `owner` of
/// the program. `None` for an owner that is not the name of a launch, because it could end the sequence.
#[must_use]
pub fn clear_marker(owner: &str) -> Option<String> {
    title_of(owner).map(|title| format!("\x1b]2;{title}\x07"))
}

fn title_of(owner: &str) -> Option<String> {
    let is_name = !owner.is_empty() && owner.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    is_name.then(|| format!("{TITLE_PREFIX}{owner}"))
}

/// The marker of the program that one terminal shows.
#[derive(Clone)]
pub(in super::super) struct ClearMarker {
    title: Arc<str>,
    bytes: OutputMarker,
    open: OpenMarkers,
}

impl ClearMarker {
    /// The marker of a Claude Code program with the launch environment `env`. `None` for all other programs, whose
    /// output nothing stops.
    pub(in super::super) fn of_launch(env: &HashMap<String, String>) -> Option<Self> {
        if env.get(WORK_KIND_ENV)? != WORK_KIND_CLAUDE {
            return None;
        }
        let owner = env.get(WORK_OWNER_ENV)?;
        Some(Self {
            title: title_of(owner)?.into(),
            bytes: OutputMarker::new(clear_marker(owner)?.as_bytes())?,
            open: OpenMarkers::default(),
        })
    }

    /// The parser took the title `title`. Returns whether it came from a marker, so that it is no title for a person.
    ///
    /// The parser has one event for `OSC 0` and `OSC 2`, and a person can put the words of a marker into an `OSC 0` title
    /// of Claude Code. Only a marker that the search in the bytes found is open here.
    pub(in super::super) fn takes_title(&self, title: &str) -> bool {
        title == &*self.title && self.open.take()
    }

    /// Keep the rows in view of `term` at each marker in the live output.
    pub(in super::super) fn stop<T>(&self, mark: ClearMark, term: Arc<FairMutex<Term<T>>>, events: T) -> OutputStop
    where
        T: EventListener + Send + 'static,
    {
        OutputStop::new(self.bytes.clone(), self.open.clone(), move || {
            // The event loop holds the lease of the lock, which `lock` would wait for.
            keep_view(&mut *term.lock_unfair(), &mark);
            // The clear can be the last output for now.
            events.send_event(Event::Wakeup);
        })
    }

    /// Parse the saved output `bytes` of this program, with the same result as the live output had.
    pub(in super::super) fn replay<T: EventListener>(&self, mark: &ClearMark, term: &mut Term<T>, mut bytes: &[u8]) {
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        let mut marker = self.bytes.clone();
        while let Some(end) = marker.end_in(bytes) {
            let (before, after) = bytes.split_at(end);
            self.open.add();
            parser.advance(term, before);
            if self.open.is_empty() {
                keep_view(term, mark);
            }
            bytes = after;
        }
        parser.advance(term, bytes);
        // This parser ends here, with a marker in it when the output stops in a synchronized update.
        self.open.clear();
    }
}
