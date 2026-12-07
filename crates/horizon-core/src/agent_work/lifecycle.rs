use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::horizon_home::HorizonHome;
use crate::panel::current_unix_millis;
use crate::runtime_state::{AgentSessionCatalog, LiveClaudePanelProbe};
use crate::{Board, PanelId, PanelKind};

use super::brief::AgentBrief;
use super::prompt_detail::PromptDetail;
use super::repository::{
    JsonlGitScanState, RawSessionGitFacts, ScannedSessionFacts, ThreadGitFacts, read_folder_branch,
    resolve_thread_git_facts, scan_jsonl_session_facts_for,
};
use super::{
    PI_EXTENSION_FILE, ResumePolicy, SuspendRecord, TranscriptSnapshot, TurnLedger, TurnState, WORK_EXECUTABLE_ENV,
    WORK_KIND_ENV, WORK_OWNER_ENV, WORK_PANEL_ENV, WORK_ROOT_ENV, WorkStore,
};

const MISSING_TRANSCRIPT_COOLDOWN: Duration = Duration::from_secs(2);

/// Snapshot of one visible local agent panel whose Git branch and pull request
/// are resolved on the background attention worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedPanelGitTarget {
    pub local_id: String,
    pub kind: PanelKind,
    pub cwd: Option<PathBuf>,
    pub session_id: Option<String>,
    pub work_owner_token: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PathStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl PathStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

const FOLDER_BRANCH_CACHE_TTL: Duration = Duration::from_secs(2);
const MAX_FOLDER_BRANCH_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Debug)]
enum CachedTranscriptPath {
    Found(PathBuf),
    Missing(Instant),
}

/// Worker-resolved Git facts, in-memory agent briefs, and waiting prompt
/// details per panel `local_id`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedSessionFacts {
    pub git_facts: HashMap<String, ThreadGitFacts>,
    pub briefs: HashMap<String, AgentBrief>,
    pub prompt_details: HashMap<String, PromptDetail>,
}

/// Worker-side cache of transcript and session-store Git metadata keyed by file
/// modification stamps and byte offsets so unchanged stores are not re-parsed
/// and growing transcripts scan only newly appended bytes.
#[derive(Default)]
pub struct SessionFactsCache {
    jsonl_facts: HashMap<PathBuf, JsonlGitScanState>,
    session_paths: HashMap<(PanelKind, String), CachedTranscriptPath>,
    codex_stamp: Option<(Option<PathStamp>, Option<PathStamp>)>,
    codex_entries: HashMap<String, (RawSessionGitFacts, Option<PathBuf>)>,
    folder_branches: HashMap<PathBuf, (Instant, Option<String>)>,
}

impl SessionFactsCache {
    fn read_cached_jsonl(&mut self, path: &Path, preferred_prompt_id: Option<&str>) -> Option<ScannedSessionFacts> {
        if let Some(state) = self.jsonl_facts.get_mut(path) {
            let result = scan_jsonl_session_facts_for(path, state, preferred_prompt_id);
            if result.is_none() {
                self.jsonl_facts.remove(path);
            }
            return result;
        }
        if self.jsonl_facts.len() >= 256
            && let Some(evict) = self.jsonl_facts.keys().next().cloned()
        {
            self.jsonl_facts.remove(&evict);
        }
        let mut state = JsonlGitScanState::default();
        let result = scan_jsonl_session_facts_for(path, &mut state, preferred_prompt_id)?;
        self.jsonl_facts.insert(path.to_path_buf(), state);
        Some(result)
    }

    fn read_store_facts(
        &mut self,
        home: &Path,
        kind: PanelKind,
        session_id: &str,
        preferred_prompt_id: Option<&str>,
    ) -> ScannedSessionFacts {
        match kind {
            PanelKind::Claude | PanelKind::Pi => {
                let key = (kind, session_id.to_owned());
                match self.session_paths.get(&key).cloned() {
                    Some(CachedTranscriptPath::Found(cached_path)) => {
                        if let Some(result) = self.read_cached_jsonl(&cached_path, preferred_prompt_id) {
                            return result;
                        }
                        self.session_paths.remove(&key);
                    }
                    Some(CachedTranscriptPath::Missing(checked_at))
                        if checked_at.elapsed() < MISSING_TRANSCRIPT_COOLDOWN =>
                    {
                        return ScannedSessionFacts::default();
                    }
                    Some(CachedTranscriptPath::Missing(_)) | None => {}
                }
                if self.session_paths.len() >= 256 {
                    self.session_paths.clear();
                }
                let Some(found) = AgentSessionCatalog::find_session_transcript_in_home(home, kind, session_id) else {
                    self.session_paths
                        .insert(key, CachedTranscriptPath::Missing(Instant::now()));
                    return ScannedSessionFacts::default();
                };
                let result = self.read_cached_jsonl(&found, preferred_prompt_id).unwrap_or_default();
                self.session_paths.insert(key, CachedTranscriptPath::Found(found));
                result
            }
            PanelKind::Codex => {
                let Some((mut facts, rollout_path)) = self.codex_entries.get(session_id).cloned() else {
                    return ScannedSessionFacts::default();
                };
                let mut brief = AgentBrief::default();
                let mut prompt_detail = None;
                if let Some(rollout) = rollout_path.as_deref()
                    && let Some(rollout_scanned) = self.read_cached_jsonl(rollout, preferred_prompt_id)
                {
                    facts.model_in_use = rollout_scanned.facts.model_in_use;
                    if facts.branch.is_none() {
                        facts.branch = rollout_scanned.facts.branch;
                    }
                    if facts.pull_request.is_none() {
                        let branch = facts.branch.clone();
                        facts.pull_request = rollout_scanned.facts.pull_request.map(|(n, b)| (n, b.or(branch)));
                    }
                    brief = rollout_scanned.brief;
                    prompt_detail = rollout_scanned.prompt_detail;
                }
                ScannedSessionFacts {
                    facts,
                    brief,
                    prompt_detail,
                }
            }
            _ => ScannedSessionFacts::default(),
        }
    }

