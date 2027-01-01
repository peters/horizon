mod ansi_export;
mod answer_input;
mod clear_keep;
mod content;
mod events;
mod input_modes;
mod lifecycle;
mod line_marks;
mod lower;
mod mirror;
mod prompt_look;
mod replay;
mod resize;
mod second_stop;
mod selection;
mod support;
mod turn_signal;
mod wake;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg, State};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{self, RenderableContent, Term, TermMode, viewport_to_point};
use alacritty_terminal::tty::{self, Options as PtyOptions, Shell};
use alacritty_terminal::vte::ansi::Rgb;

use crate::error::{Error, Result};

pub(crate) use self::ansi_export::{
    GridScrollTracker, is_trailing_blank_cell, map_cell_attributes, map_cell_color, row_ptr_token,
};
pub use self::ansi_export::{SyncInputObserver, SyncTerminalHandle};
pub(crate) use self::clear_keep::ClearMark;
use self::clear_keep::ClearMarker;
pub use self::clear_keep::clear_marker;
pub use self::content::ClickableSpan;
use self::events::PendingClipboard;
pub use self::events::{ClipboardTarget, ClipboardWrite};
use self::line_marks::LineMarks;
pub use self::line_marks::{LineMarkJump, LineMarkStep};
pub use self::mirror::{MirrorInputKind, SyncMirrorHandle, SyncMirrorInputSink};
pub(crate) use self::mirror::{MirrorStateStamp, MirrorUpdate, MirrorUpdateOutcome, WeakMirrorHandle};
pub(crate) use self::prompt_look::{PromptLook, PromptScreen, ScreenRows};
pub(crate) use self::replay::ReplayStart;
use self::replay::{ReplayRestoreState, drain_replay_events};
use self::resize::PtyResizes;
pub use self::resize::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, PtySizePolicy, TerminalGridSize, resolve_pty_grid_size,
};
#[cfg(test)]
use self::resize::{queue_debounced_pty_resize, should_debounce_pty_resize};
#[cfg(test)]
use self::support::default_terminal_rgb;
use self::support::{ColorLookup, current_cwd_for_pid, replay_live_bytes, replay_terminal_bytes};
pub use self::support::{file_url_to_path, open_url, reveal_path};
pub use self::turn_signal::{ReportedTurn, TurnReport};
use self::wake::OutputWakeState;
pub(crate) use self::wake::SyncWakeFn;
pub(crate) use self::wake::is_lone_escape;
pub use self::wake::{OutputWake, Wake};

#[allow(unused_imports)] // Used by panel_holder in follow-up PR.
pub(crate) use self::lifecycle::{holder_hello, open_pty};

type TerminalPty = horizon_pty_tap::PanelPty;

type TerminalEventLoop = EventLoop<TerminalPty, TerminalEventProxy>;
type TerminalEventLoopState = State;

pub struct TerminalSpawnOptions {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub rows: u16,
    pub cols: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    pub scrollback_limit: usize,
    pub window_id: u64,
    pub replay_bytes: Vec<u8>,
    pub env: HashMap<String, String>,
    pub kitty_keyboard: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HorizonOscTitle {
    SetTitle(String),
    ClearTitle,
    Ignore,
}

/// Live OSC title, pinned by `HORIZON_TITLE:set` until `HORIZON_TITLE:clear`.
///
/// Agent TUIs keep writing ordinary OSC 0 titles for cwd/spinner status; those
/// must not clobber an explicit agent-set title.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RuntimeTitle {
    Open(String),
    Pinned(String),
}

impl Default for RuntimeTitle {
    fn default() -> Self {
        Self::Open(String::new())
    }
}

impl RuntimeTitle {
    fn as_str(&self) -> &str {
        match self {
            Self::Open(title) | Self::Pinned(title) => title,
        }
    }

    fn apply_incoming(&mut self, incoming: &str) {
        match Terminal::parse_horizon_title(incoming) {
            Some(HorizonOscTitle::SetTitle(next_title)) => *self = Self::Pinned(next_title),
            Some(HorizonOscTitle::ClearTitle) => *self = Self::Open(String::new()),
            Some(HorizonOscTitle::Ignore) => {}
            None => {
                if let Self::Open(title) = self {
                    incoming.clone_into(title);
                }
            }
        }
    }

