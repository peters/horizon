use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

const MAX_REGISTRY_ENTRIES: usize = 4096;
const MAX_REGISTRY_ENTRY_BYTES: u64 = 64 * 1024;
const MAX_PROCESS_TREE_DEPTH: usize = 16;

/// Identity of a live panel PTY root process captured without I/O on the UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LivePanelProcess {
    pub pid: u32,
    #[cfg(target_os = "linux")]
    pub start_time: Option<u64>,
}

/// Snapshot of one live Claude panel used by background workers to resolve its
/// active session from `<home>/.claude/sessions/<pid>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveClaudePanelProbe {
    pub local_id: String,
    pub process: LivePanelProcess,
    pub expected_cwd: Option<PathBuf>,
}

/// Reconciled live Claude panel sessions plus any foreign live session IDs
/// and sanitized external interactive sessions observed in the same bounded
/// registry pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveClaudeRegistrySnapshot {
    pub panel_sessions: Vec<(String, String)>,
    pub foreign_session_ids: HashSet<String>,
    pub foreign_sessions: Vec<crate::thread_list::ExternalClaudeSession>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessTreeStat {
    pub parent_pid: u32,
    pub start_time: u64,
    pub alive: bool,
}

/// Returns session ids currently owned by a running Claude Code process.
///
/// Claude Code maintains a live-session registry under `~/.claude/sessions/`,
/// one `<pid>.json` entry per running process, removed again on clean exit.
/// Sessions listed there are already open in some terminal, so automatically
/// resuming one of them would attach two UIs to the same conversation.
///
/// Entries whose process is no longer alive (stale files left by crashed
/// processes) are ignored on Linux. On other platforms every entry is treated
/// as live, which errs on the side of starting a fresh session.
#[must_use]
pub fn live_claude_session_ids() -> HashSet<String> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return HashSet::new();
    };
    live_claude_session_ids_in(&home, process_is_alive)
}

/// Live Claude session IDs scoped to the user home associated with `horizon_root`.
#[must_use]
pub fn live_claude_session_ids_for_horizon_root(horizon_root: &Path) -> HashSet<String> {
    let Some(home) = crate::agent_work::user_home_for_horizon_root(horizon_root) else {
        return HashSet::new();
    };
    live_claude_session_ids_in(&home, process_is_alive)
}

/// The session ids that a running Claude Code process of `home` owns.
///
/// The live registry is `<home>/.claude/sessions`, and `process_is_alive`
/// answers whether one process id still runs. Callers pass a named home so
/// session pickup and tests read only the requested folder.
#[must_use]
pub(crate) fn live_claude_session_ids_in(home: &Path, process_is_alive: impl Fn(u64) -> bool) -> HashSet<String> {
    collect_live_session_ids(&home.join(".claude/sessions"), process_is_alive)
}

/// Deletion must verify every registry entry rather than silently skip failures.
pub(super) fn verified_live_claude_session_ids(home: &Path) -> crate::Result<HashSet<String>> {
    collect_verified_live_session_ids(&home.join(".claude/sessions"), process_is_alive)
}

#[derive(serde::Deserialize)]
struct VerifiedLiveSession {
    pid: u64,
    #[serde(rename = "sessionId")]
    session_id: String,
}

fn collect_verified_live_session_ids(
    dir: &Path,
    process_is_alive: impl Fn(u64) -> bool,
) -> crate::Result<HashSet<String>> {
    use crate::Error;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(dir).is_err() => {
            return Ok(HashSet::new());
        }
        Err(error) => return Err(Error::State(format!("Cannot verify Claude live sessions: {error}"))),
    };
    let mut ids = HashSet::new();
    for (index, entry) in entries.enumerate() {
        if index >= MAX_REGISTRY_ENTRIES {
            return Err(Error::State(
                "Cannot verify oversized Claude live-session registry".into(),
            ));
        }
        let entry = entry?;
        if entry.path().extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
            continue;
        }
        let path = entry.path();
        if !std::fs::symlink_metadata(&path)?.file_type().is_file() {
            return Err(Error::State(
                "Cannot verify non-regular Claude live-session entry".into(),
            ));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(
                (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW)
                    .bits()
                    .cast_signed(),
            );
        }
        let file = options.open(&path)?;
        if !file.metadata()?.is_file() {
            return Err(Error::State(
                "Cannot verify non-regular Claude live-session entry".into(),
            ));
        }
        let mut contents = String::new();
        file.take(MAX_REGISTRY_ENTRY_BYTES + 1).read_to_string(&mut contents)?;
        if contents.len() as u64 > MAX_REGISTRY_ENTRY_BYTES {
            return Err(Error::State("Cannot verify oversized Claude live-session entry".into()));
        }
        if !contents.trim_start().starts_with('{') {
            return Err(Error::State(
                "Cannot verify non-object Claude live-session entry".into(),
            ));
        }
        let record: VerifiedLiveSession = serde_json::from_str(&contents)
            .map_err(|error| Error::State(format!("Cannot verify Claude live-session entry: {error}")))?;
        let session_id = uuid::Uuid::parse_str(&record.session_id)
            .map_err(|_| Error::State("Cannot verify invalid Claude live-session ID".into()))?;
        if record.pid == 0 || path.file_stem().and_then(std::ffi::OsStr::to_str) != Some(&record.pid.to_string()) {
            return Err(Error::State(
                "Cannot verify incomplete Claude live-session entry".into(),
            ));
        }
        if process_is_alive(record.pid) {
            ids.insert(session_id.to_string());
        }
    }
    Ok(ids)
}

