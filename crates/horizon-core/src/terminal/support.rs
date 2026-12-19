use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Rgb};

use super::TerminalEventProxy;

pub(super) trait ColorLookup {
    fn lookup(&self, index: usize) -> Rgb;
}

impl ColorLookup for alacritty_terminal::term::color::Colors {
    fn lookup(&self, index: usize) -> Rgb {
        self[index].unwrap_or_else(|| default_terminal_rgb(index))
    }
}

pub(super) fn default_terminal_rgb(index: usize) -> Rgb {
    if let Some(color) = TERMINAL_BASE_COLORS.get(index) {
        return *color;
    }

    match index {
        16..=231 => {
            let idx = index - 16;
            let steps = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
            Rgb {
                r: steps[idx / 36],
                g: steps[(idx % 36) / 6],
                b: steps[idx % 6],
            }
        }
        232..=255 => {
            let value = 8 + ((index - 232) * 10);
            let value = u8::try_from(value).unwrap_or(u8::MAX);
            Rgb {
                r: value,
                g: value,
                b: value,
            }
        }
        256 | 267 => Rgb { r: 224, g: 230, b: 241 },
        257 | 268 => Rgb { r: 15, g: 19, b: 28 },
        258 => Rgb { r: 196, g: 223, b: 255 },
        _ => Rgb { r: 255, g: 255, b: 255 },
    }
}

/// Replays the saved output of a program that ended, and ends the modes that it
/// left on, because no program owns them any more.
pub(super) fn replay_terminal_bytes(term: &Arc<FairMutex<Term<TerminalEventProxy>>>, bytes: &[u8]) {
    replay_live_bytes(term, bytes);
    let mut terminal = term.lock();
    let reset_bytes = replay_mode_reset_bytes(*terminal.mode());
    if !reset_bytes.is_empty() {
        ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut *terminal, &reset_bytes);
    }
}

/// Replays the output of a program that still runs in a holder. That program owns
/// its alternate screen and its modes, so the replay ends none of them.
pub(super) fn replay_live_bytes(term: &Arc<FairMutex<Term<TerminalEventProxy>>>, bytes: &[u8]) {
    ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut *term.lock(), bytes);
}

fn replay_mode_reset_bytes(mode: TermMode) -> Vec<u8> {
    let mut bytes = Vec::new();

    if mode.contains(TermMode::APP_CURSOR) {
        bytes.extend_from_slice(b"\x1b[?1l");
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        bytes.extend_from_slice(b"\x1b>");
    }
    if mode.intersects(TermMode::MOUSE_MODE) {
        bytes.extend_from_slice(b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
    }
    if mode.contains(TermMode::FOCUS_IN_OUT) {
        bytes.extend_from_slice(b"\x1b[?1004l");
    }
    if mode.contains(TermMode::UTF8_MOUSE) {
        bytes.extend_from_slice(b"\x1b[?1005l");
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        bytes.extend_from_slice(b"\x1b[?1006l");
    }
    if mode.contains(TermMode::ALT_SCREEN) {
        bytes.extend_from_slice(b"\x1b[?1049l");
    }
    if !mode.contains(TermMode::SHOW_CURSOR) {
        bytes.extend_from_slice(b"\x1b[?25h");
    }

    bytes
}

pub(super) fn current_cwd_for_pid(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let target_pid = shell_pid_behind_wrapper(pid);
        std::fs::read_link(format!("/proc/{target_pid}/cwd"))
            .or_else(|_| std::fs::read_link(format!("/proc/{pid}/cwd")))
            .ok()
    }

    #[cfg(target_os = "macos")]
    {
        current_cwd_for_pid_via_lsof(pid)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// The transcript wrapper (`script`) is the PTY's direct child but never changes
/// its own working directory, so reading its cwd would always report the panel's
/// original spawn directory. When `pid` is that wrapper, return the shell it
/// launched so callers read the shell's live cwd (which tracks `cd`). Returns
/// `pid` unchanged when it is not a `script` wrapper (transcript capture
/// disabled), in which case the PTY child already is the shell.
#[cfg(target_os = "linux")]
fn shell_pid_behind_wrapper(pid: u32) -> u32 {
    if proc_comm(pid).as_deref() != Some("script") {
        return pid;
    }
    first_child_pid(pid).unwrap_or(pid)
}

#[cfg(target_os = "linux")]
fn proc_comm(pid: u32) -> Option<String> {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim_end().to_string())
}

#[cfg(target_os = "linux")]
fn first_child_pid(pid: u32) -> Option<u32> {
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).ok()?;
    parse_first_child_pid(&children)
}

/// Parse the space-separated PID list from `/proc/<pid>/task/<pid>/children`,
/// returning the first child (the shell launched by the wrapper).
#[cfg(any(target_os = "linux", test))]
fn parse_first_child_pid(children: &str) -> Option<u32> {
    children.split_whitespace().find_map(|token| token.parse().ok())
}

#[cfg(target_os = "macos")]
fn current_cwd_for_pid_via_lsof(pid: u32) -> Option<PathBuf> {
    let target_pid = deepest_child_pid(pid).unwrap_or(pid);
    lsof_cwd_for_pid(target_pid).or_else(|| lsof_cwd_for_pid(pid))
}

#[cfg(target_os = "macos")]
fn deepest_child_pid(mut pid: u32) -> Option<u32> {
    let mut saw_child = false;

    while let Some(child_pid) = direct_child_pid(pid) {
        saw_child = true;
        pid = child_pid;
    }

    saw_child.then_some(pid)
}

