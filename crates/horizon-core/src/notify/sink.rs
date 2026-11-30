//! The program of this system that shows a notification, and the worker that runs
//! it.
//!
//! The lookup of the program reads the folders of the `PATH`, and the program
//! runs for a bounded time, so both run on a worker thread: a frame only sends one
//! value into a channel. A program that is absent, that ends with a status other
//! than 0, or that does not end within [`BOUND`] changes no state of Horizon, and
//! one line at the level `INFO` tells what happened, once for the run.

use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::{Notice, TITLE};

/// How long the program of one notification may run.
pub const BOUND: Duration = Duration::from_secs(5);

const MAX_STREAM_BYTES: u64 = 1024 * 1024;
const POLL: Duration = Duration::from_millis(10);
const SPAWN_RETRY: Duration = Duration::from_secs(2);

/// Minimal cleared environment passed to the system notification program.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramEnvironment {
    pub path: OsString,
    pub home: Option<OsString>,
    pub display: Option<OsString>,
    pub xauthority: Option<OsString>,
    pub session_bus: Option<OsString>,
    pub runtime_dir: Option<OsString>,
}

impl ProgramEnvironment {
    /// The environment of this process with common system binary folders
    /// preserved for graphical launches.
    #[must_use]
    pub fn of_this_process() -> Self {
        Self {
            path: default_search_path(std::env::var_os("PATH").as_deref()),
            home: std::env::var_os("HOME"),
            display: std::env::var_os("DISPLAY"),
            xauthority: std::env::var_os("XAUTHORITY"),
            session_bus: std::env::var_os("DBUS_SESSION_BUS_ADDRESS"),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR"),
        }
    }

    /// An isolated environment searching only `path`, used in tests so a
    /// stand-in binary is run instead of a host notification daemon.
    #[must_use]
    pub fn with_path(path: impl Into<OsString>) -> Self {
        Self {
            path: path.into(),
            home: None,
            display: None,
            xauthority: None,
            session_bus: None,
            runtime_dir: None,
        }
    }

    /// Resolves `name` in `self.path`.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.path)
            .filter(|folder| !folder.as_os_str().is_empty())
            .map(|folder| folder.join(name))
            .find(|candidate| is_executable_file(candidate))
    }

    fn apply(&self, command: &mut Command) {
        command.env_clear();
        command.env("PATH", &self.path);
        for (name, value) in [
            ("HOME", &self.home),
            ("DISPLAY", &self.display),
            ("XAUTHORITY", &self.xauthority),
            ("DBUS_SESSION_BUS_ADDRESS", &self.session_bus),
            ("XDG_RUNTIME_DIR", &self.runtime_dir),
        ] {
            if let Some(value) = value {
                command.env(name, value);
            }
        }
    }
}

fn default_search_path(raw_path: Option<&std::ffi::OsStr>) -> OsString {
    let mut folders: Vec<PathBuf> = raw_path.map(std::env::split_paths).into_iter().flatten().collect();
    for fallback in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        let candidate = PathBuf::from(fallback);
        if !folders.iter().any(|existing| existing == &candidate) && candidate.is_dir() {
            folders.push(candidate);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| raw_path.map(OsString::from).unwrap_or_default())
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }
}

/// The program that a notification runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// `notify-send`, which a notification server of Linux reads.
    Linux,
    /// `osascript`, which shows the notification of macOS.
    MacOs,
}

impl System {
    /// The system of the computer that runs this process.
    #[must_use]
    pub const fn of_this_computer() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// The name of the program that shows a notification on `system`.
#[must_use]
pub const fn program_name(system: System) -> &'static str {
    match system {
        System::Linux => "notify-send",
        System::MacOs => "osascript",
    }
}

/// The sentence of the settings row when this computer has no such program.
#[must_use]
pub fn missing_sentence(system: System) -> String {
    format!("{} is not installed", program_name(system))
}