fn collect_live_session_ids(dir: &Path, process_is_alive: impl Fn(u64) -> bool) -> HashSet<String> {
    let mut session_ids = HashSet::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return session_ids;
    };
    for entry in entries.take(MAX_REGISTRY_ENTRIES) {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
            continue;
        }
        let Some(contents) = read_bounded_registry_entry(&path) else {
            continue;
        };
        if let Some(session_id) = live_session_id(&contents, &process_is_alive) {
            session_ids.insert(session_id);
        }
    }
    session_ids
}

fn read_bounded_registry_entry(path: &Path) -> Option<String> {
    if !std::fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW)
                .bits()
                .cast_signed(),
        );
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut contents = String::new();
    file.take(MAX_REGISTRY_ENTRY_BYTES + 1)
        .read_to_string(&mut contents)
        .ok()?;
    (contents.len() as u64 <= MAX_REGISTRY_ENTRY_BYTES).then_some(contents)
}

fn live_session_id(registry_entry: &str, process_is_alive: &impl Fn(u64) -> bool) -> Option<String> {
    let value: Value = serde_json::from_str(registry_entry).ok()?;
    let session_id = value.get("sessionId").and_then(Value::as_str)?;
    if session_id.is_empty() {
        return None;
    }
    let pid = value.get("pid").and_then(Value::as_u64)?;
    process_is_alive(pid).then(|| session_id.to_string())
}

#[cfg(target_os = "linux")]
fn process_is_alive(pid: u64) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(not(target_os = "linux"))]
fn process_is_alive(_pid: u64) -> bool {
    true
}

/// Returns true if a Claude Code transcript exists on disk for `session_id`.
///
/// Claude Code refuses `--resume` for session ids without an on-disk
/// transcript and `--session-id` for ids that already have one, so launch
/// commands must pick between the two based on what the store contains.
/// Transcripts live one level below `~/.claude/projects/`, named
/// `<session_id>.jsonl`; the project directory is scanned instead of derived
/// from the panel cwd because the cwd munging scheme is Claude Code's
/// implementation detail.
#[must_use]
pub fn claude_session_transcript_exists(session_id: &str) -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    claude_session_transcript_exists_in(&home.join(".claude/projects"), session_id)
}

fn claude_session_transcript_exists_in(projects_dir: &Path, session_id: &str) -> bool {
    if session_id.is_empty() || session_id.contains(['/', '\\', '.']) {
        return false;
    }
    let file_name = format!("{session_id}.jsonl");
    let Ok(entries) = std::fs::read_dir(projects_dir) else {
        return false;
    };
    entries.flatten().any(|entry| entry.path().join(&file_name).is_file())
}