    fn reset(&mut self) {
        if let Self::Open(title) = self {
            title.clear();
        }
    }

    /// Keep the visible title after transcript replay, but drop the pin so a
    /// restored session can accept ordinary OSC 0 titles again.
    fn release_pin(&mut self) {
        if let Self::Pinned(title) = self {
            *self = Self::Open(std::mem::take(title));
        }
    }
}

#[derive(Clone)]
pub(crate) struct TerminalEventProxy {
    event_tx: mpsc::Sender<Event>,
    output_wake: Arc<OutputWakeState>,
    /// Forwards only `Event::Exit`, for a scratch grid whose other events describe
    /// output nobody sees.
    exit_only: bool,
    /// The marker of a program whose clear keeps the rows in view.
    clear: Option<ClearMarker>,
    // Both the grid and event loop retain trust through detached/asynchronous teardown.
    _ssh_trust: TerminalSshTrust,
}

#[derive(Clone, Default)]
struct TerminalSshTrust {
    #[cfg(target_os = "linux")]
    _file: Option<Arc<std::fs::File>>,
}

impl TerminalEventProxy {
    fn new(event_tx: mpsc::Sender<Event>, output_wake: Arc<OutputWakeState>, ssh_trust: TerminalSshTrust) -> Self {
        Self {
            event_tx,
            output_wake,
            exit_only: false,
            clear: None,
            _ssh_trust: ssh_trust,
        }
    }

    /// The same proxy for a program that prints the marker `clear`.
    fn with_clear_marker(mut self, clear: Option<ClearMarker>) -> Self {
        self.clear = clear;
        self
    }

    fn exit_only(event_tx: mpsc::Sender<Event>, output_wake: Arc<OutputWakeState>) -> Self {
        Self {
            event_tx,
            output_wake,
            exit_only: true,
            clear: None,
            _ssh_trust: TerminalSshTrust::default(),
        }
    }
}

impl EventListener for TerminalEventProxy {
    fn send_event(&self, event: Event) {
        if self.exit_only && !matches!(event, Event::Exit) {
            return;
        }
        if let (Event::Title(title), Some(clear)) = (&event, &self.clear)
            && clear.takes_title(title)
        {
            return;
        }
        if matches!(event, Event::Exit | Event::ChildExit(_)) {
            self.output_wake.note_program_end();
        }
        let title = match &event {
            Event::Title(title) => Some(Some(title.as_str())),
            Event::ResetTitle => Some(None),
            _ => None,
        };
        if let Some(incoming) = title {
            self.output_wake.note_title(incoming);
        }
        let sets_title = title.is_some();
        let _ = self.event_tx.send(event);
        // The event is in the channel before the wake that asks for its reader.
        if sets_title {
            self.output_wake.wake_on_title();
        } else {
            self.output_wake.wake_on_event();
        }
    }
}

#[derive(Clone, Copy)]
struct TerminalDimensions {
    rows: usize,
    cols: usize,
}

impl TerminalDimensions {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows: usize::from(rows.max(1)),
            cols: usize::from(cols.max(2)),
        }
    }
}

impl Dimensions for TerminalDimensions {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Maximum input bytes buffered while a panel waits for its background PTY spawn.
const MAX_PENDING_START_INPUT_BYTES: usize = 64 * 1024;

pub struct Terminal {
    pub(crate) work_continuation: crate::agent_work::WorkContinuation,
    shutdown_complete: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) work_owner: Option<Arc<crate::agent_work::WorkOwner>>,
    output_wake: Arc<OutputWakeState>,
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    event_sender: Option<EventLoopSender>,
    sync_mirror: Option<SyncMirrorHandle>,
    /// Bounded keystroke/paste buffer active only while this terminal is a
    /// waiting starting placeholder; flushed once the live PTY attaches.
    pending_start_input: Option<std::sync::Mutex<Vec<u8>>>,
    event_rx: mpsc::Receiver<Event>,
    event_loop_handle: Option<JoinHandle<(TerminalEventLoop, TerminalEventLoopState)>>,
    child_pid: Option<u32>,
    child_start_time: Arc<std::sync::OnceLock<Option<String>>>,
    holder: Option<horizon_pty_tap::HolderClose>,
    /// The program ran on in its holder through a restart of Horizon, and this
    /// terminal attached to it again.
    kept_through_restart: bool,
    pub(crate) replay_start: ReplayStart,
    /// The row that proves a clear in the history of this terminal.
    pub(crate) clear_mark: ClearMark,
    message_queue: crate::panel::conversation::PanelMessageQueueHandle,
    rows: u16,
    cols: u16,
    cell_width: u16,
    cell_height: u16,
    scrollback_limit: usize,
    title: RuntimeTitle,
    pending_clipboard: PendingClipboard,
    line_marks: std::sync::Mutex<LineMarks>,
    pty_resizes: Box<PtyResizes>,
    child_exited: bool,
    child_exit_status: Option<std::process::ExitStatus>,
    answered_query: bool,
}