/// The arguments that show `notice` with the program of `system`.
///
/// Every line puts `--` before the text, so a name that starts with `-` is text
/// and never an option. The body of Linux is escaped, because the server of the
/// notification reads it as markup; the script of macOS is a constant, and the
/// text arrives as an argument of it.
#[must_use]
pub fn arguments(system: System, notice: &Notice) -> Vec<OsString> {
    match system {
        System::Linux => vec![
            OsString::from("--app-name=Horizon"),
            OsString::from("--"),
            OsString::from(TITLE),
            OsString::from(markup_escaped(&notice.body)),
        ],
        System::MacOs => [
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
            "--",
        ]
        .into_iter()
        .map(OsString::from)
        .chain([OsString::from(TITLE), OsString::from(&notice.body)])
        .collect(),
    }
}

/// `text` with the three characters that a notification server reads as markup.
#[must_use]
pub fn markup_escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The path of the program that shows a notification on this computer.
#[must_use]
pub fn find_program(system: System) -> Option<PathBuf> {
    find_program_in(system, &ProgramEnvironment::of_this_process())
}

/// [`find_program`] in the folders of `environment`, for a test whose folders hold
/// a stand-in program.
#[must_use]
pub fn find_program_in(system: System, environment: &ProgramEnvironment) -> Option<PathBuf> {
    environment.find(program_name(system))
}

/// What shows the notifications of this run.
pub trait Sink: Send + Sync {
    /// Sends one notification, or drops it when the run cannot show it.
    fn send(&self, notice: Notice);

    /// Whether a program that shows a notification is on this computer; `None`
    /// while the run has not looked yet, and on a system that needs none.
    fn available(&self) -> Option<bool> {
        None
    }
}

/// The program of this computer, on the worker that a frame only writes to.
pub struct DesktopSink {
    notices: Sender<Notice>,
    available: Arc<OnceLock<bool>>,
}

impl DesktopSink {
    /// Starts the worker that shows the notifications of this run.
    #[must_use]
    pub fn start() -> Self {
        let system = System::of_this_computer();
        Self::start_with_lookup(system, move || find_program(system))
    }

    /// Starts the worker with another lookup, so a test shows its own program and
    /// never the program of the computer of the person.
    #[must_use]
    pub fn start_with_lookup(system: System, lookup: impl FnOnce() -> Option<PathBuf> + Send + 'static) -> Self {
        let (notices, received) = channel();
        let available = Arc::new(OnceLock::new());
        let thread_available = Arc::clone(&available);
        let spawned = thread::Builder::new()
            .name("desktop-notification".into())
            .spawn(move || work(system, lookup, &received, &thread_available));
        if let Err(error) = spawned {
            tracing::info!(%error, "the notifications of this run run on no worker");
        }
        Self { notices, available }
    }
}

impl Sink for DesktopSink {
    fn send(&self, notice: Notice) {
        let _ = self.notices.send(notice);
    }

    fn available(&self) -> Option<bool> {
        self.available.get().copied()
    }
}

fn work(
    system: System,
    lookup: impl FnOnce() -> Option<PathBuf>,
    notices: &Receiver<Notice>,
    available: &OnceLock<bool>,
) {
    let program = lookup();
    let _ = available.set(program.is_some());
    let Some(program) = program else {
        tracing::info!(
            program = program_name(system),
            "no program shows a desktop notification on this computer"
        );
        for _notice in notices {}
        return;
    };
    let mut told = Told::default();
    for notice in notices {
        if let Err(failure) = show(&program, system, &notice, BOUND)
            && let Some(reason) = told.first(failure)
        {
            tracing::info!(
                program = %program.display(),
                failure = ?reason,
                "the program of a desktop notification did not show it"
            );
        }
    }
}

/// Why the program of a notification did not show it.
///
/// `notify-send` answers 1 and writes the reason to standard error when no
/// notification server on the session bus takes the notification; a warning on
/// standard error with exit status 0 is still a shown notification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NotShown {
    Failed,
    TimedOut,
    Ended(Option<i32>),
}

#[derive(Default)]
struct Told(bool);

impl Told {
    fn first(&mut self, failure: NotShown) -> Option<NotShown> {
        if std::mem::replace(&mut self.0, true) {
            None
        } else {
            Some(failure)
        }
    }
}

