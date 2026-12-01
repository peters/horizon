use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::lifecycle::quote_argument;

const MAX_COMMAND_CACHE_ENTRIES: usize = 64;
const MAX_STAMP_HASH_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileStamp {
    exists: bool,
    is_file: bool,
    len: u64,
    modified: Option<SystemTime>,
    content_hash: Option<u64>,
}

impl FileStamp {
    fn capture(path: &Path, hash_small_file: bool) -> Self {
        let Ok(metadata) = std::fs::metadata(path) else {
            return Self {
                exists: false,
                is_file: false,
                len: 0,
                modified: None,
                content_hash: None,
            };
        };
        let is_file = metadata.is_file();
        let len = metadata.len();
        let content_hash = if hash_small_file && is_file && len <= MAX_STAMP_HASH_BYTES {
            hash_file_bounded(path)
        } else {
            None
        };
        Self {
            exists: true,
            is_file,
            len,
            modified: metadata.modified().ok(),
            content_hash,
        }
    }
}

fn hash_file_bounded(path: &Path) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_STAMP_HASH_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_STAMP_HASH_BYTES {
        return None;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CommandCacheKey {
    program: String,
    program_stamp: FileStamp,
    name: String,
    env_vars: [Option<OsString>; 5],
    relative_lookup_cwd: Option<PathBuf>,
    startup_files: Vec<(PathBuf, FileStamp)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum CachedCommand {
    Executable(PathBuf),
    ShellDefined,
}

fn command_cache() -> &'static Mutex<VecDeque<(CommandCacheKey, CachedCommand)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(CommandCacheKey, CachedCommand)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

#[cfg(test)]
fn probe_spawn_count() -> &'static std::sync::atomic::AtomicUsize {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    &COUNT
}

fn effective_env_var(key: &str, env: &HashMap<String, String>) -> Option<OsString> {
    env.get(key).map(OsString::from).or_else(|| std::env::var_os(key))
}

fn path_list_uses_relative_segment(path_var: Option<&OsString>) -> bool {
    let Some(path_var) = path_var else {
        return false;
    };
    let raw = path_var.as_encoded_bytes();
    if raw.is_empty() || raw.starts_with(b":") || raw.ends_with(b":") || raw.windows(2).any(|pair| pair == b"::") {
        return true;
    }
    std::env::split_paths(path_var).any(|entry| entry.as_os_str().is_empty() || !entry.is_absolute())
}

fn resolve_maybe_relative(path: PathBuf, cwd: Option<&Path>) -> PathBuf {
    if path.is_absolute() {
        path
    } else if let Some(cwd) = cwd {
        cwd.join(path)
    } else {
        path
    }
}

fn shell_startup_paths(
    shell_name: &str,
    home: Option<&OsString>,
    zdotdir: Option<&OsString>,
    sh_env: Option<&OsString>,
    cwd: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let home_dir = home.filter(|v| !v.is_empty()).map(PathBuf::from);
    match shell_name {
        "bash" => {
            paths.push(PathBuf::from("/etc/bash.bashrc"));
            paths.push(PathBuf::from("/etc/bashrc"));
            if let Some(home_dir) = home_dir {
                paths.push(home_dir.join(".bashrc"));
            }
        }
        "zsh" => {
            paths.push(PathBuf::from("/etc/zsh/zshenv"));
            paths.push(PathBuf::from("/etc/zshenv"));
            paths.push(PathBuf::from("/etc/zsh/zshrc"));
            paths.push(PathBuf::from("/etc/zshrc"));
            let rc_dir = zdotdir
                .filter(|v| !v.is_empty())
                .map(|dir| resolve_maybe_relative(PathBuf::from(dir), cwd))
                .or(home_dir);
            if let Some(rc_dir) = rc_dir {
                paths.push(rc_dir.join(".zshenv"));
                paths.push(rc_dir.join(".zshrc"));
            }
        }
        "sh" | "ksh" => {
            if let Some(env_file) = sh_env.filter(|v| !v.is_empty()) {
                paths.push(resolve_maybe_relative(PathBuf::from(env_file), cwd));
            }
            if shell_name == "ksh"
                && let Some(home_dir) = home_dir
            {
                paths.push(home_dir.join(".kshrc"));
            }
        }
        _ => {}
    }
    paths
}

fn build_cache_key(
    program: &str,
    shell_name: &str,
    name: &str,
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> CommandCacheKey {
    let home = effective_env_var("HOME", env);
    let path_var = effective_env_var("PATH", env);
    let zdotdir = effective_env_var("ZDOTDIR", env);
    let sh_env = effective_env_var("ENV", env);
    let bash_env = effective_env_var("BASH_ENV", env);

    let uses_relative = path_list_uses_relative_segment(path_var.as_ref())
        || zdotdir
            .as_ref()
            .is_some_and(|dir| !dir.is_empty() && !Path::new(dir).is_absolute())
        || sh_env
            .as_ref()
            .is_some_and(|file| !file.is_empty() && !Path::new(file).is_absolute());

    let startup_files = shell_startup_paths(shell_name, home.as_ref(), zdotdir.as_ref(), sh_env.as_ref(), cwd)
        .into_iter()
        .map(|rc_path| {
            let stamp = FileStamp::capture(&rc_path, true);
            (rc_path, stamp)
        })
        .collect();

    CommandCacheKey {
        program: program.to_owned(),
        program_stamp: FileStamp::capture(Path::new(program), false),
        name: name.to_owned(),
        env_vars: [home, path_var, zdotdir, sh_env, bash_env],
        relative_lookup_cwd: uses_relative.then(|| cwd.map(Path::to_path_buf)).flatten(),
        startup_files,
    }
}

fn format_owned_exec(executable: &Path, suffix: &str) -> Option<String> {
    let text = executable.to_str()?;
    Some(format!(
        "exec {}{}{}",
        quote_argument(text),
        if suffix.is_empty() { "" } else { " " },
        suffix
    ))
}

fn lookup_cached_command(key: &CommandCacheKey) -> Option<CachedCommand> {
    let mut cache = command_cache().lock().unwrap_or_else(PoisonError::into_inner);
    let index = cache.iter().position(|(entry_key, _)| entry_key == key)?;
    let (_, cached) = cache[index].clone();
    if let CachedCommand::Executable(ref path) = cached
        && (!path.is_absolute() || !path.is_file())
    {
        cache.remove(index);
        return None;
    }
    if index + 1 != cache.len()
        && let Some(entry) = cache.remove(index)
    {
        cache.push_back(entry);
    }
    Some(cached)
}

fn store_cached_command(key: CommandCacheKey, value: CachedCommand) {
    let mut cache = command_cache().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(index) = cache.iter().position(|(entry_key, _)| entry_key == &key) {
        cache.remove(index);
    }
    if cache.len() >= MAX_COMMAND_CACHE_ENTRIES {
        cache.pop_front();
    }
    cache.push_back((key, value));
}

fn probe_shell_command(
    program: &str,
    name: &str,
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> Option<CachedCommand> {
    #[cfg(test)]
    probe_spawn_count().fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let output = tempfile::NamedTempFile::new().ok()?;
    let script = format!("command -v {name} > {}", quote_argument(output.path().to_str()?));
    let mut probe = crate::Terminal::spawn(crate::terminal::TerminalSpawnOptions {
        program: program.to_owned(),
        args: vec!["-ic".into(), script],
        cwd: cwd.map(Path::to_path_buf),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 0,
        window_id: 0,
        replay_bytes: Vec::new(),
        env: env.clone(),
        kitty_keyboard: false,
    })
    .ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while !probe.child_exited() && Instant::now() < deadline {
        probe.process_events();
        std::thread::sleep(Duration::from_millis(5));
    }
    let success = probe.child_exit_status().is_some_and(|status| status.success());
    if !probe.shutdown_with_timeout(Duration::from_millis(250)) || !success {
        return None;
    }
    let mut bytes = Vec::new();
    output.as_file().take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?.trim_end_matches(['\r', '\n']);
    if text.contains(['\r', '\n']) {
        return Some(CachedCommand::ShellDefined);
    }
    let path = Path::new(text);
    if path.is_absolute() && path.is_file() {
        Some(CachedCommand::Executable(path.to_path_buf()))
    } else {
        Some(CachedCommand::ShellDefined)
    }
}

/// Resolve in the same interactive shell as the real launch. Functions and
/// aliases retain ordinary launch behavior but cannot prove process ownership.
pub(super) fn owned_command(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> Option<String> {
    if !cfg!(unix) || args.len() != 2 || args[0] != "-ic" {
        return None;
    }
    let shell_name = Path::new(program).file_name()?.to_str()?;
    if !matches!(shell_name, "bash" | "zsh" | "sh" | "ksh") {
        return None;
    }
    let (name, suffix) = args[1].split_once(' ').unwrap_or((&args[1], ""));
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }

    let key = build_cache_key(program, shell_name, name, cwd, env);
    if let Some(cached) = lookup_cached_command(&key) {
        return match cached {
            CachedCommand::Executable(path) => format_owned_exec(&path, suffix),
            CachedCommand::ShellDefined => None,
        };
    }

    let probed = probe_shell_command(program, name, cwd, env)?;
    store_cached_command(key, probed.clone());
    match probed {
        CachedCommand::Executable(path) => format_owned_exec(&path, suffix),
        CachedCommand::ShellDefined => None,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn functions_and_aliases_preserve_the_ordinary_launch() {
        let home = tempfile::tempdir().expect("home");
        let mut env = HashMap::new();
        env.insert("HOME".into(), home.path().display().to_string());
        for definition in [
            "cat() { :; }",
            "alias cat='echo fixture'",
            "if test -t 0; then cat() { :; }; fi",
        ] {
            std::fs::write(home.path().join(".bashrc"), definition).expect("shell config");
            let args = vec!["-ic".into(), "cat --resume same-session".into()];
            assert!(owned_command("/bin/bash", &args, Some(home.path()), &env).is_none());
            assert_eq!(args[1], "cat --resume same-session");
        }
    }

    #[cfg(unix)]
    #[test]
    fn executable_resolution_pins_the_path_and_preserves_arguments() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(home.path().join(".bashrc"), "").expect("shell config");
        let env = HashMap::from([("HOME".into(), home.path().display().to_string())]);
        let args = vec!["-ic".into(), "cat -- 'quoted argument'".into()];
        let owned = owned_command("/bin/bash", &args, Some(home.path()), &env).expect("external command");
        assert!(owned.starts_with("exec '/"));
        assert!(owned.ends_with(" -- 'quoted argument'"));
    }

    #[cfg(unix)]
    #[test]
    fn owned_command_caches_resolution_and_invalidates_on_rc_or_binary_change() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::Ordering;

        let home = tempfile::tempdir().expect("home");
        let bin = tempfile::tempdir().expect("bin");
        let other_cwd = tempfile::tempdir().expect("cwd");
        let tool_path = bin.path().join("hz_cached_probe_tool");
        std::fs::write(&tool_path, "#!/bin/sh\nexit 0\n").expect("write tool");
        std::fs::set_permissions(&tool_path, std::fs::Permissions::from_mode(0o755)).expect("chmod tool");
        std::fs::write(home.path().join(".bashrc"), "").expect("shell config");

        let env = HashMap::from([
            ("HOME".into(), home.path().display().to_string()),
            ("PATH".into(), format!("{}:/usr/bin:/bin", bin.path().display())),
        ]);

        let before = probe_spawn_count().load(Ordering::Relaxed);
        let first = owned_command(
            "/bin/bash",
            &["-ic".into(), "hz_cached_probe_tool --session-id first".into()],
            Some(home.path()),
            &env,
        )
        .expect("resolved tool");
        let after_first = probe_spawn_count().load(Ordering::Relaxed);
        assert!(after_first > before, "first lookup spawns probe");
        assert_eq!(first, format!("exec '{}' --session-id first", tool_path.display()));

        let second = owned_command(
            "/bin/bash",
            &["-ic".into(), "hz_cached_probe_tool --session-id second".into()],
            Some(other_cwd.path()),
            &env,
        )
        .expect("cached tool");
        assert_eq!(
            probe_spawn_count().load(Ordering::Relaxed),
            after_first,
            "warm cache hit across workspaces and suffixes spawns zero interactive shells"
        );
        assert_eq!(second, format!("exec '{}' --session-id second", tool_path.display()));

        // Defining a shell function in .bashrc invalidates the cache immediately.
        std::fs::write(home.path().join(".bashrc"), "hz_cached_probe_tool() { :; }\n").expect("override in bashrc");
        let overridden = owned_command(
            "/bin/bash",
            &["-ic".into(), "hz_cached_probe_tool --session-id third".into()],
            Some(home.path()),
            &env,
        );
        assert!(overridden.is_none());
        let after_override = probe_spawn_count().load(Ordering::Relaxed);
        assert!(after_override > after_first);

        // Repeat call with the same shell function stays cached without re-probing.
        assert!(
            owned_command(
                "/bin/bash",
                &["-ic".into(), "hz_cached_probe_tool --session-id fourth".into()],
                Some(home.path()),
                &env,
            )
            .is_none()
        );
        assert_eq!(probe_spawn_count().load(Ordering::Relaxed), after_override);

        // Restore executable resolution, then remove the binary and verify eviction.
        std::fs::write(home.path().join(".bashrc"), "# restored\n").expect("restore bashrc");
        assert!(
            owned_command(
                "/bin/bash",
                &["-ic".into(), "hz_cached_probe_tool".into()],
                Some(home.path()),
                &env,
            )
            .is_some()
        );
        std::fs::remove_file(&tool_path).expect("remove binary");
        assert!(
            owned_command(
                "/bin/bash",
                &["-ic".into(), "hz_cached_probe_tool".into()],
                Some(home.path()),
                &env,
            )
            .is_none()
        );
    }
}