impl Terminal {
    /// Identity of this terminal for comparing content generations across panel restarts.
    #[must_use]
    pub fn instance_id(&self) -> u64 {
        self.output_wake.instance_id()
    }

    /// Monotonic counter incremented whenever terminal output, events, or grid resizes occur.
    #[must_use]
    pub fn content_generation(&self) -> u64 {
        self.output_wake.generation()
    }

    /// Shared home message queue bound to this terminal's lifetime.
    #[must_use]
    pub const fn message_queue(&self) -> &crate::panel::conversation::PanelMessageQueueHandle {
        &self.message_queue
    }

    /// Number of `Msg::Resize` updates dispatched to the underlying PTY.
    #[must_use]
    pub const fn pty_resize_count(&self) -> u64 {
        self.pty_resizes.count
    }

    pub(crate) fn with_term_lock<R>(&self, f: impl FnOnce(&Term<TerminalEventProxy>) -> R) -> R {
        let term = self.term.lock();
        f(&term)
    }

    /// As [`Self::with_term_lock`], or `None` when the lock is busy.
    pub(crate) fn try_with_term_lock<R>(&self, f: impl FnOnce(&Term<TerminalEventProxy>) -> R) -> Option<R> {
        let term = self.term.try_lock_unfair()?;
        Some(f(&term))
    }

    #[cfg(test)]
    pub(crate) fn feed_test_bytes(&self, bytes: &[u8]) {
        let mut parser =
            alacritty_terminal::vte::ansi::Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::default();
        {
            let mut term = self.term.lock();
            parser.advance(&mut *term, bytes);
        }
        self.output_wake.bump_generation();
    }

    /// From here on, only `feed_test_bytes` and the test raise the output generation of this terminal.
    /// The event loop keeps the former state, because it can also wake without output after an input.
    /// Call this before `sync_handle`. The end of the program does not show in the new state.
    #[cfg(test)]
    pub(crate) fn ignore_event_loop_wakes(&mut self) {
        self.output_wake = Arc::default();
        let wake = Arc::clone(&self.output_wake);
        self.message_queue =
            crate::panel::conversation::PanelMessageQueueHandle::with_wake(Arc::new(move || wake.wake_on_event()));
    }

    #[cfg(test)]
    pub(crate) fn resize_test_grid(&mut self, rows: u16, cols: u16) {
        let old_cols = self.cols;
        self.rows = rows.max(1);
        self.cols = cols.max(2);
        self.resize_grid_locked(old_cols, self.rows, self.cols);
        self.output_wake.bump_generation();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use std::collections::HashMap;

    #[cfg(target_os = "linux")]
    use super::current_cwd_for_pid;
    use super::{
        ClipboardTarget, ClipboardWrite, HorizonOscTitle, RuntimeTitle, Terminal, TerminalDimensions,
        TerminalEventProxy, TerminalSpawnOptions, TerminalSshTrust, default_terminal_rgb, queue_debounced_pty_resize,
        replay_terminal_bytes, should_debounce_pty_resize,
    };
    use alacritty_terminal::event::Event;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    use alacritty_terminal::sync::FairMutex;
    use alacritty_terminal::term::{self, Term, TermMode};
    use std::sync::Arc;
    use std::sync::mpsc;

    #[test]
    fn terminal_dimensions_clamp_to_supported_minimums() {
        let dimensions = TerminalDimensions::new(0, 1);

        assert_eq!(dimensions.screen_lines(), 1);
        assert_eq!(dimensions.columns(), 2);
        assert_eq!(dimensions.total_lines(), 1);
    }

    #[test]
    fn indexed_color_cube_matches_xterm_steps() {
        let color = default_terminal_rgb(21);

        assert_eq!((color.r, color.g, color.b), (0, 0, 255));
    }

    #[test]
    fn shutdown_with_timeout_waits_for_pty_exit() {
        // An interactive shell can lose a hangup that arrives while it starts, and
        // then it never ends. This child reports that its trap is set, and it needs
        // some time to end, so a shutdown that does not wait is visible.
        let state = tempfile::tempdir().expect("fixture directory");
        let script = "trap 'sleep 0.3; exit 0' HUP; : > ready; while :; do sleep 0.01; done";
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
            cwd: Some(state.path().to_path_buf()),
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 256,
            window_id: 41,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: true,
        })
        .expect("terminal should spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.path().join("ready").exists() {
            assert!(Instant::now() < deadline, "the child did not set its trap");
            std::thread::sleep(Duration::from_millis(2));
        }

