//! Terminal wake state for visible output and undrawn window passes.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Instant;

use super::RuntimeTitle;
use super::answer_input::can_answer;
use super::turn_signal::TurnSignal;

static NEXT_TERMINAL_ID: AtomicU64 = AtomicU64::new(1);

/// Why a terminal asks for the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// A drawn terminal received the output it was waiting for, such as a key echo.
    Echo,
    /// The program sent an event that the window reads: output, a question,
    /// a title, a status or its end. A frame reads it on its poll, so only a
    /// window that draws no frame needs this wake.
    Event,
}

/// The callback that asks the window for the frame that shows new output, or
/// for the pass that reads an event.
pub type OutputWake = Arc<dyn Fn(Wake) + Send + Sync>;

/// Lightweight callback that wakes the sync publisher when terminal output arrives.
pub(crate) type SyncWakeFn = Arc<dyn Fn() + Send + Sync>;

const UNREAD: u8 = 1;
const DRAW_ON_EVENT: u8 = 2;

/// The inputs of a person or a program that went to the process.
pub(super) struct Inputs {
    count: u64,
    last_at: Instant,
    /// Wall clock, because the hook events and the titles that it is compared with have no other time.
    lone_escape_at_millis: Option<i64>,
    /// The last input that can be the answer to a question of the program.
    answer_at_millis: Option<i64>,
    /// What a full-screen agent reports, with the inputs that its report does not know yet.
    pub(super) turn: TurnSignal,
}

impl Default for Inputs {
    fn default() -> Self {
        Self {
            count: 0,
            last_at: Instant::now(),
            lone_escape_at_millis: None,
            answer_at_millis: None,
            turn: TurnSignal::default(),
        }
    }
}

/// `Esc` alone, in the two forms that Horizon sends.
pub(crate) fn is_lone_escape(bytes: &[u8]) -> bool {
    matches!(bytes, b"\x1b" | b"\x1b[27u")
}

/// The reader and the event source set one bit each. Whichever sets the
/// second bit asks for the frame, once, even if the event arrived first.
#[derive(Default)]
pub(crate) struct OutputWakeState {
    id: AtomicU64,
    events: AtomicU8,
    generation: AtomicU64,
    /// The title that the program set last. Only a look at a decision menu reads it, and it leaves this device in no form.
    title: Mutex<RuntimeTitle>,
    exports: AtomicU64,
    program_ended: AtomicBool,
    inputs: Mutex<Inputs>,
    callback: OnceLock<OutputWake>,
    has_sync_wake: AtomicBool,
    sync_dirty: AtomicBool,
    sync_wake: Mutex<Option<Weak<dyn Fn() + Send + Sync>>>,
}

impl OutputWakeState {
    pub(crate) fn instance_id(&self) -> u64 {
        let cur = self.id.load(Ordering::Relaxed);
        if cur != 0 {
            return cur;
        }
        let next = NEXT_TERMINAL_ID.fetch_add(1, Ordering::Relaxed);
        let res = self.id.compare_exchange(0, next, Ordering::Relaxed, Ordering::Relaxed);
        res.map_or_else(|existing| existing, |_| next)
    }