/// Resolves each live Claude panel's active `sessionId` from `<home>/.claude/sessions/`
/// by matching live `<pid>.json` entries to the panel's PTY process tree and working
/// directory. Run this on a worker thread, never on the UI thread.
#[must_use]
pub(crate) fn snapshot_live_claude_sessions_in(
    home: &Path,
    probes: &[LiveClaudePanelProbe],
) -> LiveClaudeRegistrySnapshot {
    let sessions_dir = home.join(".claude/sessions");
    #[cfg(target_os = "linux")]
    {
        resolve_live_panel_sessions_from_dir(&sessions_dir, probes, linux_process_tree_stat)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        if !has_json_registry_entry(&sessions_dir) {
            return LiveClaudeRegistrySnapshot::default();
        }
        let table = unix_process_stat_table();
        resolve_live_panel_sessions_from_dir(&sessions_dir, probes, |pid| table.get(&pid).copied())
    }
    #[cfg(not(unix))]
    {
        let _ = (sessions_dir, probes);
        LiveClaudeRegistrySnapshot::default()
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn has_json_registry_entry(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries
        .take(MAX_REGISTRY_ENTRIES)
        .flatten()
        .any(|entry| entry.path().extension().and_then(std::ffi::OsStr::to_str) == Some("json"))
}

fn resolve_live_panel_sessions_from_dir(
    dir: &Path,
    probes: &[LiveClaudePanelProbe],
    process_stat: impl Fn(u32) -> Option<ProcessTreeStat>,
) -> LiveClaudeRegistrySnapshot {
    let mut snapshot = LiveClaudeRegistrySnapshot::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return snapshot;
    };
    let (active_roots, probe_folders) = build_probe_roots(probes, &process_stat);

    let mut candidates_by_probe: Vec<Vec<(usize, String)>> = vec![Vec::new(); probes.len()];
    let mut foreign_by_id: HashMap<String, crate::thread_list::ExternalClaudeSession> = HashMap::new();
    for entry in entries.take(MAX_REGISTRY_ENTRIES) {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
            continue;
        }
        let Some(contents) = read_bounded_registry_entry(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&contents) else {
            continue;
        };
        let Some(raw_session_id) = value
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(pid) = value
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        let Some(stat) = process_stat(pid).filter(|stat| stat.alive) else {
            continue;
        };

        let stem_matches = path.file_stem().and_then(std::ffi::OsStr::to_str) == Some(&pid.to_string());
        let canonical_uuid = uuid::Uuid::parse_str(raw_session_id).ok().map(|id| id.to_string());
        let entry_cwd = value.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty());

        if let Some(session_id) = canonical_uuid.as_ref().filter(|_| stem_matches) {
            if let Some(probe_index) = find_owning_probe_root(pid, stat, &active_roots, &process_stat) {
                let cwd_matches = match (&probe_folders[probe_index.0], entry_cwd) {
                    (Some(expected), Some(actual)) => &crate::folder_id::folder_identity(Path::new(actual)) == expected,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if cwd_matches {
                    candidates_by_probe[probe_index.0].push((probe_index.1, session_id.clone()));
                } else {
                    snapshot.foreign_session_ids.insert(session_id.clone());
                }
            } else {
                snapshot.foreign_session_ids.insert(session_id.clone());
                if let Some(external) = parse_external_claude_session(&value, session_id, pid) {
                    insert_preferred_external(&mut foreign_by_id, external);
                }
            }
        } else {
            if let Some(normalized) = canonical_uuid {
                snapshot.foreign_session_ids.insert(normalized);
            }
            if crate::agent_work::valid_observed_session_id(crate::PanelKind::Claude, raw_session_id) {
                snapshot.foreign_session_ids.insert(raw_session_id.to_owned());
            }
        }
    }

    finalize_probe_candidates(probes, candidates_by_probe, &mut snapshot);
    snapshot.foreign_sessions = finalize_external_sessions(foreign_by_id);
    snapshot
}