fn show(program: &Path, system: System, notice: &Notice, bound: Duration) -> Result<(), NotShown> {
    let args = arguments(system, notice);
    let environment = ProgramEnvironment::of_this_process();
    let mut command = Command::new(program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    environment.apply(&mut command);

    let mut child = spawn_retrying(&mut command)?;
    let stdout_drain = child.stdout.take().map(drain_capped);
    let stderr_drain = child.stderr.take().map(drain_capped);
    let deadline = Instant::now() + bound;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !join_drain(stdout_drain) || !join_drain(stderr_drain) {
                    return Err(NotShown::Failed);
                }
                if status.success() {
                    return Ok(());
                }
                return Err(NotShown::Ended(status.code()));
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "desktop notification child could not be awaited");
                let _ = child.kill();
                let _ = child.wait();
                return Err(NotShown::Failed);
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = join_drain(stdout_drain);
            let _ = join_drain(stderr_drain);
            return Err(NotShown::TimedOut);
        }
        thread::sleep(POLL);
    }
}

fn spawn_retrying(command: &mut Command) -> Result<Child, NotShown> {
    let deadline = Instant::now() + SPAWN_RETRY;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ExecutableFileBusy
                ) && Instant::now() < deadline =>
            {
                thread::sleep(POLL);
            }
            Err(error) => {
                tracing::warn!(%error, "desktop notification program did not start");
                return Err(NotShown::Failed);
            }
        }
    }
}

fn drain_capped(stream: impl std::io::Read + Send + 'static) -> thread::JoinHandle<bool> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        stream
            .take(MAX_STREAM_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_ok_and(|_| (bytes.len() as u64) <= MAX_STREAM_BYTES)
    })
}

