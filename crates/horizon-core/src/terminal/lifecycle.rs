use std::os::unix::net::UnixStream;

use horizon_pty_tap::frames::{self, Frame, Hello};

use super::answer_input::can_answer;
use super::line_marks::LineMarks;
use super::{
    Arc, AtomicUsize, ClearMark, ClearMarker, Cow, Duration, Error, EventLoop, FairMutex, Msg, Ordering, OutputWake,
    OutputWakeState, PendingClipboard, PtyOptions, ReplayRestoreState, ReplayStart, Result, Shell, Term, Terminal,
    TerminalDimensions, TerminalEventProxy, TerminalSpawnOptions, TerminalSshTrust, WindowSize, drain_replay_events,
    mpsc, replay_live_bytes, replay_terminal_bytes, term, tty,
};
use crate::sync::SyncInputDispatch;

/// The time that an attach waits for the hello of its holder.
const HELLO_BOUND: Duration = crate::panel_holder::READ_BOUND;

/// The size of the terminal that `options` names.
fn window_size_of(options: &TerminalSpawnOptions) -> WindowSize {
    WindowSize {
        num_lines: options.rows.max(1),
        num_cols: options.cols.max(2),
        cell_width: options.cell_width.max(1),
        cell_height: options.cell_height.max(1),
    }
}

/// Reads the hello of a holder and the replay that follows it, which reaches the
/// grid before the live output of its program.
///
/// # Errors
///
/// Returns why the holder answers no hello, or no replay that its hello names.
#[allow(dead_code)] // Used by panel_holder in follow-up PR.
pub(crate) fn holder_hello(socket: &mut UnixStream) -> Result<(Hello, Vec<u8>)> {
    crate::panel_holder::apply_read_timeout(socket, HELLO_BOUND)
        .map_err(|error| Error::Pty(format!("the link of the holder takes no bound: {error}")))?;
    let answered =
        frames::read_one(socket).map_err(|error| Error::Pty(format!("the holder answered no hello: {error}")))?;
    let hello = match answered {
        Frame::Hello(hello) => hello,
        Frame::Refusal => return Err(Error::Pty("the holder of this panel serves another client".to_owned())),
        other => return Err(Error::Pty(format!("the holder answered the frame {}", other.kind()))),
    };
    let target = usize::try_from(hello.ring_len).map_err(|_| {
        Error::Pty(format!(
            "the holder replay of {} bytes is above the bound",
            hello.ring_len
        ))
    })?;
    if target > frames::MAX_REPLAY_BYTES {
        return Err(Error::Pty(format!(
            "the holder replay of {target} bytes is above the bound of {} bytes",
            frames::MAX_REPLAY_BYTES
        )));
    }
    // The ring arrives in replay frames of at most the bound of one frame.
    let mut replay = Vec::with_capacity(target);
    while replay.len() < target {
        match frames::read_one(socket).map_err(|error| Error::Pty(format!("the holder answered no replay: {error}")))? {
            Frame::Replay(bytes) => {
                if bytes.is_empty() {
                    return Err(Error::Pty("the holder sent an empty replay frame".to_owned()));
                }
                if replay.len().saturating_add(bytes.len()) > target {
                    return Err(Error::Pty(format!(
                        "the holder replay exceeded the declared {target} bytes"
                    )));
                }
                replay.extend_from_slice(&bytes);
            }
            other => return Err(Error::Pty(format!("the holder answered the frame {}", other.kind()))),
        }
    }
    Ok((hello, replay))
}

/// Opens the terminal of `program` with its arguments, its folder and its
/// environment, and starts it in that terminal.
///
/// The holder of a panel owns the same terminal without a `Terminal`, so both
/// users open and start it here instead of each writing the options of a PTY.
///
/// # Errors
///
/// Returns why the system cannot open the terminal or start the program.
pub(crate) fn open_pty(
    program: String,
    args: Vec<String>,
    cwd: Option<std::path::PathBuf>,
    env: std::collections::HashMap<String, String>,
    window_size: WindowSize,
    window_id: u64,
) -> Result<tty::Pty> {
    // A terminal holds files, so the limit allows one before it starts.
    let _ = crate::open_files::raise_limit();
    tty::setup_env();
    let pty_options = PtyOptions {
        shell: Some(Shell::new(program, args)),
        working_directory: cwd,
        drain_on_exit: true,
        env,
    };
    tty::new(&pty_options, window_size, window_id).map_err(|error| Error::Pty(error.to_string()))
}