    fn refresh_codex_batch(&mut self, home: &Path, codex_ids: &[&str]) {
        if codex_ids.is_empty() {
            return;
        }
        let Some(db_path) = crate::local_store::codex_db_path_in(&home.join(".codex")) else {
            return;
        };
        let mut wal = db_path.as_os_str().to_os_string();
        wal.push("-wal");
        let stamp = (PathStamp::of(&db_path), PathStamp::of(Path::new(&wal)));
        let stamp_changed = self.codex_stamp.as_ref() != Some(&stamp);
        if stamp_changed {
            self.codex_entries.clear();
            self.codex_stamp = Some(stamp);
        }
        let missing: Vec<&str> = codex_ids
            .iter()
            .copied()
            .filter(|id| !self.codex_entries.contains_key(*id))
            .collect();
        if missing.is_empty() {
            return;
        }
        let loaded = AgentSessionCatalog::read_codex_git_facts_in_home(home, &missing);
        for id in missing {
            let entry = loaded.get(id).map_or_else(
                || (RawSessionGitFacts::default(), None),
                |e| (e.db_facts.clone(), e.rollout_path.clone()),
            );
            self.codex_entries.insert(id.to_owned(), entry);
        }
    }

    /// Polls watched local panels and, when `watch_external` is true, live
    /// external Claude sessions with cached per-folder Git branch lookup.
    #[must_use]
    pub fn poll_watched(
        &mut self,
        store: &WorkStore,
        user_home: Option<&Path>,
        panels: &[WatchedAgentPanel],
        watch_external: bool,
    ) -> WatchedAgentPoll {
        poll_watched_inner(store, user_home, panels, watch_external, Some(self))
    }

    fn cached_folder_branch_with(
        &mut self,
        cwd: &Path,
        now: Instant,
        read: impl FnOnce(&Path) -> Option<String>,
    ) -> Option<String> {
        if let Some((checked_at, cached)) = self.folder_branches.get(cwd)
            && now.saturating_duration_since(*checked_at) < FOLDER_BRANCH_CACHE_TTL
        {
            return cached.clone();
        }
        if self.folder_branches.len() >= MAX_FOLDER_BRANCH_CACHE_ENTRIES {
            self.folder_branches
                .retain(|_, (checked_at, _)| now.saturating_duration_since(*checked_at) < FOLDER_BRANCH_CACHE_TTL);
            if self.folder_branches.len() >= MAX_FOLDER_BRANCH_CACHE_ENTRIES {
                self.folder_branches.clear();
            }
        }
        let branch = read(cwd);
        self.folder_branches.insert(cwd.to_path_buf(), (now, branch.clone()));
        branch
    }

    /// Resolves `local_id -> ThreadGitFacts` for `targets` off the UI thread,
    /// reusing records already read during `poll` so each `WorkStore` file is
    /// opened at most once per worker pass.
    #[must_use]
    pub fn resolve(
        &mut self,
        store: &WorkStore,
        user_home: Option<&Path>,
        targets: &[WatchedPanelGitTarget],
        poll: &WatchedAgentPoll,
    ) -> HashMap<String, ThreadGitFacts> {
        self.resolve_with_briefs(store, user_home, targets, poll).git_facts
    }

    /// Resolves both Git facts and in-memory [`AgentBrief`]s for `targets` off
    /// the UI thread in one transcript pass.
    #[must_use]
    pub fn resolve_with_briefs(
        &mut self,
        store: &WorkStore,
        user_home: Option<&Path>,
        targets: &[WatchedPanelGitTarget],
        poll: &WatchedAgentPoll,
    ) -> ResolvedSessionFacts {
        if targets.is_empty() {
            return ResolvedSessionFacts::default();
        }
        let reconciled: HashMap<&str, &str> = poll
            .sessions
            .iter()
            .map(|entry| (entry.local_id.as_str(), entry.session_id.as_str()))
            .collect();
        if let Some(home) = user_home {
            let codex_ids: Vec<&str> = targets
                .iter()
                .filter(|t| t.kind == PanelKind::Codex)
                .filter_map(|t| {
                    reconciled
                        .get(t.local_id.as_str())
                        .copied()
                        .or(t.session_id.as_deref())
                        .filter(|sid| valid_observed_session_id(PanelKind::Codex, sid))
                })
                .collect();
            self.refresh_codex_batch(home, &codex_ids);
        }

        let mut folder_branches: HashMap<PathBuf, Option<String>> = HashMap::new();
        let mut git_facts = HashMap::with_capacity(targets.len());
        let mut briefs = HashMap::with_capacity(targets.len());
        let mut prompt_details = HashMap::with_capacity(targets.len());
        for target in targets {
            let sid = reconciled
                .get(target.local_id.as_str())
                .copied()
                .or(target.session_id.as_deref())
                .filter(|s| valid_observed_session_id(target.kind, s));
            let owned_record = polled_owned_record(store, target, sid, poll);
            let effective_cwd = owned_record
                .as_ref()
                .map(|r| &r.cwd)
                .filter(|p| p.is_absolute() && !p.as_os_str().is_empty())
                .or(target.cwd.as_ref());
            let folder_branch = effective_cwd.and_then(|cwd| {
                folder_branches
                    .entry(cwd.clone())
                    .or_insert_with(|| read_folder_branch(cwd))
                    .clone()
            });
            let ledger_facts = owned_record
                .as_ref()
                .map_or_else(RawSessionGitFacts::default, |r| r.ledger.git_facts());
            let scanned = self.resolve_session_facts(user_home, target.kind, sid, owned_record.as_ref());
            let facts = resolve_thread_git_facts(folder_branch.as_deref(), &ledger_facts, &scanned.facts);
            if facts.branch.is_some() || facts.pull_request.is_some() || facts.model_in_use.is_some() {
                git_facts.insert(target.local_id.clone(), facts);
            }
            if !scanned.brief.is_empty() {
                briefs.insert(target.local_id.clone(), scanned.brief);
            }
            if let Some(detail) = scanned.prompt_detail.filter(|d| !d.is_empty()) {
                prompt_details.insert(target.local_id.clone(), detail);
            }
        }
        ResolvedSessionFacts {
            git_facts,
            briefs,
            prompt_details,
        }
    }