fn build_probe_roots(
    probes: &[LiveClaudePanelProbe],
    process_stat: &impl Fn(u32) -> Option<ProcessTreeStat>,
) -> (HashMap<u32, usize>, Vec<Option<PathBuf>>) {
    let fallback_cwd = probes
        .iter()
        .any(|probe| probe.expected_cwd.is_none())
        .then(|| std::env::current_dir().ok())
        .flatten();
    let mut active_roots: HashMap<u32, usize> = HashMap::new();
    let mut probe_folders: Vec<Option<PathBuf>> = Vec::with_capacity(probes.len());
    for (index, probe) in probes.iter().enumerate() {
        probe_folders.push(
            probe
                .expected_cwd
                .as_deref()
                .or(fallback_cwd.as_deref())
                .map(crate::folder_id::folder_identity),
        );
        if probe.process.pid == 0 {
            continue;
        }
        let Some(root_stat) = process_stat(probe.process.pid).filter(|stat| stat.alive) else {
            continue;
        };
        #[cfg(target_os = "linux")]
        if probe.process.start_time.is_none() || probe.process.start_time != Some(root_stat.start_time) {
            continue;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = root_stat;
        active_roots.insert(probe.process.pid, index);
    }
    (active_roots, probe_folders)
}

fn finalize_external_sessions(
    foreign_by_id: HashMap<String, crate::thread_list::ExternalClaudeSession>,
) -> Vec<crate::thread_list::ExternalClaudeSession> {
    let mut sessions: Vec<crate::thread_list::ExternalClaudeSession> = foreign_by_id.into_values().collect();
    sessions.sort_by(|l, r| {
        r.last_activity_millis()
            .cmp(&l.last_activity_millis())
            .then_with(|| l.session_id.cmp(&r.session_id))
            .then_with(|| l.pid.cmp(&r.pid))
    });
    sessions.truncate(crate::thread_list::MAX_EXTERNAL_CLAUDE_SESSIONS);
    sessions.sort_by(|l, r| l.session_id.cmp(&r.session_id).then_with(|| l.pid.cmp(&r.pid)));
    sessions
}

fn parse_external_claude_session(
    value: &Value,
    session_id: &str,
    pid: u32,
) -> Option<crate::thread_list::ExternalClaudeSession> {
    if let Some(kind_val) = value.get("kind") {
        let kind_str = kind_val.as_str()?.trim();
        if !kind_str.is_empty() && !kind_str.eq_ignore_ascii_case("interactive") {
            return None;
        }
    }
    let cwd = value
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|raw| {
            !raw.is_empty()
                && raw.len() <= crate::thread_list::MAX_EXTERNAL_CWD_BYTES
                && !raw.chars().any(char::is_control)
                && Path::new(raw).is_absolute()
        })
        .map(PathBuf::from);
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(|raw| crate::session_pickup::one_line(raw, crate::session_pickup::MAX_TITLE_CHARS))
        .filter(|clean| !clean.is_empty());
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .map(|raw| crate::session_pickup::one_line(raw, crate::thread_list::MAX_EXTERNAL_STATUS_CHARS))
        .filter(|clean| !clean.is_empty())
        .map(|clean| clean.to_ascii_lowercase());
    let pos_ts = |field: &str| value.get(field).and_then(Value::as_i64).filter(|&ts| ts > 0);
    Some(crate::thread_list::ExternalClaudeSession {
        session_id: session_id.to_owned(),
        pid,
        cwd,
        name,
        status,
        branch: None,
        started_at_millis: pos_ts("startedAt"),
        updated_at_millis: pos_ts("updatedAt"),
        status_updated_at_millis: pos_ts("statusUpdatedAt"),
    })
}

fn insert_preferred_external(
    map: &mut HashMap<String, crate::thread_list::ExternalClaudeSession>,
    candidate: crate::thread_list::ExternalClaudeSession,
) {
    let replace = map.get(&candidate.session_id).is_none_or(|existing| {
        (
            candidate.last_activity_millis(),
            candidate.since_millis(),
            std::cmp::Reverse(candidate.pid),
        ) > (
            existing.last_activity_millis(),
            existing.since_millis(),
            std::cmp::Reverse(existing.pid),
        )
    });
    if replace {
        map.insert(candidate.session_id.clone(), candidate);
    }
}

fn finalize_probe_candidates(
    probes: &[LiveClaudePanelProbe],
    candidates_by_probe: Vec<Vec<(usize, String)>>,
    snapshot: &mut LiveClaudeRegistrySnapshot,
) {
    let mut tentative: Vec<(String, String)> = Vec::new();
    let mut claim_counts: HashMap<String, usize> = HashMap::new();
    for (probe_index, matches) in candidates_by_probe.into_iter().enumerate() {
        let Some(min_depth) = matches.iter().map(|(depth, _)| *depth).min() else {
            continue;
        };
        let mut at_min_depth: HashSet<String> = HashSet::new();
        for (depth, session_id) in matches {
            if depth == min_depth {
                at_min_depth.insert(session_id);
            } else {
                snapshot.foreign_session_ids.insert(session_id);
            }
        }
        if at_min_depth.len() == 1 {
            if let Some(winner) = at_min_depth.into_iter().next() {
                *claim_counts.entry(winner.clone()).or_insert(0) += 1;
                tentative.push((probes[probe_index].local_id.clone(), winner));
            }
        } else {
            snapshot.foreign_session_ids.extend(at_min_depth);
        }
    }

    for (local_id, session_id) in tentative {
        if claim_counts.get(&session_id).copied() == Some(1) && !snapshot.foreign_session_ids.contains(&session_id) {
            snapshot.panel_sessions.push((local_id, session_id));
        } else {
            snapshot.foreign_session_ids.insert(session_id);
        }
    }
}