impl Terminal {
    /// Spawn a terminal session backed by `alacritty_terminal`.
    ///
    /// # Errors
    ///
    /// Returns an error if the PTY or event loop cannot be created.
    pub fn spawn(options: TerminalSpawnOptions) -> Result<Self> {
        Self::spawn_guarded(options, TerminalSshTrust::default(), PtyOutput::Shown)
    }

    /// Spawn a terminal that shows `options.replay_bytes` and none of its process's output.
    ///
    /// A snapshot runs a process that exits at once only because a terminal needs a PTY.
    /// That output must not reach the snapshot: a console that clears its screen on the
    /// first paint would push the replayed text into scrollback and leave the panel
    /// blank, and one that names itself in the title would rename it.
    ///
    /// # Errors
    ///
    /// Returns an error if the PTY or event loop cannot be created.
    pub(crate) fn spawn_snapshot(options: TerminalSpawnOptions) -> Result<Self> {
        Self::spawn_guarded(options, TerminalSshTrust::default(), PtyOutput::Discarded)
    }

    /// Attaches a terminal to the holder of its panel, which `socket` reaches.
    ///
    /// The hello of the holder names the program and its start time, and the replay
    /// that follows it reaches the grid before the live output of the program.
    /// This call blocks for `repaint_pause` between the two sizes of the attach.
    ///
    /// # Errors
    ///
    /// Returns why the link of the holder cannot start.
    pub fn spawn_attached(
        mut options: TerminalSpawnOptions,
        socket: UnixStream,
        hello: Hello,
        replay: Vec<u8>,
        repaint_pause: Duration,
    ) -> Result<Self> {
        options.replay_bytes = replay;
        let pty = horizon_pty_tap::PanelPty::attached(socket, window_size_of(&options), repaint_pause)
            .map_err(|error| Error::Pty(format!("failed to attach the pty of the panel: {error}")))?;
        let holder = pty.holder_close();
        let child_start_time = Arc::new(std::sync::OnceLock::new());
        let _ = child_start_time.set(hello.start_time);
        Self::on_pty(
            options,
            TerminalSshTrust::default(),
            PtyOutput::Shown,
            pty,
            Some(hello.pid),
            child_start_time,
            holder,
        )
    }

    /// Create an in-memory terminal with replayed text and no PTY or child process.
    ///
    /// Used for panels waiting on background startup or displaying a startup error
    /// without opening a PTY or spawning a process on the UI thread.
    #[must_use]
    pub fn new_static(
        rows: u16,
        cols: u16,
        scrollback_limit: usize,
        kitty_keyboard: bool,
        replay_bytes: &[u8],
        child_exited: bool,
    ) -> Self {
        let rows = rows.max(1);
        let cols = cols.max(2);
        let scrollback_limit = scrollback_limit.max(1);
        let cell_width = 8;
        let cell_height = 17;
        let dimensions = TerminalDimensions::new(rows, cols);
        let terminal_config = term::Config {
            scrolling_history: scrollback_limit,
            kitty_keyboard,
            ..term::Config::default()
        };
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let event_loop_proxy = TerminalEventProxy::new(event_tx, Arc::clone(&output_wake), TerminalSshTrust::default());
        let term = Arc::new(FairMutex::new(Term::new(
            terminal_config,
            &dimensions,
            event_loop_proxy,
        )));
        let replay_restore = if replay_bytes.is_empty() {
            ReplayRestoreState::default()
        } else {
            replay_terminal_bytes(&term, replay_bytes);
            drain_replay_events(&event_rx)
        };
        output_wake.restore_title(&replay_restore.title);
        let queue_wake = Arc::clone(&output_wake);
        let message_queue = crate::panel::conversation::PanelMessageQueueHandle::with_wake(Arc::new(move || {
            queue_wake.wake_on_event();
        }));
        Self {
            work_owner: None,
            shutdown_complete: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            work_continuation: crate::agent_work::WorkContinuation::default(),
            output_wake: Arc::clone(&output_wake),
            term,
            event_sender: None,
            sync_mirror: None,
            pending_start_input: None,
            event_rx,
            event_loop_handle: None,
            child_start_time: Arc::new(std::sync::OnceLock::new()),
            child_pid: None,
            holder: None,
            kept_through_restart: false,
            replay_start: ReplayStart::Ordinary,
            clear_mark: ClearMark::new(),
            message_queue,
            rows,
            cols,
            cell_width,
            cell_height,
            scrollback_limit,
            title: replay_restore.title,
            pending_clipboard: PendingClipboard::default(),
            line_marks: std::sync::Mutex::new(LineMarks::default()),
            pty_resizes: Box::default(),
            child_exited,
            answered_query: false,
            child_exit_status: None,
        }
    }