    fn resolve_session_facts(
        &mut self,
        user_home: Option<&Path>,
        kind: PanelKind,
        sid: Option<&str>,
        owned_record: Option<&PolledWorkContext>,
    ) -> ScannedSessionFacts {
        let preferred_prompt_id = owned_record.and_then(|r| r.ledger.blocked_tool_use_id());
        let direct = owned_record
            .filter(|r| !r.transcript_path.as_os_str().is_empty())
            .and_then(|r| self.read_cached_jsonl(&r.transcript_path, preferred_prompt_id));
        let had_direct_transcript = direct.is_some();
        let mut scanned = direct.unwrap_or_default();
        let needs_store = kind == PanelKind::Codex || !had_direct_transcript;
        if needs_store
            && (scanned.facts.branch.is_none()
                || scanned.facts.pull_request.is_none()
                || scanned.facts.model_in_use.is_none()
                || scanned.brief.is_empty()
                || scanned.prompt_detail.is_none())
            && let (Some(home), Some(sid)) = (user_home, sid)
        {
            let from_store = self.read_store_facts(home, kind, sid, preferred_prompt_id);
            if scanned.facts.branch.is_none() {
                scanned.facts.branch = from_store.facts.branch;
            }
            if scanned.facts.pull_request.is_none() {
                scanned.facts.pull_request = from_store.facts.pull_request;
            }
            if scanned.facts.model_in_use.is_none() {
                scanned.facts.model_in_use = from_store.facts.model_in_use;
            }
            if scanned.brief.is_empty() {
                scanned.brief = from_store.brief;
            }
            if scanned.prompt_detail.is_none() {
                scanned.prompt_detail = from_store.prompt_detail;
            }
        }
        scanned
    }
}

fn polled_owned_record(
    store: &WorkStore,
    target: &WatchedPanelGitTarget,
    sid: Option<&str>,
    poll: &WatchedAgentPoll,
) -> Option<PolledWorkContext> {
    let record = match poll.work_contexts.get(&target.local_id) {
        Some(already_polled) => already_polled.clone(),
        None => store
            .read_report(&target.local_id)
            .ok()
            .flatten()
            .map(|r| PolledWorkContext {
                kind: r.kind,
                owner_token: r.owner_token,
                cwd: r.cwd,
                transcript_path: r.transcript_path,
                ledger: r.ledger,
            }),
    };
    record.filter(|record| {
        record.kind == target.kind
            && (target.work_owner_token.as_deref() == Some(record.owner_token.as_str())
                || (target.work_owner_token.is_none()
                    && !record.ledger.session_id.is_empty()
                    && sid == Some(record.ledger.session_id.as_str())))
    })
}

/// Snapshots visible local agent panels on `board` without performing file or
/// process I/O. Remote SSH panels and machine-placed workspaces are skipped.
#[must_use]
pub fn watched_panel_git_targets(board: &Board) -> Vec<WatchedPanelGitTarget> {
    board
        .panels
        .iter()
        .filter(|panel| {
            panel.visible
                && !panel.transient
                && panel.kind.is_agent()
                && panel.ssh_connection.is_none()
                && panel.remote_workspace().is_none()
        })
        .filter_map(|panel| {
            let workspace = board.workspace(panel.workspace_id)?;
            if !workspace.place.is_local() {
                return None;
            }
            let cwd = panel.launch_cwd.clone().or_else(|| workspace.cwd.clone());
            Some(WatchedPanelGitTarget {
                local_id: panel.local_id.clone(),
                kind: panel.kind,
                cwd,
                session_id: panel.session_id().map(str::to_owned),
                work_owner_token: panel.work_owner_token().map(str::to_owned),
            })
        })
        .collect()
}

/// Snapshot of one live agent panel sent to background attention or shutdown workers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedAgentPanel {
    pub panel_id: PanelId,
    pub local_id: String,
    pub kind: PanelKind,
    pub work_owner_token: Option<String>,
    pub claude_probe: Option<LiveClaudePanelProbe>,
}

/// Authoritative session observed for one watched panel during a background poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciledPanelSession {
    pub panel_id: PanelId,
    pub local_id: String,
    pub kind: PanelKind,
    pub work_owner_token: Option<String>,
    pub session_id: String,
    pub updated_at_millis: i64,
    pub from_live_process: bool,
}

/// Work-record fields retained from one `WorkStore::read_report` pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolledWorkContext {
    pub kind: PanelKind,
    pub owner_token: String,
    pub cwd: PathBuf,
    pub transcript_path: PathBuf,
    pub ledger: TurnLedger,
}

/// Combined result of one off-UI-thread `WorkStore` and live-PID registry poll.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchedAgentPoll {
    pub entries: Vec<(PanelId, String, Option<TurnLedger>)>,
    pub raw_records: Vec<(String, Option<(String, TurnLedger)>)>,
    pub work_contexts: HashMap<String, Option<PolledWorkContext>>,
    pub sessions: Vec<ReconciledPanelSession>,
    pub foreign_claude_sessions: HashSet<String>,
    pub external_claude_sessions: Vec<crate::thread_list::ExternalClaudeSession>,
}