fn find_owning_probe_root(
    pid: u32,
    stat: ProcessTreeStat,
    active_roots: &HashMap<u32, usize>,
    process_stat: &impl Fn(u32) -> Option<ProcessTreeStat>,
) -> Option<(usize, usize)> {
    if active_roots.is_empty() {
        return None;
    }
    let mut cur_pid = pid;
    let mut cur_stat = stat;
    for depth in 0..=MAX_PROCESS_TREE_DEPTH {
        if let Some(&probe_index) = active_roots.get(&cur_pid) {
            return Some((probe_index, depth));
        }
        if depth == MAX_PROCESS_TREE_DEPTH || cur_stat.parent_pid <= 1 || cur_stat.parent_pid == cur_pid {
            return None;
        }
        let parent_stat = process_stat(cur_stat.parent_pid).filter(|parent| parent.alive)?;
        if cur_stat.start_time > 0 && parent_stat.start_time > cur_stat.start_time {
            return None;
        }
        cur_pid = cur_stat.parent_pid;
        cur_stat = parent_stat;
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_process_tree_stat(pid: u32) -> Option<ProcessTreeStat> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_linux_proc_stat(&stat)
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_proc_stat(stat: &str) -> Option<ProcessTreeStat> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?;
    let parent_pid: u32 = fields.next()?.parse().ok()?;
    let start_time: u64 = fields.nth(17)?.parse().ok()?;
    Some(ProcessTreeStat {
        parent_pid,
        start_time,
        alive: state != "Z" && state != "X" && state != "x",
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn unix_process_stat_table() -> HashMap<u32, ProcessTreeStat> {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,state="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }
    let Ok(stdout) = std::str::from_utf8(&output.stdout) else {
        return HashMap::new();
    };
    parse_ps_stat_table(stdout)
}

#[cfg(any(all(unix, not(target_os = "linux")), test))]
fn parse_ps_stat_table(stdout: &str) -> HashMap<u32, ProcessTreeStat> {
    let mut table = HashMap::new();
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        let Some(process_id) = fields.next().and_then(|token| token.parse::<u32>().ok()) else {
            continue;
        };
        let Some(parent_pid) = fields.next().and_then(|token| token.parse::<u32>().ok()) else {
            continue;
        };
        let Some(state) = fields.next() else {
            continue;
        };
        table.insert(
            process_id,
            ProcessTreeStat {
                parent_pid,
                start_time: 0,
                alive: !state.starts_with('Z'),
            },
        );
    }
    table
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        LiveClaudePanelProbe, LivePanelProcess, ProcessTreeStat, claude_session_transcript_exists_in,
        collect_live_session_ids, collect_verified_live_session_ids, parse_linux_proc_stat, parse_ps_stat_table,
        resolve_live_panel_sessions_from_dir,
    };

    fn write_entry(dir: &std::path::Path, name: &str, contents: &str) {
        std::fs::write(dir.join(name), contents).expect("write registry entry");
    }

    #[test]
    fn collects_session_ids_for_live_processes_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_entry(
            dir.path(),
            "101.json",
            r#"{"pid":101,"sessionId":"session-live","cwd":"/repo","status":"idle"}"#,
        );
        write_entry(
            dir.path(),
            "102.json",
            r#"{"pid":102,"sessionId":"session-dead","cwd":"/repo","status":"idle"}"#,
        );

        let ids = collect_live_session_ids(dir.path(), |pid| pid == 101);

        assert_eq!(ids, HashSet::from(["session-live".to_string()]));
    }

    #[test]
    fn skips_malformed_and_incomplete_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_entry(dir.path(), "broken.json", "not json at all");
        write_entry(dir.path(), "no-session.json", r#"{"pid":103}"#);
        write_entry(dir.path(), "no-pid.json", r#"{"sessionId":"session-x"}"#);
        write_entry(dir.path(), "empty-session.json", r#"{"pid":104,"sessionId":""}"#);
        write_entry(dir.path(), "ignored.txt", r#"{"pid":105,"sessionId":"session-txt"}"#);

        let ids = collect_live_session_ids(dir.path(), |_| true);

        assert!(ids.is_empty());
    }

    #[test]
    fn missing_registry_dir_yields_no_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");

        let ids = collect_live_session_ids(&missing, |_| true);

        assert!(ids.is_empty());
    }

    #[test]
    fn verified_registry_distinguishes_missing_from_unreadable() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(
            collect_verified_live_session_ids(&dir.path().join("missing"), |_| true)
                .expect("missing registry")
                .is_empty()
        );
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, "not a directory").expect("blocked registry");
        assert!(collect_verified_live_session_ids(&blocked, |_| true).is_err());
        std::fs::create_dir(dir.path().join("101.json")).expect("unreadable entry");
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
    }

    #[test]
    fn verified_registry_rejects_malformed_and_incomplete_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        for contents in [
            "not json",
            r#"{"pid":101}"#,
            r#"{"sessionId":"live"}"#,
            r#"{"pid":0,"sessionId":"live"}"#,
            r#"{"pid":101,"sessionId":""}"#,
            r#"{"pid":101,"pid":102,"sessionId":"live"}"#,
            r#"{"pid":102,"pid":101,"sessionId":"live"}"#,
            r#"{"pid":101,"sessionId":"live","sessionId":"stale"}"#,
            r#"{"pid":101,"sessionId":null}"#,
            r#"{"pid":-1,"sessionId":"live"}"#,
            r#"{"pid":1.5,"sessionId":"live"}"#,
            r#"[101,"live"]"#,
        ] {
            write_entry(dir.path(), "101.json", contents);
            assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
        }
    }

    #[test]
    fn verified_registry_protects_live_sessions_and_ignores_stale_processes() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_entry(
            dir.path(),
            "101.json",
            r#"{"pid":101,"sessionId":"00000000-0000-0000-0000-000000000101"}"#,
        );
        write_entry(
            dir.path(),
            "102.json",
            r#"{"pid":102,"sessionId":"00000000-0000-0000-0000-000000000102"}"#,
        );
        write_entry(dir.path(), "ignored.txt", "not a registry entry");
        assert_eq!(
            collect_verified_live_session_ids(dir.path(), |pid| pid == 101).expect("verified registry"),
            HashSet::from(["00000000-0000-0000-0000-000000000101".to_string()])
        );
    }

    #[test]
    fn verified_registry_rejects_inconsistent_pids_and_normalizes_uuid_spelling() {
        let dir = tempfile::tempdir().expect("registry");
        for (name, pid, id) in [
            ("101.json", 102, "00000000-0000-0000-0000-000000000101"),
            ("not-a-pid.json", 101, "00000000-0000-0000-0000-000000000101"),
            ("101.json", 101, "not-a-uuid"),
        ] {
            write_entry(
                dir.path(),
                name,
                &serde_json::json!({"pid":pid,"sessionId":id}).to_string(),
            );
            assert!(collect_verified_live_session_ids(dir.path(), |_| false).is_err());
            std::fs::remove_file(dir.path().join(name)).expect("remove invalid entry");
        }
        write_entry(
            dir.path(),
            "101.json",
            r#"{"pid":101,"sessionId":"0000000000000000000000000000ABCD"}"#,
        );
        assert_eq!(
            collect_verified_live_session_ids(dir.path(), |_| true).expect("normalized ID"),
            HashSet::from(["00000000-0000-0000-0000-00000000abcd".to_string()])
        );
    }

    #[test]
    fn verified_registry_bounds_entry_bytes_and_total_directory_entries() {
        let dir = tempfile::tempdir().expect("registry");
        let record = r#"{"pid":101,"sessionId":"00000000-0000-0000-0000-000000000101"}"#;
        let contents = format!(
            "{record}{}",
            " ".repeat(usize::try_from(super::MAX_REGISTRY_ENTRY_BYTES).expect("entry limit fits") - record.len())
        );
        write_entry(dir.path(), "101.json", &contents);
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_ok());
        write_entry(dir.path(), "101.json", &(contents + " "));
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
        std::fs::remove_file(dir.path().join("101.json")).expect("remove oversized entry");
        for index in 0..super::MAX_REGISTRY_ENTRIES {
            write_entry(dir.path(), &format!("{index}.txt"), "ignored");
        }
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_ok());
        write_entry(dir.path(), "overflow.txt", "ignored");
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn verified_registry_rejects_links_and_fifos_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().expect("registry");
        let record = dir.path().join("record.txt");
        std::fs::write(
            &record,
            r#"{"pid":101,"sessionId":"00000000-0000-0000-0000-000000000101"}"#,
        )
        .expect("record");
        let entry = dir.path().join("101.json");
        std::os::unix::fs::symlink(&record, &entry).expect("linked entry");
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
        std::fs::remove_file(&entry).expect("remove link");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&entry)
                .status()
                .expect("create FIFO entry")
                .success()
        );
        assert!(collect_verified_live_session_ids(dir.path(), |_| true).is_err());
    }

    #[test]
    fn transcript_lookup_finds_session_files_across_projects() {
        let projects = tempfile::tempdir().expect("tempdir");
        let project_dir = projects.path().join("-repo-one");
        std::fs::create_dir_all(&project_dir).expect("create project dir");
        std::fs::write(project_dir.join("session-1.jsonl"), "{}\n").expect("write transcript");

        assert!(claude_session_transcript_exists_in(projects.path(), "session-1"));
        assert!(!claude_session_transcript_exists_in(projects.path(), "session-2"));
        assert!(!claude_session_transcript_exists_in(projects.path(), ""));
        assert!(!claude_session_transcript_exists_in(projects.path(), "../session-1"));
        assert!(!claude_session_transcript_exists_in(
            &projects.path().join("missing"),
            "session-1"
        ));
    }

    #[test]
    fn live_session_reader_bounds_entry_bytes_and_skips_links() {
        let dir = tempfile::tempdir().expect("registry");
        let record = r#"{"pid":101,"sessionId":"session-live"}"#;
        let at_limit = format!(
            "{record}{}",
            " ".repeat(usize::try_from(super::MAX_REGISTRY_ENTRY_BYTES).expect("entry limit fits") - record.len())
        );
        write_entry(dir.path(), "101.json", &at_limit);
        assert_eq!(
            collect_live_session_ids(dir.path(), |_| true),
            HashSet::from(["session-live".to_string()])
        );
        write_entry(dir.path(), "101.json", &(at_limit + " "));
        assert!(collect_live_session_ids(dir.path(), |_| true).is_empty());

        #[cfg(unix)]
        {
            let target = dir.path().join("target.txt");
            std::fs::write(&target, record).expect("target");
            std::fs::remove_file(dir.path().join("101.json")).expect("remove");
            std::os::unix::fs::symlink(&target, dir.path().join("101.json")).expect("symlink");
            assert!(collect_live_session_ids(dir.path(), |_| true).is_empty());
        }
    }

    fn sample_process_tree_stat(pid: u32) -> Option<ProcessTreeStat> {
        let (parent_pid, start_time) = match pid {
            100 => (1, 10),
            200 => (1, 20),
            201 => (200, 21),
            202 => (201, 22),
            203 => (202, 23),
            300 => (1, 30),
            301 => (300, 31),
            900 => (1, 90),
            _ => return None,
        };
        Some(ProcessTreeStat {
            parent_pid,
            start_time,
            alive: true,
        })
    }

    #[test]
    fn resolves_direct_and_wrapper_descendant_panel_sessions_and_isolates_foreign_pids() {
        let root = tempfile::tempdir().expect("tempdir");
        let sessions = root.path().join("sessions");
        let repo_a = root.path().join("repo-a");
        let repo_b = root.path().join("repo-b");
        let other = root.path().join("other");
        for dir in [&sessions, &repo_a, &repo_b, &other] {
            std::fs::create_dir_all(dir).expect("create dir");
        }

        let sid_a = "00000000-0000-0000-0000-0000000000A1";
        let sid_b = "00000000-0000-0000-0000-0000000000b2";
        let sid_sub = "00000000-0000-0000-0000-0000000000b3";
        let sid_wrong_cwd = "00000000-0000-0000-0000-0000000000c4";
        let sid_foreign = "00000000-0000-0000-0000-0000000000f9";

        for (file, pid, sid, cwd) in [
            ("100.json", 100, sid_a, repo_a.display().to_string()),
            ("202.json", 202, sid_b, format!("{}/", repo_b.display())),
            ("203.json", 203, sid_sub, repo_b.display().to_string()),
            ("301.json", 301, sid_wrong_cwd, other.display().to_string()),
            ("900.json", 900, sid_foreign, repo_a.display().to_string()),
        ] {
            write_entry(
                &sessions,
                file,
                &serde_json::json!({"pid": pid, "sessionId": sid, "cwd": cwd}).to_string(),
            );
        }

        let probe = |local_id: &str, pid: u32, start_time: u64, cwd: std::path::PathBuf| {
            #[cfg(not(target_os = "linux"))]
            let _ = start_time;
            LiveClaudePanelProbe {
                local_id: local_id.into(),
                process: LivePanelProcess {
                    pid,
                    #[cfg(target_os = "linux")]
                    start_time: Some(start_time),
                },
                expected_cwd: Some(cwd),
            }
        };
        let probes = vec![
            probe("panel-a", 100, 10, repo_a.clone()),
            probe("panel-b", 200, 20, repo_b),
            probe("panel-c", 300, 30, repo_a),
        ];

        let snapshot = resolve_live_panel_sessions_from_dir(&sessions, &probes, sample_process_tree_stat);

        assert_eq!(
            snapshot.panel_sessions,
            vec![
                ("panel-a".into(), "00000000-0000-0000-0000-0000000000a1".into()),
                ("panel-b".into(), sid_b.into()),
            ]
        );
        assert!(snapshot.foreign_session_ids.contains(sid_sub));
        assert!(snapshot.foreign_session_ids.contains(sid_wrong_cwd));
        assert!(snapshot.foreign_session_ids.contains(sid_foreign));
        assert_eq!(snapshot.foreign_sessions.len(), 1);
        assert_eq!(snapshot.foreign_sessions[0].session_id, sid_foreign);
        assert_eq!(snapshot.foreign_sessions[0].pid, 900);
    }

    #[test]
    fn snapshot_sanitizes_external_claude_fields_and_skips_non_interactive_or_dead_entries() {
        let root = tempfile::tempdir().expect("tempdir");
        let sessions = root.path().join("sessions");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(&repo).expect("repo");

        let sid_ext = "00000000-0000-4000-8000-000000000901";
        let sid_bg = "00000000-0000-4000-8000-000000000902";
        let sid_dead = "00000000-0000-4000-8000-000000000903";
        write_entry(
            &sessions,
            "900.json",
            &serde_json::json!({
                "pid": 900,
                "sessionId": sid_ext,
                "cwd": repo.display().to_string(),
                "kind": "interactive",
                "name": "  Audit\n\x1b[31msync wire\x07  ",
                "status": "  SHELL ",
                "startedAt": 1_700_000_000_000_i64,
                "updatedAt": 1_700_000_120_000_i64,
                "statusUpdatedAt": 1_700_000_060_000_i64
            })
            .to_string(),
        );
        write_entry(
            &sessions,
            "901.json",
            &serde_json::json!({
                "pid": 901,
                "sessionId": sid_bg,
                "cwd": "relative/not-allowed",
                "kind": "subagent",
                "name": "Background child",
                "status": "working"
            })
            .to_string(),
        );
        write_entry(
            &sessions,
            "902.json",
            &serde_json::json!({
                "pid": 902,
                "sessionId": sid_dead,
                "cwd": repo.display().to_string(),
                "name": "Crashed process",
                "status": "working"
            })
            .to_string(),
        );

        let snapshot = resolve_live_panel_sessions_from_dir(&sessions, &[], |pid| {
            matches!(pid, 900 | 901).then_some(ProcessTreeStat {
                parent_pid: 1,
                start_time: 50,
                alive: true,
            })
        });
        assert!(snapshot.foreign_session_ids.contains(sid_ext));
        assert!(snapshot.foreign_session_ids.contains(sid_bg));
        assert!(!snapshot.foreign_session_ids.contains(sid_dead));
        assert_eq!(snapshot.foreign_sessions.len(), 1);
        let ext = &snapshot.foreign_sessions[0];
        assert_eq!(ext.session_id, sid_ext);
        assert_eq!(ext.pid, 900);
        assert_eq!(ext.cwd.as_deref(), Some(repo.as_path()));
        assert_eq!(ext.status.as_deref(), Some("shell"));
        assert_eq!(ext.since_millis(), 1_700_000_060_000);
        assert_eq!(ext.last_activity_millis(), 1_700_000_120_000);
        assert!(ext.name.as_deref().is_some_and(|n| !n.chars().any(char::is_control)));
    }

    #[test]
    fn parses_linux_proc_stat_and_ps_table_and_rejects_zombies() {
        let stat = "202 (claude (worker)) S 201 200 200 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 0 987654 0 0";
        assert_eq!(
            parse_linux_proc_stat(stat),
            Some(ProcessTreeStat {
                parent_pid: 201,
                start_time: 987_654,
                alive: true,
            })
        );
        let zombie = "202 (claude) Z 201 200 200 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 0 987654 0 0";
        assert!(!parse_linux_proc_stat(zombie).expect("parsed").alive);

        let ps = "  100     1 S+\n  101   100 Z+\n";
        let table = parse_ps_stat_table(ps);
        assert!(table[&100].alive);
        assert_eq!(table[&100].parent_pid, 1);
        assert!(!table[&101].alive);
    }
}
