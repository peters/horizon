use super::{
    Arc, AtomicUsize, Cow, Duration, Error, EventLoop, FairMutex, Msg, Ordering, OutputWake, OutputWakeState,
    PendingClipboard, PtyOptions, ReplayRestoreState, Result, Shell, Term, Terminal, TerminalDimensions,
    TerminalEventProxy, TerminalSpawnOptions, TerminalSshTrust, WindowSize, drain_replay_events, mpsc,
    replay_terminal_bytes, term, tty,
};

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

    fn spawn_guarded(options: TerminalSpawnOptions, trust: TerminalSshTrust, output: PtyOutput) -> Result<Self> {
        let rows = options.rows.max(1);
        let cols = options.cols.max(2);
        let scrollback_limit = options.scrollback_limit.max(1);
        let cell_width = options.cell_width.max(1);
        let cell_height = options.cell_height.max(1);
        let window_size = WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width,
            cell_height,
        };
        let dimensions = TerminalDimensions::new(rows, cols);
        let terminal_config = term::Config {
            scrolling_history: scrollback_limit,
            kitty_keyboard: options.kitty_keyboard,
            ..term::Config::default()
        };
        let replay_bytes = options.replay_bytes;
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let event_loop_proxy = TerminalEventProxy::new(event_tx, Arc::clone(&output_wake), trust);
        let term_proxy = event_loop_proxy.clone();

        // A terminal holds files, so the limit allows one before it starts.
        let _ = crate::open_files::raise_limit();
        tty::setup_env();

        let pty_options = PtyOptions {
            shell: Some(Shell::new(options.program, options.args)),
            working_directory: options.cwd,
            drain_on_exit: true,
            env: options.env,
        };

        let term = Arc::new(FairMutex::new(Term::new(terminal_config, &dimensions, term_proxy)));
        let replay_restore = if replay_bytes.is_empty() {
            ReplayRestoreState::default()
        } else {
            replay_terminal_bytes(&term, &replay_bytes);
            drain_replay_events(&event_rx)
        };
        let pty =
            tty::new(&pty_options, window_size, options.window_id).map_err(|error| Error::Pty(error.to_string()))?;
        let child_pid = Some(pty.child().id());
        #[cfg(target_os = "linux")]
        let child_start_time = child_pid.and_then(process_start_time);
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
        let event_loop = EventLoop::new(pty_term, event_loop_proxy, pty, true, false)
            .map_err(|error| Error::Pty(format!("failed to initialize terminal event loop: {error}")))?;
        let event_sender = Some(event_loop.channel());
        let event_loop_handle = Some(event_loop.spawn());

        let mut terminal = Self {
            work_owner: None,
            shutdown_complete: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            work_continuation: crate::agent_work::WorkContinuation::default(),
            output_wake,
            term,
            event_sender,
            sync_mirror: None,
            event_rx,
            event_loop_handle,
            #[cfg(target_os = "linux")]
            child_start_time,
            child_pid,
            rows,
            cols,
            cell_width,
            cell_height,
            scrollback_limit,
            title: replay_restore.title,
            pending_clipboard: PendingClipboard::default(),
            pending_pty_resize: None,
            pty_resized: false,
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

    pub fn write_input(&self, bytes: &[u8]) {
        if let Some(mirror) = &self.sync_mirror {
            mirror.forward_input(bytes);
            return;
        }
        self.work_continuation.note_input(bytes);
        if let Some(owner) = &self.work_owner {
            owner.note_input(bytes);
        }
        self.write_protocol(bytes);
    }

    /// Forward pointer motion without treating a hover as a user decision.
    pub fn write_pointer_motion(&self, bytes: &[u8]) {
        self.write_protocol(bytes);
    }

    pub(super) fn write_protocol(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let Some(sender) = &self.event_sender else { return };
        let _ = sender
            .send(Msg::Input(Cow::Owned(bytes.to_vec())))
            .map_err(|error| tracing::debug!("failed to forward terminal input: {error}"));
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
        Some(crate::runtime_state::LivePanelProcess {
            pid,
            #[cfg(target_os = "linux")]
            start_time: self.child_start_time,
        })
    }

    pub(crate) fn take_for_deferred_shutdown(&mut self) -> Option<DeferredTerminalShutdown> {
        let sender = self.event_sender.clone()?;
        let handle = self.event_loop_handle.take()?;
        Some(DeferredTerminalShutdown {
            work_owner: self.work_owner.clone(),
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
        #[cfg(target_os = "linux")]
        if self.child_start_time.is_none() || process_start_time(pid) != self.child_start_time {
            return None;
        }
        Some(pid)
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
        let already_done = self.child_exited || self.shutdown_complete.load(Ordering::Acquire);
        let child_pid = self.child_pid;
        #[cfg(target_os = "linux")]
        let child_start_time = self.child_start_time;

        self.request_shutdown();
        self.release_when_exited();

        if already_done {
            return;
        }
        let Some(pid) = child_pid else {
            return;
        };

        #[cfg(unix)]
        {
            let still_running = || {
                !self.shutdown_complete.load(Ordering::Acquire)
                    && child_process_running(
                        pid,
                        #[cfg(target_os = "linux")]
                        child_start_time,
                    )
            };
            if !still_running() {
                return;
            }
            if !signal_process_group(pid, rustix::process::Signal::TERM, "SIGTERM", name) {
                return;
            }
            if wait_until_ended(still_running, END_AFTER_TERM) {
                return;
            }
            if still_running() {
                let _ = signal_process_group(pid, rustix::process::Signal::KILL, "SIGKILL", name);
                let _ = wait_until_ended(still_running, END_AFTER_KILL);
            }
        }
    }

    /// Preparation, cancellation and final evidence stay inside the existing
    /// asynchronous shutdown budget; the UI never waits for repository I/O.
    pub(crate) fn begin_work_shutdown(&mut self, completed: &Arc<AtomicUsize>) -> bool {
        if self.event_loop_handle.is_none() {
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

#[cfg(unix)]
const END_AFTER_TERM: Duration = Duration::from_millis(1500);
#[cfg(unix)]
const END_AFTER_KILL: Duration = Duration::from_millis(500);
#[cfg(unix)]
const END_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[cfg(unix)]
fn wait_until_ended(mut still_running: impl FnMut() -> bool, within: Duration) -> bool {
    let deadline = std::time::Instant::now() + within;
    loop {
        if !still_running() {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(END_POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
    }
}

#[cfg(unix)]
fn child_process_running(pid: u32, #[cfg(target_os = "linux")] expected_start_time: Option<u64>) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    if expected_start_time.is_none() || process_start_time(pid) != expected_start_time || process_is_zombie(pid) {
        return false;
    }
    let Some(raw_pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return false;
    };
    matches!(
        rustix::process::test_kill_process(raw_pid),
        Ok(()) | Err(rustix::io::Errno::PERM)
    )
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: rustix::process::Signal, step: &'static str, name: &str) -> bool {
    let Some(raw_pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return false;
    };
    match rustix::process::kill_process_group(raw_pid, signal) {
        Ok(()) => {
            tracing::debug!(panel = %name, step, pid, "signaled terminal process group");
            true
        }
        Err(error) => {
            tracing::debug!(panel = %name, step, pid, %error, "terminal process group already gone");
            false
        }
    }
}

#[cfg(target_os = "linux")]
fn process_is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(')')?.1.split_whitespace().next().map(str::to_owned))
        .is_some_and(|state| state == "Z")
}

#[cfg(target_os = "linux")]
fn process_start_time(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()?
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

// The regression uses a Unix shell and PTY child that ignores SIGHUP.
#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod snapshot_tests;
