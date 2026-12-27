//! The marker that Claude Code prints before it erases the screen for a clear.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi;
use horizon_pty_tap::{OutputMarker, OutputStop};

use super::ClearMark;
use super::keep::keep_view;
use crate::agent_work::{WORK_KIND_CLAUDE, WORK_KIND_ENV, WORK_OWNER_ENV};

/// The start of the title in a marker. No terminal shows a title that starts with it.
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

/// Whether `title` is the title of a marker, of this launch or of any other.
pub(in super::super) fn is_clear_title(title: &str) -> bool {
    title.starts_with(TITLE_PREFIX)
}

/// The marker of the program that one terminal shows.
#[derive(Clone)]
pub(in super::super) struct ClearMarker {
    title: Arc<str>,
    bytes: OutputMarker,
    /// The parser took the marker since the last time that the output stopped at one.
    parsed: Arc<AtomicBool>,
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
            parsed: Arc::default(),
        })
    }

    /// The parser took the clear title `title`.
    pub(in super::super) fn note_title(&self, title: &str) {
        if title == &*self.title {
            self.parsed.store(true, Ordering::Release);
        }
    }

    /// Keep the rows in view of `term` at each marker in the live output.
    pub(in super::super) fn stop<T>(&self, mark: ClearMark, term: Arc<FairMutex<Term<T>>>, events: T) -> OutputStop
    where
        T: EventListener + Send + 'static,
    {
        OutputStop::new(self.bytes.clone(), Arc::clone(&self.parsed), move || {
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
            self.parsed.store(false, Ordering::Release);
            parser.advance(term, before);
            if self.parsed.load(Ordering::Acquire) {
                keep_view(term, mark);
            }
            bytes = after;
        }
        parser.advance(term, bytes);
    }
}