    /// Append VT bytes into a PTY-less static terminal and bump its output
    /// generation so incremental conversation streaming can be driven in tests.
    pub fn feed_static_bytes(&self, bytes: &[u8]) {
        if self.event_sender.is_some() || bytes.is_empty() {
            return;
        }
        replay_live_bytes(&self.term, bytes);
        self.output_wake.bump_generation();
    }

    /// Count one input of a PTY-less static terminal. It has no process that takes an input, so a normal write does not
    /// count there. The test gives the time.
    pub fn note_static_input(&self, bytes: &[u8], at_millis: i64) {
        if self.event_sender.is_none() {
            let answer_at_millis = can_answer(bytes).then_some(at_millis);
            let _ = self.output_wake.count_input_at(None, bytes, answer_at_millis, || true);
        }
    }

    /// Create an in-memory waiting terminal that buffers keystrokes and pastes
    /// (up to [`super::MAX_PENDING_START_INPUT_BYTES`]) until the live PTY attaches.
    #[must_use]
    pub(crate) fn new_starting(
        rows: u16,
        cols: u16,
        scrollback_limit: usize,
        kitty_keyboard: bool,
        replay_bytes: &[u8],
    ) -> Self {
        let mut terminal = Self::new_static(rows, cols, scrollback_limit, kitty_keyboard, replay_bytes, false);
        terminal.pending_start_input = Some(std::sync::Mutex::new(Vec::new()));
        terminal
    }