pub(crate) fn valid_observed_session_id(kind: PanelKind, session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 512
        && session_id != "."
        && session_id != ".."
        && session_id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && !session_id.contains(['/', '\\'])
        && !session_id.chars().any(char::is_control)
        && (kind != PanelKind::Claude
            || session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
}

/// Resolves the matching user home for `horizon_root`, keeping isolated
/// `<temp>/.horizon` or `<temp>` test stores scoped to `<temp>` without reading `$HOME`.
#[must_use]
pub fn user_home_for_horizon_root(horizon_root: &Path) -> Option<std::path::PathBuf> {
    if horizon_root == HorizonHome::resolve().root() {
        return crate::local_store::user_home_dir();
    }
    if horizon_root.file_name().and_then(std::ffi::OsStr::to_str) == Some(".horizon") {
        return horizon_root.parent().map(Path::to_path_buf);
    }
    Some(horizon_root.to_path_buf())
}

/// Polls `WorkStore` records and `<user_home>/.claude/sessions/` for `panels`.
///
/// When a live Claude process registry entry reports a newer or unhooked session
/// for its owning panel, this also reconciles the matching `WorkStore` record so
/// subsequent hooks and startup recovery observe the same session ID.
#[must_use]
pub fn poll_watched_agent_panels(
    store: &WorkStore,
    user_home: Option<&Path>,
    panels: &[WatchedAgentPanel],
) -> WatchedAgentPoll {
    poll_watched_inner(store, user_home, panels, false, None)
}

fn poll_watched_inner(
    store: &WorkStore,
    user_home: Option<&Path>,
    panels: &[WatchedAgentPanel],
    watch_external: bool,
    mut branch_cache: Option<&mut SessionFactsCache>,
) -> WatchedAgentPoll {
    let now_millis = current_unix_millis();
    let claude_probes: Vec<LiveClaudePanelProbe> =
        panels.iter().filter_map(|panel| panel.claude_probe.clone()).collect();
    let live_snapshot = match user_home.filter(|_| watch_external || !claude_probes.is_empty()) {
        Some(home) => crate::runtime_state::snapshot_live_claude_sessions_in(home, &claude_probes, watch_external),
        None => crate::runtime_state::LiveClaudeRegistrySnapshot::default(),
    };
    let live_by_local_id: HashMap<String, String> = live_snapshot.panel_sessions.into_iter().collect();
    let all_panel_live_ids: HashSet<&str> = live_by_local_id.values().map(String::as_str).collect();

    let mut entries = Vec::with_capacity(panels.len());
    let mut raw_records = Vec::with_capacity(panels.len());
    let mut work_contexts = HashMap::with_capacity(panels.len());
    let mut sessions = Vec::new();
    for panel in panels {
        let live_sid = live_by_local_id
            .get(&panel.local_id)
            .filter(|sid| !live_snapshot.foreign_session_ids.contains(*sid));
        if let (Some(live_sid), Some(owner_token)) = (live_sid, panel.work_owner_token.as_deref()) {
            let _ = store.reconcile_live_session(&panel.local_id, panel.kind, owner_token, live_sid, now_millis);
        }

        let stored = store.read_report(&panel.local_id).ok().flatten();
        work_contexts.insert(
            panel.local_id.clone(),
            stored.as_ref().map(|r| PolledWorkContext {
                kind: r.kind,
                owner_token: r.owner_token.clone(),
                cwd: r.cwd.clone(),
                transcript_path: r.transcript_path.clone(),
                ledger: r.ledger.clone(),
            }),
        );
        let record = stored.map(|record| (record.owner_token, record.ledger));
        let ledger = record.as_ref().map(|(_, ledger)| ledger.clone());

        if let Some(live_sid) = live_sid {
            let updated_at_millis = record
                .as_ref()
                .filter(|(owner, ledger)| {
                    panel.work_owner_token.as_deref() == Some(owner.as_str())
                        && ledger.heard_an_event()
                        && ledger.session_id == *live_sid
                })
                .map_or(now_millis, |(_, ledger)| ledger.updated_at_millis);
            sessions.push(ReconciledPanelSession {
                panel_id: panel.panel_id,
                local_id: panel.local_id.clone(),
                kind: panel.kind,
                work_owner_token: panel.work_owner_token.clone(),
                session_id: live_sid.clone(),
                updated_at_millis,
                from_live_process: true,
            });
        } else if let Some((owner_token, ledger)) = &record
            && panel.work_owner_token.as_deref() == Some(owner_token.as_str())
            && ledger.heard_an_event()
            && !ledger.session_id.is_empty()
            && (panel.kind != PanelKind::Claude
                || (!live_snapshot.foreign_session_ids.contains(&ledger.session_id)
                    && !all_panel_live_ids.contains(ledger.session_id.as_str())))
        {
            sessions.push(ReconciledPanelSession {
                panel_id: panel.panel_id,
                local_id: panel.local_id.clone(),
                kind: panel.kind,
                work_owner_token: Some(owner_token.clone()),
                session_id: ledger.session_id.clone(),
                updated_at_millis: ledger.updated_at_millis,
                from_live_process: false,
            });
        }

        entries.push((panel.panel_id, panel.local_id.clone(), ledger));
        raw_records.push((panel.local_id.clone(), record));
    }

    let external_claude_sessions = if watch_external {
        let now = Instant::now();
        let mut ext = live_snapshot.foreign_sessions;
        for session in &mut ext {
            if let Some(cwd) = session.cwd.as_deref() {
                session.branch = match branch_cache.as_deref_mut() {
                    Some(cache) => cache.cached_folder_branch_with(cwd, now, super::repository::read_folder_branch),
                    None => super::repository::read_folder_branch(cwd),
                };
            }
        }
        ext
    } else {
        Vec::new()
    };

    WatchedAgentPoll {
        entries,
        raw_records,
        work_contexts,
        sessions,
        foreign_claude_sessions: live_snapshot.foreign_session_ids,
        external_claude_sessions,
    }
}

pub(crate) struct WorkLaunch<'a> {
    pub panel: &'a str,
    pub kind: PanelKind,
    pub policy: &'a ResumePolicy,
    pub cwd: Option<&'a Path>,
    pub session_id: Option<&'a str>,
    pub default_command: bool,
}

pub(crate) struct WorkOwner {
    store: WorkStore,
    panel: String,
    token: String,
    interrupted: AtomicBool,
    /// Whether this launch continues the work of its panel after a restart. A
    /// launch that only reports its attention state writes no handoff and never
    /// interrupts its agent at shutdown.
    continues: bool,
}