#[cfg(target_os = "macos")]
fn lsof_cwd_for_pid(pid: u32) -> Option<PathBuf> {
    let output = std::process::Command::new("lsof")
        .args(["-a", "-d", "cwd", "-p", &pid.to_string(), "-Fn"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    parse_lsof_cwd(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(any(target_os = "macos", test))]
fn parse_lsof_cwd(output: &str) -> Option<PathBuf> {
    let mut in_cwd_entry = false;

    for line in output.lines() {
        if let Some(descriptor) = line.strip_prefix('f') {
            in_cwd_entry = descriptor == "cwd";
            continue;
        }
        if in_cwd_entry && let Some(path) = line.strip_prefix('n') {
            return Some(PathBuf::from(path));
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn direct_child_pid(pid: u32) -> Option<u32> {
    let output = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    parse_pgrep_pid(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(any(target_os = "macos", test))]
fn parse_pgrep_pid(output: &str) -> Option<u32> {
    output.lines().find_map(|line| line.trim().parse().ok())
}

const TERMINAL_BASE_COLORS: [Rgb; 16] = [
    rgb(0x1d, 0x1f, 0x21),
    rgb(0xcc, 0x66, 0x66),
    rgb(0xb5, 0xbd, 0x68),
    rgb(0xf0, 0xc6, 0x74),
    rgb(0x81, 0xa2, 0xbe),
    rgb(0xb2, 0x94, 0xbb),
    rgb(0x8a, 0xbe, 0xb7),
    rgb(0xc5, 0xc8, 0xc6),
    rgb(0x66, 0x66, 0x66),
    rgb(0xd5, 0x4e, 0x53),
    rgb(0xb9, 0xca, 0x4a),
    rgb(0xe7, 0xc5, 0x47),
    rgb(0x7a, 0xa6, 0xda),
    rgb(0xc3, 0x97, 0xd8),
    rgb(0x70, 0xc0, 0xb1),
    rgb(0xea, 0xea, 0xea),
];

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

/// Open a URL or file path with the platform's default handler.
///
/// # Errors
///
/// Returns the process spawn error when the platform handler cannot start.
pub fn open_url(url: &str) -> std::io::Result<()> {
    let (program, args) = url_opener_invocation(url);
    let mut command = std::process::Command::new(program);
    command.args(args);
    spawn_reaped(command).map(|_| ())
}

/// Reveal `path` in the platform file manager without executing it.
///
/// # Errors
///
/// Returns the process spawn error when the platform handler cannot start.
pub fn reveal_path(path: &std::path::Path) -> std::io::Result<()> {
    spawn_reaped(reveal_path_command(path)).map(|_| ())
}

/// Convert a local `file:` URL (empty host or `localhost`) into a filesystem path.
#[must_use]
pub fn file_url_to_path(target: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(target).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("file") {
        return None;
    }
    match parsed.host_str() {
        None | Some("") => parsed.to_file_path().ok(),
        Some(host) if host.eq_ignore_ascii_case("localhost") => parsed.to_file_path().ok(),
        Some(_) => None,
    }
}

fn reveal_path_command(path: &std::path::Path) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(path);
        command
    } else {
        let parent = path.parent().unwrap_or(path);
        let mut command = std::process::Command::new("xdg-open");
        command.arg(parent);
        command
    }
}

/// Starts `command` without input or output and collects its exit status on a
/// thread, so the ended handler does not stay in the process table. Returns
/// the process id of the handler.
fn spawn_reaped(mut command: std::process::Command) -> std::io::Result<u32> {
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let pid = child.id();
    // The handler can stay alive as long as the program that it opens, so the
    // wait must not run on the caller. If the thread cannot start, the handler
    // still runs and only its exit status stays uncollected.
    let reaper = std::thread::Builder::new()
        .name("open-url-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(error) = reaper {
        tracing::warn!(%error, pid, "could not start the thread that collects the opener exit status");
    }
    Ok(pid)
}

fn url_opener_invocation(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else {
        ("xdg-open", vec![url])
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{parse_lsof_cwd, spawn_reaped, url_opener_invocation};

    #[test]
    fn url_opener_uses_the_platform_default_handler() {
        let (program, args) = url_opener_invocation("https://example.com");
        if cfg!(target_os = "macos") {
            assert_eq!(program, "open");
            assert_eq!(args, ["https://example.com"]);
        } else {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, ["https://example.com"]);
        }
    }

    /// `ps -p` fails for a process id that is not in the process table. An
    /// ended child whose exit status nobody collected is still in the table.
    fn in_process_table(pid: u32) -> bool {
        std::process::Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn ended_opener_leaves_the_process_table() {
        let pid = spawn_reaped(std::process::Command::new("true")).expect("start the stand-in opener");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while in_process_table(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the ended opener {pid} must leave the process table"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn parse_lsof_cwd_extracts_working_directory() {
        let output = "p1234\nfcwd\nn/tmp/project\n";

        assert_eq!(parse_lsof_cwd(output), Some(PathBuf::from("/tmp/project")));
    }

    #[test]
    fn parse_lsof_cwd_returns_none_without_cwd_entry() {
        let output = "p1234\nf1\nn/tmp/project/file.txt\n";

        assert_eq!(parse_lsof_cwd(output), None);
    }

    #[test]
    fn parse_pgrep_pid_extracts_first_child_pid() {
        let output = "12027\n12099\n";

        assert_eq!(super::parse_pgrep_pid(output), Some(12027));
    }

    #[test]
    fn parse_first_child_pid_extracts_first_child() {
        assert_eq!(super::parse_first_child_pid("31219 31300\n"), Some(31219));
    }

    #[test]
    fn parse_first_child_pid_returns_none_when_empty() {
        assert_eq!(super::parse_first_child_pid(""), None);
        assert_eq!(super::parse_first_child_pid("\n"), None);
    }
}