        assert!(
            terminal.shutdown_with_timeout(Duration::from_secs(10)),
            "the child ends on the hangup, so the shutdown must complete"
        );
        assert!(
            terminal.pty_released(),
            "a complete shutdown must have waited for the child and released the PTY"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn current_cwd_for_pid_reads_procfs_cwd() {
        let cwd = current_cwd_for_pid(std::process::id()).expect("cwd");
        assert_eq!(cwd, std::env::current_dir().expect("current dir"));
    }

    #[test]
    fn replay_clears_stale_fullscreen_modes_from_transcripts() {
        let term = test_term();
        replay_terminal_bytes(
            &term,
            b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b=\x1b[?1h\x1b[?25l",
        );

        let mode = *term.lock().mode();
        assert_eq!(mode, TermMode::default());
    }

    #[test]
    fn parse_retired_horizon_notify_title_is_ignored() {
        assert_eq!(
            Terminal::parse_horizon_title("HORIZON_NOTIFY:attention:Need review"),
            Some(HorizonOscTitle::Ignore),
        );
    }

    #[test]
    fn parse_horizon_title_set_command() {
        assert_eq!(
            Terminal::parse_horizon_title("HORIZON_TITLE:set:Fix issue #42"),
            Some(HorizonOscTitle::SetTitle("Fix issue #42".to_string())),
        );
    }

    #[test]
    fn parse_horizon_title_clear_command() {
        assert_eq!(
            Terminal::parse_horizon_title("HORIZON_TITLE:clear"),
            Some(HorizonOscTitle::ClearTitle),
        );
    }

    #[test]
    fn parse_invalid_horizon_title_command_is_ignored() {
        assert_eq!(
            Terminal::parse_horizon_title("HORIZON_TITLE:rename:Fix issue #42"),
            Some(HorizonOscTitle::Ignore),
        );
    }

    fn spawn_test_terminal() -> Terminal {
        // These tests only exercise local event handling, so use a
        // short-lived child process instead of an interactive shell.
        // That keeps PTY teardown deterministic on macOS runners.
        let (program, args) = exiting_command();
        Terminal::spawn(TerminalSpawnOptions {
            program,
            args,
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 256,
            window_id: 41,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: true,
        })
        .expect("terminal should spawn")
    }

    fn exiting_command() -> (String, Vec<String>) {
        (
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string()),
            vec!["-c".to_string(), "exit".to_string()],
        )
    }

    #[test]
    fn asynchronous_teardown_remains_observable_after_the_handle_is_taken() {
        let mut terminal = spawn_test_terminal();
        let completed = Arc::new(AtomicUsize::new(0));
        terminal.request_shutdown();
        assert!(terminal.begin_async_join(&completed));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while completed.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(completed.load(Ordering::Acquire), 1);
        assert!(terminal.wait_for_shutdown(Duration::ZERO));
        assert!(terminal.shutdown_with_timeout(Duration::ZERO));
    }

    #[test]
    fn retired_horizon_notify_event_does_not_overwrite_title() {
        let mut terminal = spawn_test_terminal();
        terminal.title = RuntimeTitle::Open("Existing title".to_string());

        terminal.handle_event(Event::Title("HORIZON_NOTIFY:info:Saved".to_string()));

        assert_eq!(terminal.title(), "Existing title");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn retired_horizon_notify_does_not_unlock_horizon_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("HORIZON_TITLE:set:Build running".to_string()));
        terminal.handle_event(Event::Title("HORIZON_NOTIFY:info:Saved".to_string()));
        terminal.handle_event(Event::Title(": horizon".to_string()));

        assert_eq!(terminal.title(), "Build running");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn horizon_title_set_event_updates_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("HORIZON_TITLE:set:Build running".to_string()));

        assert_eq!(terminal.title(), "Build running");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn horizon_title_clear_event_clears_existing_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("HORIZON_TITLE:set:Build running".to_string()));
        terminal.handle_event(Event::Title("HORIZON_TITLE:clear".to_string()));