impl WorkLaunch<'_> {
    pub(crate) fn owned_command(
        &self,
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Option<String> {
        if !self.policy.enabled || !self.default_command || !self.kind.is_agent() {
            return None;
        }
        super::command::owned_command(program, args, self.cwd, env)
    }

    /// Whether this launch reports its attention state through a work ledger.
    /// A Pi panel reports it through the Horizon extension, which Horizon can
    /// add only to its own `pi` command. Codex and Agy read the Horizon hooks
    /// from their user hooks files, so every Codex or Agy command that keeps
    /// the panel environment
    /// reports.
    pub(crate) fn is_observed(&self) -> bool {
        cfg!(unix)
            && match self.kind {
                PanelKind::Claude | PanelKind::Codex | PanelKind::Agy => true,
                PanelKind::Pi => self.default_command,
                _ => false,
            }
    }

    /// Whether this launch continues the work of its panel after a restart.
    pub(crate) fn continues_work(&self) -> bool {
        cfg!(target_os = "linux") && self.policy.enabled && self.kind == PanelKind::Claude && self.default_command
    }

    pub(crate) fn attach(
        &self,
        owned_command: Option<&str>,
        args: &mut [String],
        env: &mut HashMap<String, String>,
    ) -> Option<Arc<WorkOwner>> {
        if !self.is_observed() || (self.continues_work() && owned_command.is_none()) {
            return None;
        }
        if args.len() != 2 || args[0] != "-ic" {
            return None;
        }
        let cwd = self
            .cwd
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())?
            .canonicalize()
            .ok()?;
        let home = HorizonHome::resolve();
        let plugin = home.agent_work_plugin_dir_for_host(crate::browser::manifest::host_instance());
        let integration = WorkIntegration::of(self.kind)?;
        if !plugin.join(integration.required_file()).is_file() {
            return None;
        }
        let executable = std::env::current_exe().ok()?;
        let executable = executable.to_str()?;
        let root = home.root().to_str()?;
        let plugin = plugin.to_str()?;
        let token = uuid::Uuid::new_v4().to_string();
        let store = WorkStore::new(home.root());
        if store
            .register_owner(self.panel, self.kind, &token, self.session_id, &cwd)
            .is_err()
        {
            tracing::warn!("the work ledger of this launch could not be initialized");
            return None;
        }
        // The PTY must own the provider when continuing work across restarts,
        // so joining its teardown proves provider exit before sealing handoffs.
        if let Some(owned_command) = owned_command {
            owned_command.clone_into(&mut args[1]);
        }
        integration.add_to(&mut args[1], plugin);
        for (key, value) in [
            (WORK_ROOT_ENV, root),
            (WORK_PANEL_ENV, self.panel),
            (WORK_OWNER_ENV, &token),
            (WORK_KIND_ENV, integration.kind_value()),
            (WORK_EXECUTABLE_ENV, executable),
        ] {
            env.insert(key.to_owned(), value.to_owned());
        }
        Some(Arc::new(WorkOwner {
            store,
            panel: self.panel.to_owned(),
            token,
            interrupted: AtomicBool::new(false),
            continues: self.continues_work(),
        }))
    }
}

/// How a launch loads the hooks of the work plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkIntegration {
    /// `claude --plugin-dir <plugin>` loads `hooks/hooks.json`.
    ClaudePlugin,
    /// `pi -e <plugin>/pi/horizon-work.ts` loads the extension.
    PiExtension,
    /// Codex runs the Horizon groups of its user hooks file, which Horizon
    /// writes and trusts while it runs. The launch only adds the panel
    /// environment.
    CodexUserHooks,
    /// Agy runs the `horizon` hooks of its user hooks file, which Horizon
    /// writes while it runs. The launch only adds the panel environment.
    AgyUserHooks,
}

impl WorkIntegration {
    fn of(kind: PanelKind) -> Option<Self> {
        match kind {
            PanelKind::Claude => Some(Self::ClaudePlugin),
            PanelKind::Pi => Some(Self::PiExtension),
            PanelKind::Codex => Some(Self::CodexUserHooks),
            PanelKind::Agy => Some(Self::AgyUserHooks),
            _ => None,
        }
    }

    const fn required_file(self) -> &'static str {
        match self {
            // The work plugin of this host exists only when the agent
            // integrations are on, which is also when Horizon writes the Codex
            // and Agy hooks.
            Self::ClaudePlugin | Self::CodexUserHooks | Self::AgyUserHooks => "hooks/hooks.json",
            Self::PiExtension => PI_EXTENSION_FILE,
        }
    }

    const fn kind_value(self) -> &'static str {
        match self {
            Self::ClaudePlugin => "claude",
            Self::PiExtension => "pi",
            Self::CodexUserHooks => "codex",
            Self::AgyUserHooks => "agy",
        }
    }

    /// Adds the plugin to the shell command line of the launch. The Pi
    /// extension goes directly after the program, also after the `exec
    /// '<path>'` form of an owned command, so that it comes before the first
    /// message that the panel can pass as the last argument.
    fn add_to(self, command: &mut String, plugin: &str) {
        match self {
            Self::ClaudePlugin => {
                command.push_str(" --plugin-dir ");
                command.push_str(&quote_argument(plugin));
            }
            Self::PiExtension => {
                let extension = Path::new(plugin).join(PI_EXTENSION_FILE);
                let flag = format!(" -e {}", quote_argument(&extension.to_string_lossy()));
                command.insert_str(program_word_end(command), &flag);
            }
            Self::CodexUserHooks | Self::AgyUserHooks => {}
        }
    }
}

/// The byte index after the program word of a shell command line: a plain
/// word, or the single-quoted path that `quote_argument` writes after `exec `.
fn program_word_end(command: &str) -> usize {
    let start = if command.starts_with("exec '") {
        "exec ".len()
    } else {
        0
    };
    let rest = &command[start..];
    if !rest.starts_with('\'') {
        return rest.find(' ').map_or(command.len(), |end| start + end);
    }
    let mut search = 1;
    while let Some(close) = rest[search..].find('\'').map(|offset| search + offset) {
        if rest[close..].starts_with("'\\''") {
            search = close + "'\\''".len();
        } else {
            return start + close + 1;
        }
    }
    command.len()
}