    /// Monotonic counter incremented whenever terminal output, events, or grid resizes occur.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(crate) fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.wake_sync();
    }

    /// Take a title of the program, or its request for no title. The counter goes up under the same lock, so whoever
    /// reads the new title can also see that something changed. The caller wakes the readers afterwards.
    pub(crate) fn note_title(&self, incoming: Option<&str>) {
        let mut title = self.title.lock().unwrap_or_else(PoisonError::into_inner);
        match incoming {
            Some(incoming) => title.apply_incoming(incoming),
            None => title.reset(),
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Start with the title that a restored terminal has.
    pub(super) fn restore_title(&self, restored: &RuntimeTitle) {
        self.title
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(restored);
    }

    /// Use `kept` until the program sets a title. The program can be faster than this call.
    pub(super) fn keep_title(&self, kept: &str) {
        let mut title = self.title.lock().unwrap_or_else(PoisonError::into_inner);
        if title.as_str().is_empty() {
            *title = RuntimeTitle::Open(kept.to_owned());
        }
    }

    pub(super) fn title(&self) -> String {
        let title = self.title.lock().unwrap_or_else(PoisonError::into_inner);
        title.as_str().to_owned()
    }

    /// The process and how many counted inputs it has.
    pub(super) fn prompt_inputs(&self) -> (u64, u64) {
        (self.instance_id(), self.input_count())
    }

    pub(super) const fn inputs(&self) -> &Mutex<Inputs> {
        &self.inputs
    }

    fn wake_sync(&self) {
        if self.has_sync_wake.load(Ordering::Acquire) && !self.sync_dirty.swap(true, Ordering::AcqRel) {
            let wake = self
                .sync_wake
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .and_then(Weak::upgrade);
            if let Some(cb) = wake {
                cb();
            } else {
                self.has_sync_wake.store(false, Ordering::Release);
            }
        }
    }

    pub(crate) fn attach_sync_wake(&self, wake: &SyncWakeFn) {
        *self.sync_wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(wake));
        self.has_sync_wake.store(true, Ordering::Release);
    }

    pub(crate) fn clear_sync_dirty(&self) {
        self.sync_dirty.store(false, Ordering::Release);
    }

    /// How many inputs of a person or a program went to the process. Protocol replies, focus reports and pointer
    /// motion do not count, because they are not text in an input field. The wheel counts, because it can send arrow keys.
    pub(crate) fn input_count(&self) -> u64 {
        self.inputs.lock().unwrap_or_else(PoisonError::into_inner).count
    }

    /// When the last counted input went to the process, see [`Self::input_count`]. The start of this terminal counts as
    /// one, because its process can be older and can have an input from directly before.
    pub(crate) fn last_input_at(&self) -> Instant {
        self.inputs.lock().unwrap_or_else(PoisonError::into_inner).last_at
    }

    /// When the last input that was `Esc` alone went to the process.
    pub(crate) fn lone_escape_at_millis(&self) -> Option<i64> {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lone_escape_at_millis
    }

    /// When the last input that can be the answer to a question of the program went to the process.
    pub(crate) fn answer_at_millis(&self) -> Option<i64> {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .answer_at_millis
    }

    /// Send `bytes` as one input and count it. With `expected`, `send` runs only while no input was counted after that count.
    /// Returns the count of this input, or `None` when nothing was sent.
    ///
    /// The lock stays held during `send`, so no other counted input can go between the check and the send. `send`
    /// must not block and must not count another input.
    pub(crate) fn count_input(&self, expected: Option<u64>, bytes: &[u8], send: impl FnOnce() -> bool) -> Option<u64> {
        let answer_at_millis = can_answer(bytes).then(crate::panel::current_unix_millis);
        self.count_input_at(expected, bytes, answer_at_millis, send)
    }

    /// As [`Self::count_input`], with the time when `bytes` can be an answer. The wheel and a test know more than the
    /// bytes say.
    pub(super) fn count_input_at(
        &self,
        expected: Option<u64>,
        bytes: &[u8],
        answer_at_millis: Option<i64>,
        send: impl FnOnce() -> bool,
    ) -> Option<u64> {
        let mut inputs = self.inputs.lock().unwrap_or_else(PoisonError::into_inner);
        if expected.is_some_and(|expected| expected != inputs.count) || !send() {
            return None;
        }
        inputs.count = inputs.count.wrapping_add(1);
        inputs.last_at = Instant::now();
        if is_lone_escape(bytes) {
            inputs.lone_escape_at_millis = Some(crate::panel::current_unix_millis());
        }
        inputs.answer_at_millis = answer_at_millis.or(inputs.answer_at_millis);
        inputs.turn.hear(bytes, crate::panel::current_unix_millis);
        Some(inputs.count)
    }

    /// The event loop of the terminal reported the end of the program, or lost the link to its holder. Nothing takes
    /// input after that, although the channel of the loop still accepts it.
    pub(crate) fn note_program_end(&self) {
        self.program_ended.store(true, Ordering::Release);
    }

    pub(crate) fn program_ended(&self) -> bool {
        self.program_ended.load(Ordering::Acquire)
    }

    pub(crate) fn record_export(&self) {
        self.exports.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn export_count(&self) -> u64 {
        self.exports.load(Ordering::Relaxed)
    }

    /// Takes the wake of the window. The first callback stays, because a panel
    /// keeps the viewport that drew it.
    pub(crate) fn attach(&self, wake: &OutputWake) {
        if self.callback.get().is_none() && self.callback.set(Arc::clone(wake)).is_ok() && self.unread() {
            // An event arrived before the terminal had a wake to call.
            wake(Wake::Event);
        }
    }

    /// The program sent an event that the window reads. The first one since
    /// the window read the terminal asks, and the later ones wait with it.
    pub(crate) fn wake_on_event(&self) {
        self.bump_generation();
        self.wake_window();
    }

    /// As [`Self::wake_on_event`], after [`Self::note_title`] raised the counter.
    pub(super) fn wake_on_title(&self) {
        self.wake_sync();
        self.wake_window();
    }

    fn wake_window(&self) {
        let before = self.events.fetch_or(UNREAD, Ordering::AcqRel);
        if before & UNREAD == 0
            && let Some(wake) = self.callback.get()
        {
            wake(Wake::Event);
            if before == DRAW_ON_EVENT {
                wake(Wake::Echo);
            }
        }
    }

    /// Whether an event waits that the window did not read.
    pub(crate) fn unread(&self) -> bool {
        self.events.load(Ordering::Acquire) & UNREAD != 0
    }

    /// The window reads the events now, and says so before it takes them.
    pub(crate) fn note_read(&self) {
        self.events.store(0, Ordering::Release);
    }

    fn draw_on_event(&self) {
        if self.events.fetch_or(DRAW_ON_EVENT, Ordering::AcqRel) == UNREAD
            && let Some(wake) = self.callback.get()
        {
            wake(Wake::Echo);
        }
    }
}

impl super::Terminal {
    /// When `Esc` alone last went to the program, from this device or from an away device, in Unix milliseconds.
    #[must_use]
    pub fn lone_escape_at_millis(&self) -> Option<i64> {
        self.output_wake.lone_escape_at_millis()
    }

    /// When a person or a program last sent an input that can be an answer, from this device or from an away device, in
    /// Unix milliseconds. Reports of the terminal, pointer motion and the wheel are not an answer.
    #[must_use]
    pub fn answer_at_millis(&self) -> Option<i64> {
        self.output_wake.answer_at_millis()
    }

    /// Ask for one frame on the first event until the next read. Also
    /// covers an event queued after the read that started this frame.
    pub fn wake_on_next_visible_output(&self, wake: &OutputWake) {
        self.output_wake.attach(wake);
        self.output_wake.draw_on_event();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use super::{OutputWake, OutputWakeState, Wake};

    #[test]
    fn a_guarded_input_goes_out_only_when_no_other_input_came_after_the_count() {
        let state = OutputWakeState::default();
        let typed = state.count_input(None, b"text", || true).expect("the text is sent");
        assert_eq!(state.input_count(), typed);
        let typed_at = state.last_input_at();

        let enter = state
            .count_input(Some(typed), b"\r", || true)
            .expect("nothing came between");
        assert_eq!(enter, typed + 1);
        let entered_at = state.last_input_at();
        assert!(entered_at >= typed_at);

        let mut sent = false;
        let late = state.count_input(Some(typed), b"\r", || {
            sent = true;
            true
        });
        assert_eq!(late, None);
        assert!(!sent, "the guarded input must not reach the process");
        assert_eq!(state.input_count(), enter);
        assert_eq!(state.last_input_at(), entered_at);
    }

    #[test]
    fn an_input_that_was_not_sent_does_not_count() {
        let before = Instant::now();
        let state = OutputWakeState::default();
        let started = state.last_input_at();
        assert!(started >= before);
        assert_eq!(state.count_input(None, b"text", || false), None);
        assert_eq!(state.input_count(), 0);
        assert_eq!(state.last_input_at(), started);
    }

    #[test]
    fn only_a_sent_input_that_is_esc_alone_has_a_time() {
        for escape in [b"\x1b".as_slice(), b"\x1b[27u"] {
            let state = OutputWakeState::default();
            for other in [b"\x1b\x1b".as_slice(), b"\x1b[A", b"\x1b[Z", b"\x03", b"x"] {
                assert!(state.count_input(None, other, || true).is_some());
            }
            assert_eq!(state.count_input(None, escape, || false), None);
            assert_eq!(state.lone_escape_at_millis(), None);
            state.count_input(None, escape, || true).expect("the key is sent");
            let sent_at = state.lone_escape_at_millis();
            assert!(sent_at.is_some());
            state.count_input(None, b"x", || true).expect("the text is sent");
            assert_eq!(state.lone_escape_at_millis(), sent_at);
        }
    }

    fn counting_wake() -> (Arc<AtomicUsize>, OutputWake) {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let wake: OutputWake = Arc::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        (count, wake)
    }

    #[test]
    fn unread_events_coalesce_until_read_and_fire_on_late_attach() {
        let state = OutputWakeState::default();
        state.wake_on_event();
        assert!(state.unread());

        let (count, wake) = counting_wake();
        state.attach(&wake);
        assert_eq!(count.load(Ordering::Relaxed), 1, "late attach reports waiting event");

        state.wake_on_event();
        assert_eq!(count.load(Ordering::Relaxed), 1, "coalesced until note_read");

        state.note_read();
        assert!(!state.unread());
        state.wake_on_event();
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn echo_wake_fires_once_when_drawn_and_armed() {
        let state = OutputWakeState::default();
        let (count, wake) = counting_wake();
        let echo_seen = Arc::new(AtomicUsize::new(0));
        let echo_counter = Arc::clone(&echo_seen);
        let typed_wake: OutputWake = Arc::new(move |cause| {
            if cause == Wake::Echo {
                echo_counter.fetch_add(1, Ordering::Relaxed);
            }
            wake(cause);
        });
        state.attach(&typed_wake);
        state.draw_on_event();
        state.wake_on_event();
        state.wake_on_event();
        assert_eq!(echo_seen.load(Ordering::Relaxed), 1);
        assert_eq!(count.load(Ordering::Relaxed), 2, "one event and one frame");

        state.note_read();
        state.draw_on_event();
        state.note_read();
        state.wake_on_event();
        assert_eq!(echo_seen.load(Ordering::Relaxed), 1, "read withdrew the old request");
        state.draw_on_event();
        state.draw_on_event();
        state.wake_on_event();
        assert_eq!(echo_seen.load(Ordering::Relaxed), 2, "queued before the request");
        assert_eq!(count.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn sync_wake_coalesces_until_cleared_and_stops_when_dropped() {
        let state = OutputWakeState::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let sync_wake: super::SyncWakeFn = Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });

        state.attach_sync_wake(&sync_wake);
        state.bump_generation();
        state.bump_generation();
        state.bump_generation();
        assert_eq!(wakes.load(Ordering::Relaxed), 1, "coalesced while dirty");

        state.clear_sync_dirty();
        state.bump_generation();
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "fires again after clear");

        drop(sync_wake);
        state.clear_sync_dirty();
        state.bump_generation();
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "no wake after owner drops");
    }
}
