use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::horizon_home::HorizonHome;
use crate::panel::current_unix_millis;
use crate::runtime_state::LiveClaudePanelProbe;
use crate::{PanelId, PanelKind};

use super::{
    ResumePolicy, SuspendRecord, TranscriptSnapshot, TurnLedger, TurnState, WORK_EXECUTABLE_ENV, WORK_KIND_ENV,
    WORK_OWNER_ENV, WORK_PANEL_ENV, WORK_ROOT_ENV, WorkStore,
};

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

/// Combined result of one off-UI-thread `WorkStore` and live-PID registry poll.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchedAgentPoll {
    pub entries: Vec<(PanelId, String, Option<TurnLedger>)>,
    pub raw_records: Vec<(String, Option<(String, TurnLedger)>)>,
    pub sessions: Vec<ReconciledPanelSession>,
    pub foreign_claude_sessions: HashSet<String>,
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
    let now_millis = current_unix_millis();
    let claude_probes: Vec<LiveClaudePanelProbe> =
        panels.iter().filter_map(|panel| panel.claude_probe.clone()).collect();
    let live_snapshot = match user_home.filter(|_| !claude_probes.is_empty()) {
        Some(home) => crate::runtime_state::snapshot_live_claude_sessions_in(home, &claude_probes),
        None => crate::runtime_state::LiveClaudeRegistrySnapshot::default(),
    };
    let live_by_local_id: HashMap<String, String> = live_snapshot.panel_sessions.into_iter().collect();
    let all_panel_live_ids: HashSet<&str> = live_by_local_id.values().map(String::as_str).collect();

    let mut entries = Vec::with_capacity(panels.len());
    let mut raw_records = Vec::with_capacity(panels.len());
    let mut sessions = Vec::new();
    for panel in panels {
        let live_sid = live_by_local_id
            .get(&panel.local_id)
            .filter(|sid| !live_snapshot.foreign_session_ids.contains(*sid));
        if let (Some(live_sid), Some(owner_token)) = (live_sid, panel.work_owner_token.as_deref()) {
            let _ = store.reconcile_live_session(&panel.local_id, panel.kind, owner_token, live_sid, now_millis);
        }

        let record = store
            .read_report(&panel.local_id)
            .ok()
            .flatten()
            .map(|record| (record.owner_token, record.ledger));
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

    WatchedAgentPoll {
        entries,
        raw_records,
        sessions,
        foreign_claude_sessions: live_snapshot.foreign_session_ids,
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
    pub(crate) fn is_observed(&self) -> bool {
        cfg!(unix) && self.kind == PanelKind::Claude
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
        if !plugin.join("hooks/hooks.json").is_file() {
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
        args[1].push_str(" --plugin-dir ");
        args[1].push_str(&quote_argument(plugin));
        for (key, value) in [
            (WORK_ROOT_ENV, root),
            (WORK_PANEL_ENV, self.panel),
            (WORK_OWNER_ENV, &token),
            (WORK_KIND_ENV, "claude"),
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

    pub(crate) fn user_home(&self) -> Option<std::path::PathBuf> {
        self.store.horizon_root().and_then(user_home_for_horizon_root)
    }

    pub(crate) fn observed_session(&self) -> Option<(String, i64)> {
        let record = self.store.read_report(&self.panel).ok()??;
        (record.owner_token == self.token && record.ledger.heard_an_event() && !record.ledger.session_id.is_empty())
            .then_some((record.ledger.session_id, record.ledger.updated_at_millis))
    }

    pub(crate) fn reconcile_live_session(
        &self,
        kind: PanelKind,
        session_id: &str,
        now_millis: i64,
    ) -> std::io::Result<bool> {
        self.store
            .reconcile_live_session(&self.panel, kind, &self.token, session_id, now_millis)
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
    fn plugin_path_is_always_shell_quoted() {
        assert_eq!(quote_argument("a;'b"), "'a;'\\''b'");
    }
}