fn join_drain(handle: Option<thread::JoinHandle<bool>>) -> bool {
    handle.is_none_or(|handle| handle.join().unwrap_or(false))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{
        BOUND, DesktopSink, NotShown, ProgramEnvironment, Sink, System, Told, arguments, find_program_in,
        markup_escaped, missing_sentence,
    };
    use crate::notify::{Notice, TITLE};

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().expect("a folder of stand-in programs")
    }

    fn stand_in(folder: &Path, name: &str, body: &str) -> PathBuf {
        let path = folder.join(name);
        let script = if body.starts_with("#!") {
            body.to_owned()
        } else {
            format!("#!/bin/sh\n{body}\n")
        };
        std::fs::write(&path, script).expect("write stand-in");
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
        path
    }

    fn notice(body: &str) -> Notice {
        Notice::new(body)
    }

    #[test]
    fn the_program_of_linux_reads_the_text_after_the_end_of_its_options() {
        let args = arguments(System::Linux, &notice("2 agents need you"));
        let args: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["--app-name=Horizon", "--", TITLE, "2 agents need you"]);
    }

    #[test]
    fn a_name_that_looks_like_an_option_arrives_as_text() {
        let args = arguments(System::Linux, &notice("--urgency=critical needs you"));
        let end = args.iter().position(|arg| arg == "--").expect("the end of the options");
        assert!(args[end + 1..].iter().any(|arg| arg == "--urgency=critical needs you"));
        assert!(!args[..end].iter().any(|arg| arg.to_string_lossy().contains("urgency")));
    }

    #[test]
    fn the_markup_of_a_notification_server_is_escaped() {
        assert_eq!(markup_escaped("Fix <b> & </b>"), "Fix &lt;b&gt; &amp; &lt;/b&gt;");
        let args = arguments(System::Linux, &notice("<b>Fix</b> & more needs you"));
        assert_eq!(args[3], "&lt;b&gt;Fix&lt;/b&gt; &amp; more needs you");
    }

    #[test]
    fn the_script_of_macos_holds_no_name() {
        let args = arguments(System::MacOs, &notice("Fix the sync needs you \u{00B7} Lane"));
        let args: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "-e");
        assert_eq!(args[1], "on run argv");
        assert_eq!(
            args[3],
            "display notification (item 2 of argv) with title (item 1 of argv)"
        );
        assert_eq!(args[5], "end run");
        assert_eq!(args[6], "--");
        assert_eq!(args[7], TITLE);
        assert_eq!(args[8], "Fix the sync needs you \u{00B7} Lane");
        let (script, text) = args.split_at(7);
        assert!(!script.iter().any(|part| part.contains("Fix")));
        assert!(text.iter().any(|part| part.contains("Fix")));
    }

    #[test]
    fn the_program_is_looked_up_in_the_folders_of_the_path() {
        let folder = folder();
        let program = stand_in(folder.path(), "notify-send", "exit 0");
        let found = find_program_in(System::Linux, &ProgramEnvironment::with_path(folder.path().as_os_str()));
        assert_eq!(found, Some(program));
        let empty = folder.path().join("empty");
        std::fs::create_dir(&empty).expect("an empty folder");
        assert_eq!(
            find_program_in(System::Linux, &ProgramEnvironment::with_path(empty.as_os_str())),
            None
        );
    }

    fn recording_program(folder: &Path, log: &Path) -> PathBuf {
        let part = log.with_extension("part");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{part}'\nmv '{part}' '{log}'\n",
            part = part.display(),
            log = log.display()
        );
        stand_in(folder, "notify-send", &body)
    }

    fn wait_for_log(path: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && !text.is_empty()
            {
                return text;
            }
            assert!(Instant::now() < deadline, "the stand-in program did not run");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_worker_runs_the_program_with_the_text_of_the_notification() {
        let folder = folder();
        let log = folder.path().join("arguments");
        let program = recording_program(folder.path(), &log);
        let sink = DesktopSink::start_with_lookup(System::Linux, move || Some(program));
        sink.send(notice("Fix the sync needs you"));
        let lines: Vec<String> = wait_for_log(&log).lines().map(str::to_owned).collect();
        assert_eq!(lines, ["--app-name=Horizon", "--", TITLE, "Fix the sync needs you"]);
        assert_eq!(sink.available(), Some(true));
    }

    #[test]
    fn a_computer_without_the_program_shows_nothing_and_says_so() {
        let folder = folder();
        let log = folder.path().join("arguments");
        let sink = DesktopSink::start_with_lookup(System::Linux, || None);
        sink.send(notice("Fix the sync needs you"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while sink.available().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(sink.available(), Some(false));
        assert!(!log.exists());
        assert_eq!(missing_sentence(System::Linux), "notify-send is not installed");
    }

    #[test]
    fn a_program_that_hangs_is_ended_at_the_bound() {
        let folder = folder();
        let program = stand_in(folder.path(), "slow", "#!/bin/sh\nexec sleep 30\n");
        let start = Instant::now();
        let result = super::show(
            &program,
            System::Linux,
            &notice("Fix the sync needs you"),
            Duration::from_millis(200),
        );
        assert_eq!(result, Err(NotShown::TimedOut));
        assert!(start.elapsed() < BOUND);
    }

    #[test]
    fn exit_status_decides_success_rather_than_stderr_warnings() {
        let folder = folder();
        let fails = stand_in(folder.path(), "fails", "#!/bin/sh\nexit 1\n");
        assert_eq!(
            super::show(&fails, System::Linux, &notice("Fix the sync needs you"), BOUND),
            Err(NotShown::Ended(Some(1)))
        );

        let warns = stand_in(folder.path(), "warns", "#!/bin/sh\nprintf 'warning\\n' >&2\nexit 0\n");
        assert_eq!(
            super::show(&warns, System::Linux, &notice("Fix the sync needs you"), BOUND),
            Ok(())
        );
    }

    #[test]
    fn the_first_failure_of_a_run_is_the_one_that_is_told() {
        let mut told = Told::default();
        assert_eq!(told.first(NotShown::Ended(Some(1))), Some(NotShown::Ended(Some(1))));
        for later in [NotShown::Ended(Some(1)), NotShown::TimedOut, NotShown::Failed] {
            assert_eq!(told.first(later), None);
        }
    }
}