        assert!(terminal.title().is_empty());
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn invalid_horizon_title_event_does_not_clobber_existing_title() {
        let mut terminal = spawn_test_terminal();
        terminal.title = RuntimeTitle::Open("Build running".to_string());

        terminal.handle_event(Event::Title("HORIZON_TITLE:rename:other".to_string()));

        assert_eq!(terminal.title(), "Build running");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn later_horizon_title_set_replaces_pinned_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("HORIZON_TITLE:set:First task".to_string()));
        terminal.handle_event(Event::Title(
            "HORIZON_TITLE:set:PR comments: Docker lifecycle".to_string(),
        ));

        assert_eq!(terminal.title(), "PR comments: Docker lifecycle");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn ordinary_terminal_title_does_not_replace_horizon_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title(
            "HORIZON_TITLE:set:PR comments: Docker lifecycle".to_string(),
        ));
        terminal.handle_event(Event::Title(": horizon".to_string()));
        terminal.handle_event(Event::ResetTitle);

        assert_eq!(terminal.title(), "PR comments: Docker lifecycle");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn clearing_horizon_title_allows_ordinary_titles_again() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("HORIZON_TITLE:set:Build running".to_string()));
        terminal.handle_event(Event::Title("HORIZON_TITLE:clear".to_string()));
        terminal.handle_event(Event::Title("cargo test".to_string()));

        assert_eq!(terminal.title(), "cargo test");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn full_text_lines_preserve_unicode_matrix() {
        let mut terminal = spawn_test_terminal();

        replay_terminal_bytes(
            &terminal.term,
            "ascii æøå åäö\r\nmixed 你 e\u{0301} ✈\u{fe0f}\r\n".as_bytes(),
        );

        let (lines, total_lines) = terminal.full_text_lines(terminal.rows().into());

        assert_eq!(total_lines, usize::from(terminal.rows()));
        assert_eq!(lines, vec!["ascii æøå åäö", "mixed 你 e\u{0301} ✈\u{fe0f}"]);
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn line_selection_preserves_unicode_content() {
        let mut terminal = spawn_test_terminal();

        replay_terminal_bytes(&terminal.term, "æøå åäö 你 e\u{0301} ✈\u{fe0f}".as_bytes());
        terminal.start_selection(SelectionType::Lines, 0, 0, Side::Left);

        assert_eq!(
            terminal.selection_to_string(),
            Some("æøå åäö 你 e\u{0301} ✈\u{fe0f}\n".to_string())
        );
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn selection_over_blank_cells_yields_no_text_to_copy() {
        let mut terminal = spawn_test_terminal();

        replay_terminal_bytes(&terminal.term, b"abc");
        terminal.start_selection(SelectionType::Simple, 5, 0, Side::Left);
        terminal.update_selection(5, 12, Side::Right);

        assert!(terminal.has_selection());
        assert_eq!(terminal.selection_to_string(), None);
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn horizon_title_replaces_ordinary_terminal_title() {
        let mut terminal = spawn_test_terminal();

        terminal.handle_event(Event::Title("vim src/main.rs".to_string()));
        terminal.handle_event(Event::Title("HORIZON_TITLE:set:Build running".to_string()));

        assert_eq!(terminal.title(), "Build running");
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    fn test_term() -> Arc<FairMutex<Term<TerminalEventProxy>>> {
        let (event_tx, _event_rx) = mpsc::channel();
        let dimensions = TerminalDimensions::new(24, 80);
        let config = term::Config {
            scrolling_history: 256,
            kitty_keyboard: true,
            ..term::Config::default()
        };

        Arc::new(FairMutex::new(Term::new(
            config,
            &dimensions,
            TerminalEventProxy::new(
                event_tx,
                Arc::new(super::OutputWakeState::default()),
                TerminalSshTrust::default(),
            ),
        )))
    }

    #[test]
    fn queue_debounced_pty_resize_preserves_first_request_time() {
        let first = std::time::Instant::now();
        let second = first + Duration::from_millis(40);
        let mut pending = None;

        queue_debounced_pty_resize(&mut pending, first);
        queue_debounced_pty_resize(&mut pending, second);

        assert_eq!(pending, Some(first));
    }

    #[test]
    fn should_debounce_pty_resize_skips_alt_screen() {
        assert!(should_debounce_pty_resize(true, TermMode::empty()));
        assert!(!should_debounce_pty_resize(true, TermMode::ALT_SCREEN));
        assert!(!should_debounce_pty_resize(false, TermMode::empty()));
    }

    #[test]
    fn osc52_copy_requests_queue_per_target_for_the_host() {
        let mut terminal = spawn_test_terminal();
        replay_terminal_bytes(&terminal.term, b"\x1b]52;c;SGVsbG8=\x07\x1b]52;p;V29ybGQ=\x07");
        terminal.process_events();

        assert_eq!(
            terminal.take_clipboard_writes(),
            vec![
                ClipboardWrite {
                    target: ClipboardTarget::Clipboard,
                    text: "Hello".to_string()
                },
                ClipboardWrite {
                    target: ClipboardTarget::Selection,
                    text: "World".to_string()
                },
            ]
        );
        assert!(terminal.take_clipboard_writes().is_empty());
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn restoring_a_transcript_does_not_replay_old_osc52_copies() {
        let (program, args) = exiting_command();
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program,
            args,
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 256,
            window_id: 42,
            replay_bytes: b"\x1b]52;c;SGVsbG8=\x07".to_vec(),
            env: HashMap::new(),
            kitty_keyboard: true,
        })
        .expect("terminal should spawn");
        terminal.process_events();

        assert!(terminal.take_clipboard_writes().is_empty());
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn clickable_at_point_returns_osc8_uri_for_labeled_text() {
        let mut terminal = spawn_test_terminal();
        replay_terminal_bytes(&terminal.term, b"Read \x1b]8;;https://x.ai/terms\x07Terms\x1b]8;;\x07");

        assert_eq!(
            terminal.clickable_at_point(0, 5),
            Some("https://x.ai/terms".to_string())
        );
        assert_eq!(
            terminal.hyperlink_at_point(0, 9),
            Some("https://x.ai/terms".to_string())
        );
        assert!(terminal.has_hyperlink_at_point(0, 9));
        assert_eq!(terminal.hyperlink_at_point(0, 0), None);
        assert!(!terminal.has_hyperlink_at_point(0, 0));
        assert_eq!(terminal.clickable_at_point(0, 0), None);
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }

    #[test]
    fn clickable_at_point_joins_hard_wrapped_url_rows_but_not_paths() {
        let mut terminal = spawn_test_terminal();
        let url = format!("https://example.com/{}", "a".repeat(100));
        let (url_head, url_tail) = url.split_at(80);
        let path = format!("/tmp/{}", "b".repeat(75));
        let row_filling_url = format!("https://example.com/{}", "c".repeat(60));
        replay_terminal_bytes(
            &terminal.term,
            format!("{url_head}\r\n{url_tail}\r\n{path}\r\nc/file.rs\r\n{row_filling_url}\r\n/tmp/file.rs").as_bytes(),
        );

        assert_eq!(terminal.clickable_at_point(0, 79), Some(url.clone()));
        assert_eq!(terminal.clickable_at_point(1, 3), Some(url));
        assert_eq!(terminal.clickable_at_point(2, 10), Some(path));
        assert_eq!(terminal.clickable_at_point(3, 3), Some("c/file.rs".to_string()));
        assert_eq!(terminal.clickable_at_point(4, 30), Some(row_filling_url));
        assert_eq!(terminal.clickable_at_point(5, 3), Some("/tmp/file.rs".to_string()));
        assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
    }
}