impl WorkOwner {
    #[cfg(test)]
    pub(crate) fn for_test(store: WorkStore, panel: &str, token: &str) -> Arc<Self> {
        Arc::new(Self {
            store,
            panel: panel.to_owned(),
            token: token.to_owned(),
            interrupted: AtomicBool::new(false),
            continues: false,
        })
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    pub(crate) fn observed_session(&self) -> Option<(String, i64)> {
        let record = self.store.read_report(&self.panel).ok()??;
        (record.owner_token == self.token && record.ledger.heard_an_event() && !record.ledger.session_id.is_empty())
            .then_some((record.ledger.session_id, record.ledger.updated_at_millis))
    }

    pub(crate) fn continues_work(&self) -> bool {
        self.continues
    }

    pub(crate) fn note_input(&self, bytes: &[u8]) {
        // Veto the entire launch after user cancellation. Even a later turn
        // does not clear this until a new launch: transcript writes can lag input.
        if cancellation_input(bytes) {
            self.interrupted.store(true, Ordering::Release);
        }
    }

    pub(crate) fn prepare_suspend(&self) -> bool {
        if !self.continues || self.interrupted.load(Ordering::Acquire) {
            return false;
        }
        self.save_suspend().is_some()
    }

    fn save_suspend(&self) -> Option<()> {
        let record = self.store.read(&self.panel).ok()??;
        if record.owner_token != self.token
            || record.kind != PanelKind::Claude
            || record.ledger.state != TurnState::Working
        {
            return None;
        }
        let before = TranscriptSnapshot::read(&record.transcript_path, record.kind).ok()?;
        if before.state != TurnState::Working {
            return None;
        }
        let fingerprint = super::repository::fingerprint(&record.cwd);
        if self.interrupted.load(Ordering::Acquire) {
            return None;
        }
        self.store
            .save_handoff(
                &self.token,
                SuspendRecord {
                    kind: record.kind,
                    panel_local_id: self.panel.clone(),
                    session_id: record.ledger.session_id,
                    prompt_id: record.ledger.prompt_id?,
                    generation: record.ledger.generation,
                    suspended_at_millis: current_unix_millis(),
                    cwd: record.cwd.to_str()?.to_owned(),
                    repo_fingerprint: fingerprint,
                    before_cancel: Some(before),
                    final_transcript: None,
                    cancelled_by_horizon: true,
                },
            )
            .ok()
    }

    pub(crate) fn finish_suspend(&self) {
        if self.interrupted.load(Ordering::Acquire) {
            let _ = self.store.invalidate(&self.panel, &self.token);
            return;
        }
        let result = (|| {
            let record = self
                .store
                .read(&self.panel)?
                .ok_or_else(|| std::io::Error::other("missing record"))?;
            let snapshot = TranscriptSnapshot::read(&record.transcript_path, record.kind)?;
            self.store.finish_handoff(&self.panel, &self.token, snapshot)
        })();
        if self.interrupted.load(Ordering::Acquire) {
            let _ = self.store.invalidate(&self.panel, &self.token);
        }
        if result.is_err() {
            tracing::debug!("work shutdown evidence incomplete; automatic continuation remains disabled");
        }
    }
}

fn cancellation_input(bytes: &[u8]) -> bool {
    if bytes.contains(&3) || bytes.last() == Some(&27) {
        return true;
    }
    let Some(encoded) = bytes.strip_prefix(b"\x1b[").and_then(|value| value.strip_suffix(b"u")) else {
        return false;
    };
    let Ok(encoded) = std::str::from_utf8(encoded) else {
        return false;
    };
    let mut fields = encoded.split(';');
    let key = fields.next().unwrap_or_default().split(':').next().unwrap_or_default();
    if key == "27" {
        return true;
    }
    let modifiers = fields
        .next()
        .unwrap_or("1")
        .split(':')
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(1);
    matches!(key, "99" | "67") && modifiers.saturating_sub(1) & 4 != 0
}

pub(super) fn quote_argument(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_interrupt_remains_a_veto_despite_later_typed_input() {
        let directory = tempfile::tempdir().expect("fixture");
        let owner = WorkOwner {
            store: WorkStore::new(directory.path()),
            panel: "panel".into(),
            token: "owner".into(),
            interrupted: AtomicBool::new(false),
            continues: true,
        };
        owner.note_input(b"ordinary input");
        assert!(!owner.interrupted.load(Ordering::Acquire));
        owner.note_input(b"\x1b");
        owner.note_input(b"later prompt\r");
        assert!(owner.interrupted.load(Ordering::Acquire));
        assert!(!owner.prepare_suspend());
    }

    #[test]
    fn navigation_and_paste_do_not_count_as_user_interrupts() {
        for input in [b"\x1b[A".as_slice(), b"\x1b[200~text\x1b[201~", b"\x1b[99u"] {
            assert!(!cancellation_input(input));
        }
        for input in [b"\x1b".as_slice(), b"\x03", b"\x1b[27u", b"\x1b[99;5u", b"\x1b[99;5:1u"] {
            assert!(cancellation_input(input));
        }
    }

    #[test]
    fn suspend_records_the_working_tail_before_cancel_and_seals_only_after_end() {
        let directory = tempfile::tempdir().expect("fixture");
        let path = directory.path().join("transcript.jsonl");
        std::fs::write(&path, "{\"type\":\"user\",\"message\":{\"content\":\"work\"}}\n").expect("transcript");
        let store = WorkStore::new(directory.path());
        store
            .register_owner("panel", PanelKind::Claude, "owner", Some("session"), directory.path())
            .expect("owner");
        let mut input: super::super::HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session", "prompt_id": "prompt", "hook_event_name": "UserPromptSubmit",
            "cwd": directory.path(), "transcript_path": path
        }))
        .expect("input");
        store
            .apply_hook("panel", PanelKind::Claude, "owner", &input, current_unix_millis())
            .expect("working");
        let owner = WorkOwner {
            store: store.clone(),
            panel: "panel".into(),
            token: "owner".into(),
            interrupted: AtomicBool::new(false),
            continues: true,
        };
        assert!(owner.prepare_suspend());
        let before = store
            .read("panel")
            .expect("read")
            .expect("record")
            .handoff
            .expect("handoff");
        assert_eq!(before.before_cancel.expect("before").state, TurnState::Working);
        assert!(before.final_transcript.is_none());
        owner.finish_suspend();
        assert!(
            store
                .read("panel")
                .expect("read")
                .expect("record")
                .handoff
                .expect("handoff")
                .final_transcript
                .is_none()
        );
        input.event.hook_event_name = "SessionEnd".into();
        input.event.reason = Some("other".into());
        store
            .apply_hook("panel", PanelKind::Claude, "owner", &input, current_unix_millis())
            .expect("end");
        owner.finish_suspend();
        assert!(
            store
                .read("panel")
                .expect("read")
                .expect("record")
                .handoff
                .expect("handoff")
                .final_transcript
                .is_some()
        );
        owner.note_input(b"\x03");
        owner.finish_suspend();
        assert!(store.read("panel").is_err());
    }

    #[test]
    fn observed_claude_launch_without_continuation_policy_prepares_no_handoff() {
        let directory = tempfile::tempdir().expect("fixture");
        let policy = ResumePolicy::default();
        let launch = WorkLaunch {
            panel: "panel",
            kind: PanelKind::Claude,
            policy: &policy,
            cwd: Some(directory.path()),
            session_id: Some("session"),
            default_command: false,
        };
        assert!(launch.is_observed());
        assert!(!launch.continues_work());
        let owner = WorkOwner {
            store: WorkStore::new(directory.path()),
            panel: "panel".into(),
            token: "owner".into(),
            interrupted: AtomicBool::new(false),
            continues: false,
        };
        assert!(!owner.continues_work());
        assert!(!owner.prepare_suspend());
    }

    #[test]
    fn pi_launch_with_its_own_command_loads_the_extension_before_the_message() {
        let policy = ResumePolicy::default();
        let launch = |default_command| WorkLaunch {
            panel: "panel",
            kind: PanelKind::Pi,
            policy: &policy,
            cwd: None,
            session_id: None,
            default_command,
        };
        assert_eq!(launch(true).is_observed(), cfg!(unix));
        assert!(!launch(false).is_observed(), "a custom command may not take -e");
        assert!(!launch(true).continues_work());

        let integration = WorkIntegration::of(PanelKind::Pi).expect("pi");
        assert_eq!(integration.kind_value(), "pi");
        let mut command = "pi --session abc 'fix the bug'".to_owned();
        integration.add_to(&mut command, "/home/a b/plugin");
        assert_eq!(
            command,
            "pi -e '/home/a b/plugin/pi/horizon-work.ts' --session abc 'fix the bug'"
        );
        let mut bare = "pi".to_owned();
        integration.add_to(&mut bare, "/p");
        assert_eq!(bare, "pi -e '/p/pi/horizon-work.ts'");
        let mut owned = format!("exec {} --session abc", quote_argument("/opt/my pi's/pi"));
        integration.add_to(&mut owned, "/p");
        assert_eq!(
            owned,
            "exec '/opt/my pi'\\''s/pi' -e '/p/pi/horizon-work.ts' --session abc"
        );
        let mut owned_bare = "exec '/bin/pi'".to_owned();
        integration.add_to(&mut owned_bare, "/p");
        assert_eq!(owned_bare, "exec '/bin/pi' -e '/p/pi/horizon-work.ts'");

        let mut claude = "claude".to_owned();
        WorkIntegration::of(PanelKind::Claude)
            .expect("claude")
            .add_to(&mut claude, "/p");
        assert_eq!(claude, "claude --plugin-dir '/p'");
        assert_eq!(WorkIntegration::of(PanelKind::Grok), None);
    }

    #[test]
    fn codex_launch_reports_through_its_user_hooks_without_changing_the_command() {
        let policy = ResumePolicy::default();
        for default_command in [true, false] {
            let launch = WorkLaunch {
                panel: "panel",
                kind: PanelKind::Codex,
                policy: &policy,
                cwd: None,
                session_id: None,
                default_command,
            };
            assert_eq!(launch.is_observed(), cfg!(unix));
            assert!(!launch.continues_work());
        }
        let integration = WorkIntegration::of(PanelKind::Codex).expect("codex");
        assert_eq!(integration.kind_value(), "codex");
        assert_eq!(integration.required_file(), "hooks/hooks.json");
        let mut command = "codex resume 019a".to_owned();
        integration.add_to(&mut command, "/p");
        assert_eq!(command, "codex resume 019a");
    }

    #[test]
    fn agy_launch_reports_through_its_user_hooks_without_changing_the_command() {
        let policy = ResumePolicy::default();
        for default_command in [true, false] {
            let launch = WorkLaunch {
                panel: "panel",
                kind: PanelKind::Agy,
                policy: &policy,
                cwd: None,
                session_id: None,
                default_command,
            };
            assert_eq!(launch.is_observed(), cfg!(unix));
            assert!(!launch.continues_work());
        }
        let integration = WorkIntegration::of(PanelKind::Agy).expect("agy");
        assert_eq!(integration.kind_value(), "agy");
        assert_eq!(integration.required_file(), "hooks/hooks.json");
        let mut command = "agy --resume conv-1".to_owned();
        integration.add_to(&mut command, "/p");
        assert_eq!(command, "agy --resume conv-1");
    }

    #[test]
    fn plugin_path_is_always_shell_quoted() {
        assert_eq!(quote_argument("a;'b"), "'a;'\\''b'");
    }

    fn init_git_repo_on_branch(repo_dir: &Path, branch: &str) -> (git2::Repository, git2::Oid) {
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head(branch);
        let repo = git2::Repository::init_opts(repo_dir, &init_opts).expect("git init");
        std::fs::write(repo_dir.join("a"), "1\n").expect("write");
        let oid = {
            let mut idx = repo.index().expect("idx");
            idx.add_path(Path::new("a")).expect("add");
            idx.write().expect("write");
            let tree = repo.find_tree(idx.write_tree().expect("tree")).expect("tree");
            let sig = git2::Signature::now("Test", "t@example.invalid").expect("sig");
            repo.commit(Some("HEAD"), &sig, &sig, "c1", &tree, &[]).expect("commit")
        };
        (repo, oid)
    }

    fn seed_store_fixtures(home: &Path, claude_sid: &str, codex_sid: &str, pi_sid: &str) {
        let write = |rel: &str, body: &str| {
            let full = home.join(rel);
            std::fs::create_dir_all(full.parent().expect("parent")).expect("dir");
            std::fs::write(full, body).expect("write");
        };
        write(
            &format!(".claude/projects/-repo/{claude_sid}.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"00000000-0000-4000-8000-000000000201\",\"gitBranch\":\"feat/pr-142\"}\n{\"type\":\"pr-link\",\"prNumber\":142}\n",
        );
        write(
            ".codex/rollout.jsonl",
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"00000000-0000-4000-8000-000000000202\",\"git\":{\"branch\":\"fix/runner-timeout\",\"prUrl\":\"https://github.com/peters/horizon/pull/155\"}}}\n",
        );
        let rollout = home.join(".codex/rollout.jsonl");
        let conn = rusqlite::Connection::open(home.join(".codex/state_5.sqlite")).expect("sqlite");
        conn.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, source TEXT NOT NULL, title TEXT NOT NULL, cwd TEXT NOT NULL, updated_at INTEGER NOT NULL, archived INTEGER NOT NULL DEFAULT 0);").expect("schema");
        conn.execute(
            "INSERT INTO threads VALUES (?1, ?2, 'cli', 'Matrix timeout', '/tmp/lc', 100, 0)",
            rusqlite::params![codex_sid, rollout.display().to_string()],
        )
        .expect("insert");
        write(
            ".pi/agent/sessions/proj/2026_conv.jsonl",
            &format!("{{\"type\":\"session\",\"id\":\"{pi_sid}\",\"gitBranch\":\"refactor/dock\",\"prNumber\":88}}\n"),
        );
    }

    #[test]
    fn session_facts_cache_resolves_claude_codex_pi_and_live_git_branches() {
        let dir = tempfile::tempdir().expect("fixture");
        let home = dir.path().join("home");
        let store = WorkStore::new(&dir.path().join(".horizon"));

        let repo_dir = dir.path().join("repo");
        let (repo, oid) = init_git_repo_on_branch(&repo_dir, "feat/pr-142");
        let commit = repo.find_commit(oid).expect("commit");

        let (claude_sid, codex_sid, pi_sid) = (
            "00000000-0000-4000-8000-000000000201",
            "00000000-0000-4000-8000-000000000202",
            "00000000-0000-4000-8000-000000000203",
        );
        seed_store_fixtures(&home, claude_sid, codex_sid, pi_sid);

        let mk_target = |id: &str, kind: PanelKind, cwd: Option<PathBuf>, sid: &str| WatchedPanelGitTarget {
            local_id: id.into(),
            kind,
            cwd,
            session_id: Some(sid.into()),
            work_owner_token: None,
        };
        let mk_facts = |branch: &str, pr: Option<&str>| ThreadGitFacts {
            branch: Some(branch.into()),
            pull_request: pr.map(str::to_owned),
            model_in_use: None,
        };
        let targets = vec![
            mk_target("p-claude", PanelKind::Claude, Some(repo_dir.clone()), claude_sid),
            mk_target("p-codex", PanelKind::Codex, None, codex_sid),
            mk_target("p-pi", PanelKind::Pi, None, pi_sid),
        ];

        let mut cache = SessionFactsCache::default();
        let empty_poll = WatchedAgentPoll::default();
        let first = cache.resolve(&store, Some(&home), &targets, &empty_poll);
        assert_eq!(first.get("p-claude"), Some(&mk_facts("feat/pr-142", Some("PR #142"))));
        assert_eq!(
            first.get("p-codex"),
            Some(&mk_facts("fix/runner-timeout", Some("PR #155")))
        );
        assert_eq!(first.get("p-pi"), Some(&mk_facts("refactor/dock", Some("PR #88"))));

        repo.branch("main", &commit, false).expect("main branch");
        repo.set_head("refs/heads/main").expect("checkout main");
        {
            use std::io::Write as _;
            let mut rollout_file = std::fs::OpenOptions::new()
                .append(true)
                .open(home.join(".codex/rollout.jsonl"))
                .expect("open rollout");
            writeln!(rollout_file, "{{\"type\":\"pr-link\",\"prNumber\":160}}").expect("append rollout");
        }
        let after_checkout = cache.resolve(&store, Some(&home), &targets, &empty_poll);
        assert_eq!(after_checkout.get("p-claude"), Some(&mk_facts("main", None)));
        assert_eq!(
            after_checkout.get("p-codex"),
            Some(&mk_facts("fix/runner-timeout", Some("PR #160")))
        );

        repo.set_head("refs/heads/feat/pr-142").expect("checkout feat");
        let claude_tx = home.join(format!(".claude/projects/-repo/{claude_sid}.jsonl"));
        let mut appended = std::fs::read_to_string(&claude_tx).expect("read claude tx");
        let filler = "x".repeat(1024);
        for seq in 0..96 {
            let _ = std::fmt::Write::write_fmt(
                &mut appended,
                format_args!("{{\"type\":\"tool_result\",\"seq\":{seq},\"out\":\"{filler}\"}}\n"),
            );
        }
        std::fs::write(&claude_tx, &appended).expect("append >64 KiB");
        assert!(appended.len() > 96 * 1024);
        let expected_pr = mk_facts("feat/pr-142", Some("PR #142"));
        assert_eq!(
            cache
                .resolve(&store, Some(&home), &targets, &empty_poll)
                .get("p-claude"),
            Some(&expected_pr)
        );
        assert_eq!(
            SessionFactsCache::default()
                .resolve(&store, Some(&home), &targets, &empty_poll)
                .get("p-claude"),
            Some(&expected_pr)
        );
    }

    #[test]
    fn poll_watched_skips_registry_when_external_watch_is_off_and_caches_folder_branches() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let sessions = home.join(".claude/sessions");
        std::fs::create_dir_all(&sessions).expect("sessions");
        let store = WorkStore::new(&temp.path().join(".horizon"));

        let my_pid = std::process::id();
        let now_ms = current_unix_millis();
        std::fs::write(
            sessions.join(format!("{my_pid}.json")),
            serde_json::json!({
                "pid": my_pid,
                "sessionId": "00000000-0000-4000-8000-000000000777",
                "cwd": temp.path().display().to_string(),
                "kind": "interactive",
                "name": "External runner",
                "status": "working",
                "startedAt": now_ms
            })
            .to_string(),
        )
        .expect("write registry");

        let mut cache = SessionFactsCache::default();
        let skipped = cache.poll_watched(&store, Some(&home), &[], false);
        assert_eq!(skipped.external_claude_sessions, &[]);
        assert!(skipped.foreign_claude_sessions.is_empty());

        let repo_a = PathBuf::from("/work/repo-a");
        let repo_b = PathBuf::from("/work/repo-b");
        let t0 = Instant::now();
        let mut calls = 0usize;
        let first = cache.cached_folder_branch_with(&repo_a, t0, |_| {
            calls += 1;
            Some("feat/one".into())
        });
        let within_ttl = cache.cached_folder_branch_with(&repo_a, t0 + Duration::from_millis(500), |_| {
            calls += 1;
            Some("feat/two".into())
        });
        assert_eq!(
            (first.as_deref(), within_ttl.as_deref(), calls),
            (Some("feat/one"), Some("feat/one"), 1)
        );

        let other_cwd = cache.cached_folder_branch_with(&repo_b, t0 + Duration::from_millis(600), |_| {
            calls += 1;
            Some("main".into())
        });
        let after_ttl = cache.cached_folder_branch_with(&repo_a, t0 + FOLDER_BRANCH_CACHE_TTL, |_| {
            calls += 1;
            Some("feat/two".into())
        });
        assert_eq!(
            (other_cwd.as_deref(), after_ttl.as_deref(), calls),
            (Some("main"), Some("feat/two"), 3)
        );
    }
}