    /// Drains any input buffered while this terminal was waiting for its PTY.
    pub(crate) fn take_pending_start_input(&mut self) -> Vec<u8> {
        let Some(buffer) = self.pending_start_input.take() else {
            return Vec::new();
        };
        buffer.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub(crate) fn dimensions_and_cell_size(&self) -> (u16, u16, u16, u16) {
        (self.rows, self.cols, self.cell_width, self.cell_height)
    }

    fn spawn_guarded(options: TerminalSpawnOptions, trust: TerminalSshTrust, output: PtyOutput) -> Result<Self> {
        let window_size = window_size_of(&options);
        let pty = open_pty(
            options.program.clone(),
            options.args.clone(),
            options.cwd.clone(),
            options.env.clone(),
            window_size,
            options.window_id,
        )?;
        let child_pid = Some(pty.child().id());
        let child_start_time = child_pid.map(crate::process::start_identity).unwrap_or_default();
        let pty = horizon_pty_tap::PanelPty::local(pty)
            .map_err(|error| Error::Pty(format!("failed to read the pty of the panel: {error}")))?;
        Self::on_pty(options, trust, output, pty, child_pid, child_start_time, None)
    }

    /// Starts the event loop of a terminal on `pty`, with the replay of `options`,
    /// and answers that terminal.
    fn on_pty(
        options: TerminalSpawnOptions,
        trust: TerminalSshTrust,
        output: PtyOutput,
        mut pty: horizon_pty_tap::PanelPty,
        child_pid: Option<u32>,
        child_start_time: Arc<std::sync::OnceLock<Option<String>>>,
        holder: Option<horizon_pty_tap::HolderClose>,
    ) -> Result<Self> {
        let rows = options.rows.max(1);
        let cols = options.cols.max(2);
        let scrollback_limit = options.scrollback_limit.max(1);
        let cell_width = options.cell_width.max(1);
        let cell_height = options.cell_height.max(1);
        let dimensions = TerminalDimensions::new(rows, cols);
        let terminal_config = term::Config {
            scrolling_history: scrollback_limit,
            kitty_keyboard: options.kitty_keyboard,
            ..term::Config::default()
        };
        let replay_bytes = options.replay_bytes;
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let clear_mark = ClearMark::new();
        let clear_marker = ClearMarker::of_launch(&options.env);
        let event_loop_proxy =
            TerminalEventProxy::new(event_tx, Arc::clone(&output_wake), trust).with_clear_marker(clear_marker.clone());
        let term_proxy = event_loop_proxy.clone();

        let term = Arc::new(FairMutex::new(Term::new(terminal_config, &dimensions, term_proxy)));
        let replay_restore = if replay_bytes.is_empty() {
            ReplayRestoreState::default()
        } else {
            match (&holder, &clear_marker) {
                (Some(_), Some(marker)) => marker.replay(&clear_mark, &mut *term.lock(), &replay_bytes),
                (Some(_), None) => replay_live_bytes(&term, &replay_bytes),
                (None, _) => replay_terminal_bytes(&term, &replay_bytes),
            }
            drain_replay_events(&event_rx)
        };
        output_wake.restore_title(&replay_restore.title);
        let pty_term = match output {
            PtyOutput::Shown => term.clone(),
            PtyOutput::Discarded => Arc::new(FairMutex::new(Term::new(
                term::Config {
                    scrolling_history: 0,
                    ..term::Config::default()
                },
                &dimensions,
                TerminalEventProxy::exit_only(event_loop_proxy.event_tx.clone(), Arc::clone(&output_wake)),
            ))),
        };
        if let (PtyOutput::Shown, Some(marker)) = (output, clear_marker) {
            let stop = marker.stop(clear_mark.clone(), Arc::clone(&term), event_loop_proxy.clone());
            if let Err(error) = pty.stop_at(stop) {
                tracing::warn!(%error, "a clear of this program keeps no rows in the history");
            }
        }
        let event_loop = EventLoop::new(pty_term, event_loop_proxy, pty, true, false)
            .map_err(|error| Error::Pty(format!("failed to initialize terminal event loop: {error}")))?;
        let event_sender = Some(event_loop.channel());
        let event_loop_handle = Some(event_loop.spawn());

        let mut terminal = Self {
            work_owner: None,
            shutdown_complete: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            work_continuation: crate::agent_work::WorkContinuation::default(),
            output_wake: Arc::clone(&output_wake),
            term,
            event_sender,
            sync_mirror: None,
            pending_start_input: None,
            event_rx,
            event_loop_handle,
            child_start_time,
            child_pid,
            replay_start: if holder.is_some() {
                ReplayStart::from_holder(&replay_bytes)
            } else {
                ReplayStart::Ordinary
            },
            clear_mark,
            message_queue: {
                let queue_wake = Arc::clone(&output_wake);
                crate::panel::conversation::PanelMessageQueueHandle::with_wake(Arc::new(move || {
                    queue_wake.wake_on_event();
                }))
            },
            holder,
            kept_through_restart: false,
            rows,
            cols,
            cell_width,
            cell_height,
            scrollback_limit,
            title: replay_restore.title,
            pending_clipboard: PendingClipboard::default(),
            line_marks: std::sync::Mutex::new(LineMarks::default()),
            pty_resizes: Box::default(),
            child_exited: false,
            answered_query: false,
            child_exit_status: None,
        };
        terminal.process_events();
        Ok(terminal)
    }

    #[must_use]
    pub fn pending_work_resume(&self) -> Option<crate::agent_work::AskReason> {
        self.work_continuation.pending()
    }

    /// Attaches the window wake callback so new terminal events can schedule an
    /// undrawn pass when the window draws no frame.
    pub fn attach_output_wake(&self, wake: &OutputWake) {
        self.output_wake.attach(wake);
    }

    /// Whether the program sent an event that [`Self::process_events`] did not
    /// take yet: output, a question, a title, or its end.
    #[must_use]
    pub fn has_unread_event(&self) -> bool {
        self.output_wake.unread()
    }

    /// Write input from an agent, the conversation composer or another program path. On a Sync mirror the home
    /// classifies the bytes, so a composer paste keeps its guard.
    pub fn write_input(&self, bytes: &[u8]) {
        self.write_input_with_receipt(bytes);
    }

    /// Write classified input once and report whether the Sync mirror queued the whole batch.
    pub fn write_input_with_receipt(&self, bytes: &[u8]) -> SyncInputDispatch {
        self.write_input_as(bytes, super::MirrorInputKind::Classified, can_answer(bytes))
    }

    /// Write the reports or the arrow keys of the wheel. They are an input, but never an answer.
    pub fn write_wheel(&self, bytes: &[u8]) {
        self.write_input_as(bytes, super::MirrorInputKind::Classified, false);
    }

    /// Write bytes that the user typed or pasted in the Terminal view. On a Sync mirror the home writes them as
    /// direct terminal input, also while an agent shows a screen that the composer cannot answer.
    pub fn write_terminal_input(&self, bytes: &[u8]) {
        self.write_input_as(bytes, super::MirrorInputKind::DirectTerminal, can_answer(bytes));
    }

    fn write_input_as(&self, bytes: &[u8], kind: super::MirrorInputKind, can_answer: bool) -> SyncInputDispatch {
        if let Some(buffer) = &self.pending_start_input {
            if !bytes.is_empty() {
                let mut pending = buffer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let remaining = super::MAX_PENDING_START_INPUT_BYTES.saturating_sub(pending.len());
                if remaining > 0 {
                    pending.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                }
            }
            return SyncInputDispatch::Untracked;
        }
        if let Some(mirror) = &self.sync_mirror {
            return mirror.forward_input(bytes, kind);
        }
        self.work_continuation.note_input(bytes);
        if let Some(owner) = &self.work_owner {
            owner.note_input(bytes);
        }
        self.note_line_mark_input(bytes);
        let answer_at_millis = can_answer.then(crate::panel::current_unix_millis);
        let _ = self
            .output_wake
            .count_input_at(None, bytes, answer_at_millis, || self.write_protocol(bytes));
        SyncInputDispatch::Untracked
    }

    /// Write `bytes` as one answer, only while no other input was counted after `count`. Returns whether it went out.
    pub(crate) fn write_input_if_untouched(&self, count: u64, bytes: &[u8]) -> bool {
        if self.pending_start_input.is_some() {
            return false;
        }
        if let Some(mirror) = &self.sync_mirror {
            return self.output_wake.input_count() == count
                && !matches!(
                    mirror.forward_input(bytes, super::MirrorInputKind::Classified),
                    SyncInputDispatch::Refused
                );
        }
        let sent = self.output_wake.count_input(Some(count), bytes, || {
            self.work_continuation.note_input(bytes);
            if let Some(owner) = &self.work_owner {
                owner.note_input(bytes);
            }
            self.write_protocol(bytes)
        });
        if sent.is_some() {
            self.note_line_mark_input(bytes);
        }
        sent.is_some()
    }

    /// Forward pointer motion without treating a hover as a user decision.
    pub fn write_pointer_motion(&self, bytes: &[u8]) {
        self.write_protocol(bytes);
    }

    /// Send bytes to the process and return whether its event loop took them.
    pub(super) fn write_protocol(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        let Some(sender) = &self.event_sender else {
            return false;
        };
        sender
            .send(Msg::Input(Cow::Owned(bytes.to_vec())))
            .inspect_err(|error| tracing::debug!("failed to forward terminal input: {error}"))
            .is_ok()
    }

    pub fn request_shutdown(&mut self) {
        if self.event_loop_handle.is_none() {
            return;
        }
        let Some(sender) = &self.event_sender else { return };
        let _ = sender
            .send(Msg::Shutdown)
            .map_err(|error| tracing::debug!("failed to stop terminal event loop: {error}"));
    }

    #[must_use]
    pub fn wait_for_shutdown(&mut self, timeout: Duration) -> bool {
        enum JoinStatus {
            Complete,
            Panicked,
        }

        let Some(event_loop_handle) = self.event_loop_handle.take() else {
            return self.shutdown_complete.load(Ordering::Acquire);
        };

        let (shutdown_tx, shutdown_rx) = mpsc::sync_channel(1);
        let completed = Arc::clone(&self.shutdown_complete);
        std::thread::spawn(move || {
            // Drop the joined event loop on this helper thread so PTY teardown
            // cannot block the UI thread in `Pty::drop`.
            let status = match event_loop_handle.join() {
                Ok(_) => JoinStatus::Complete,
                Err(_) => JoinStatus::Panicked,
            };
            completed.store(true, Ordering::Release);
            let _ = shutdown_tx.send(status);
        });

        match shutdown_rx.recv_timeout(timeout) {
            Ok(JoinStatus::Complete) => true,
            Ok(JoinStatus::Panicked) => {
                tracing::warn!("terminal event loop panicked during shutdown");
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => false,
        }
    }

    pub(crate) fn live_process(&self) -> Option<crate::runtime_state::LivePanelProcess> {
        if self.child_exited
            || self.shutdown_complete.load(Ordering::Acquire)
            || self
                .event_loop_handle
                .as_ref()
                .is_none_or(std::thread::JoinHandle::is_finished)
        {
            return None;
        }
        let pid = self.child_pid?;
        #[cfg(target_os = "linux")]
        let start_time = self
            .child_start_time
            .get()
            .and_then(|value| value.as_deref())
            .and_then(|value| value.strip_prefix("linux:"))
            .and_then(|ticks| ticks.parse::<u64>().ok());
        Some(crate::runtime_state::LivePanelProcess {
            pid,
            #[cfg(target_os = "linux")]
            start_time,
        })
    }

    /// The process that this terminal started, while it still runs, with the
    /// value that tells it from a later process that took the same id.
    ///
    /// An attached terminal started no process: the program of its panel is a
    /// child of its holder, and the holder owns its end.
    #[must_use]
    pub(crate) fn hanging_child(&self) -> Option<crate::process::HangingChild> {
        if self.holder.is_some() || self.child_exited || self.shutdown_complete.load(Ordering::Acquire) {
            return None;
        }
        Some(crate::process::HangingChild::new(
            self.child_pid?,
            Arc::clone(&self.child_start_time),
        ))
    }

    pub(crate) fn take_for_deferred_shutdown(&mut self) -> Option<DeferredTerminalShutdown> {
        let sender = self.event_sender.clone()?;
        let handle = self.event_loop_handle.take()?;
        let was_held = self.holder.take().is_some();
        Some(DeferredTerminalShutdown {
            // A held program keeps running when Horizon exits; do not send ESC
            // or suspend its work ledger during shutdown.
            work_owner: (!was_held).then(|| self.work_owner.clone()).flatten(),
            sender,
            handle,
            terminal_done: Arc::clone(&self.shutdown_complete),
        })
    }

    pub(crate) fn owned_process_id(&self) -> Option<u32> {
        if !self.work_continuation.owns_process
            || self.child_exited
            || self.shutdown_complete.load(Ordering::Acquire)
            || self
                .event_loop_handle
                .as_ref()
                .is_none_or(std::thread::JoinHandle::is_finished)
        {
            return None;
        }
        let pid = self.child_pid?;
        let start_time = self
            .child_start_time
            .get_or_init(|| crate::process::start_time(pid))
            .clone()?;
        let process = crate::process::OwnedProcess { pid, start_time };
        process.still_names_this_process().then_some(pid)
    }

    #[must_use]
    pub fn shutdown_with_timeout(&mut self, timeout: Duration) -> bool {
        self.request_shutdown();
        self.wait_for_shutdown(timeout)
    }

    /// Ends the process group of this terminal with bounded `SIGTERM` and
    /// `SIGKILL` steps after closing the terminal.
    ///
    /// A session recorder such as `script` ignores the hangup of a dropped
    /// terminal and waits for the child under it. Callers without a board
    /// (such as test fixtures) use this off the UI thread so neither process
    /// outlives the panel.
    pub(crate) fn end_program(&mut self, name: &str) {
        let child = self.hanging_child();
        self.request_shutdown();
        self.release_when_exited();

        if let Some(child) = child {
            let _ = crate::panel::termination::end_now(&child, name);
        }
    }

    /// Preparation, cancellation and final evidence stay inside the existing
    /// asynchronous shutdown budget; the UI never waits for repository I/O.
    pub(crate) fn begin_work_shutdown(&mut self, completed: &Arc<AtomicUsize>) -> bool {
        if self.holder.is_some() || self.event_loop_handle.is_none() {
            return false;
        }
        let Some(owner) = self.work_owner.clone().filter(|owner| owner.continues_work()) else {
            return false;
        };
        let Some(sender) = self.event_sender.clone() else {
            return false;
        };
        let Some(handle) = self.event_loop_handle.take() else {
            return false;
        };
        let done = Arc::clone(completed);
        let terminal_done = Arc::clone(&self.shutdown_complete);
        std::thread::spawn(move || {
            let prepared = owner.prepare_suspend();
            if prepared {
                let _ = sender.send(Msg::Input(Cow::Borrowed(b"\x1b")));
                // Separate Input and Shutdown dispatch so the event loop can
                // flush cancellation instead of dropping queued input on exit.
                std::thread::sleep(Duration::from_millis(250));
            }
            let _ = sender.send(Msg::Shutdown);
            if let Ok(joined) = handle.join() {
                // Drop the PTY on this worker, before sealing the transcript.
                drop(joined);
                if prepared {
                    owner.finish_suspend();
                }
            }
            terminal_done.store(true, Ordering::Release);
            done.fetch_add(1, Ordering::Relaxed);
        });
        true
    }

    /// Releases the event loop and its PTY on a helper thread after loop exit.
    /// The grid stays available while cleanup waits for the child process.
    pub(crate) fn release_when_exited(&mut self) {
        let Some(handle) = self.event_loop_handle.take() else {
            return;
        };
        let terminal_done = Arc::clone(&self.shutdown_complete);
        std::thread::spawn(move || {
            // The joined event loop owns the PTY; dropping it here closes it.
            let _ = handle.join();
            terminal_done.store(true, Ordering::Release);
        });
    }

    /// Whether the event loop has ended and its PTY is closed.
    #[cfg(test)]
    pub(crate) fn pty_released(&self) -> bool {
        self.event_loop_handle.is_none() && self.shutdown_complete.load(Ordering::Acquire)
    }

    /// Spawns a background thread to join the event-loop handle, incrementing
    /// `completed` when done. Returns `true` if a join thread was spawned.
    pub(crate) fn begin_async_join(&mut self, completed: &Arc<AtomicUsize>) -> bool {
        let Some(handle) = self.event_loop_handle.take() else {
            return false;
        };
        let _ = self.holder.take();
        let done = Arc::clone(completed);
        let terminal_done = Arc::clone(&self.shutdown_complete);
        std::thread::spawn(move || {
            // Join and drop on this helper thread so PTY teardown cannot block
            // the UI thread.
            let _ = handle.join();
            terminal_done.store(true, Ordering::Release);
            done.fetch_add(1, Ordering::Relaxed);
        });
        true
    }
}

pub(crate) struct DeferredTerminalShutdown {
    work_owner: Option<Arc<crate::agent_work::WorkOwner>>,
    sender: super::EventLoopSender,
    handle: std::thread::JoinHandle<(super::TerminalEventLoop, super::TerminalEventLoopState)>,
    terminal_done: Arc<std::sync::atomic::AtomicBool>,
}

impl DeferredTerminalShutdown {
    pub(crate) fn start(self, completed: &Arc<AtomicUsize>) {
        let done = Arc::clone(completed);
        let Self {
            work_owner,
            sender,
            handle,
            terminal_done,
        } = self;
        if let Some(owner) = work_owner.filter(|owner| owner.continues_work()) {
            std::thread::spawn(move || {
                let prepared = owner.prepare_suspend();
                if prepared {
                    let _ = sender.send(Msg::Input(Cow::Borrowed(b"\x1b")));
                    std::thread::sleep(Duration::from_millis(250));
                }
                let _ = sender.send(Msg::Shutdown);
                if let Ok(joined) = handle.join() {
                    drop(joined);
                    if prepared {
                        owner.finish_suspend();
                    }
                }
                terminal_done.store(true, Ordering::Release);
                done.fetch_add(1, Ordering::Relaxed);
            });
        } else {
            let _ = sender
                .send(Msg::Shutdown)
                .map_err(|error| tracing::debug!("failed to stop terminal event loop: {error}"));
            std::thread::spawn(move || {
                let _ = handle.join();
                terminal_done.store(true, Ordering::Release);
                done.fetch_add(1, Ordering::Relaxed);
            });
        }
    }
}

/// Where the PTY output of a terminal goes.
#[derive(Clone, Copy)]
enum PtyOutput {
    /// Into the grid the panel shows.
    Shown,
    /// Into a scratch grid nobody sees; only the process's exit is reported.
    Discarded,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.request_shutdown();

        // A finished handle still owns the returned PTY. Dropping it here can
        // synchronously wait for the child, so join and destruction stay on a worker.
        self.release_when_exited();
    }
}

// The regression uses a Unix shell and PTY child that ignores SIGHUP.
#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod snapshot_tests;
