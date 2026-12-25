use std::cell::Cell;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::PanelKind;
use crate::horizon_home::HorizonHome;
use crate::panel::current_unix_millis;
use crate::restart_drain::WAKE_PROMPT;

use super::{
    AskReason, RestartDecision, RestartEvidence, StoredWork, TranscriptSnapshot, TurnState, WorkLaunch, WorkStore,
};

pub(crate) fn configured_resume_limit() -> usize {
    match std::env::var("HORIZON_WORK_RESUME_LIMIT") {
        Ok(value) => parse_resume_limit(&value),
        Err(std::env::VarError::NotPresent) => 3,
        Err(std::env::VarError::NotUnicode(_)) => 0,
    }
}

fn parse_resume_limit(value: &str) -> usize {
    value.parse::<usize>().ok().filter(|limit| *limit <= 32).unwrap_or(0)
}

thread_local! {
    static REMAINING: Cell<usize> = const { Cell::new(0) };
}

/// The budget is scoped to one synchronous board restore, including error paths.
/// Ordinary panel restarts never inherit permission for unattended work.
pub(crate) struct RestoreBudget(usize);

impl RestoreBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self(REMAINING.replace(limit))
    }

    /// Runs `work` with this thread's restore budget seeded from `shared`, then
    /// subtracts any consumed resumes from `shared` before restoring the
    /// thread-local budget. Used when restored panels start on a worker thread.
    pub(crate) fn with_shared<T>(shared: Option<&Arc<AtomicUsize>>, work: impl FnOnce() -> T) -> T {
        let Some(shared) = shared else {
            return work();
        };
        let available = shared.load(Ordering::Acquire);
        let _guard = Self::new(available);
        let result = work();
        let consumed = available.saturating_sub(REMAINING.get());
        if consumed > 0 {
            let _ = shared.try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(consumed))
            });
        }
        result
    }
}

impl Drop for RestoreBudget {
    fn drop(&mut self) {
        REMAINING.set(self.0);
    }
}

#[derive(Default)]
pub(crate) struct WorkContinuation {
    pub(crate) requested_session: Option<String>,
    pub(crate) offered_session: Option<String>,
    pub(crate) owns_process: bool,
    reason: Option<AskReason>,
    touched: AtomicBool,
}

impl WorkContinuation {
    pub(crate) fn own_process(&mut self, args: &mut [String], owned: Option<&str>) {
        if cfg!(unix)
            && args.len() == 2
            && args[0] == "-ic"
            && let Some(owned) = owned
        {
            if !args[1].starts_with("exec ") {
                owned.clone_into(&mut args[1]);
            }
            self.owns_process = true;
        }
    }

    pub(crate) fn pending(&self) -> Option<AskReason> {
        (!self.touched.load(Ordering::Acquire)).then_some(self.reason).flatten()
    }

    pub(crate) fn note_input(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.touched.store(true, Ordering::Release);
        }
    }

    fn ask(reason: AskReason) -> Self {
        Self {
            reason: Some(reason),
            ..Self::default()
        }
    }
}

pub(crate) struct StartupPlan {
    pub(crate) owner: Option<std::sync::Arc<super::WorkOwner>>,
    pub(crate) state: WorkContinuation,
    seed: Option<String>,
    /// Seeds [`WAKE_PROMPT`] when no resume brief applies: the panel worked
    /// during the drain of a planned restart and its turn ended.
    wake: bool,
}

impl WorkLaunch<'_> {
    pub(crate) fn start(
        &self,
        program: &str,
        is_restore: bool,
        unambiguous: bool,
        args: &mut [String],
        env: &mut std::collections::HashMap<String, String>,
    ) -> StartupPlan {
        self.start_after_restart(program, is_restore, unambiguous, false, args, env)
    }

    /// [`Self::start`] for a panel that worked during the drain of a planned
    /// restart when `restart_wake` is set: a session whose turn ended, so that
    /// no resume brief or question applies, gets [`WAKE_PROMPT`] as its seed.
    pub(crate) fn start_after_restart(
        &self,
        program: &str,
        is_restore: bool,
        unambiguous: bool,
        restart_wake: bool,
        args: &mut [String],
        env: &mut std::collections::HashMap<String, String>,
    ) -> StartupPlan {
        let owned = unambiguous.then(|| self.owned_command(program, args, env)).flatten();
        let mut plan = StartupPlan::prepare(self, is_restore, unambiguous && owned.is_some());
        plan.wake =
            restart_wake && plan.seed.is_none() && plan.state.reason.is_none() && wakes_after_restart(self, is_restore);
        plan.owner = self.attach_for_launch(owned.as_deref(), is_restore, args, env);
        plan.state.own_process(args, owned.as_deref());
        if plan.owner.is_some() && self.kind == PanelKind::Codex {
            super::codex_session::name_session(program, args);
        }
        plan.seed_if_attached(plan.owner.is_some() && self.continues_work(), args);
        plan
    }

    /// A board restore and a manual restart share the one-time context hook.
    /// Only a board restore may also prepare an unattended continuation.
    pub(crate) fn attach_for_launch(
        &self,
        owned_command: Option<&str>,
        notify_on_resume: bool,
        args: &mut [String],
        env: &mut std::collections::HashMap<String, String>,
    ) -> Option<Arc<super::WorkOwner>> {
        let owner = self.attach(owned_command, args, env);
        mark_restored_session(self, notify_on_resume, owner.is_some(), env);
        owner
    }
}

impl StartupPlan {
    pub(crate) fn prepare(launch: &WorkLaunch<'_>, is_restore: bool, unambiguous: bool) -> Self {
        let (decision, seed) = if is_restore && launch.policy.enabled && launch.default_command {
            if unambiguous {
                inspect(launch).unwrap_or((RestartDecision::Ask(AskReason::MissingEvidence), None))
            } else {
                (RestartDecision::Ask(AskReason::MissingEvidence), None)
            }
        } else {
            (RestartDecision::NotResumable, None)
        };
        let mut state = match decision {
            RestartDecision::Ask(reason) => WorkContinuation::ask(reason),
            _ => WorkContinuation::default(),
        };
        state.offered_session = launch.session_id.map(str::to_owned);
        Self {
            owner: None,
            state,
            seed,
            wake: false,
        }
    }

    pub(crate) fn seed_if_attached(&mut self, attached: bool, args: &mut [String]) {
        if let Some(seed) = self.seed.take() {
            if attached && append_seed(PanelKind::Claude, args, &seed) {
                REMAINING.set(REMAINING.get().saturating_sub(1));
            } else {
                self.state.reason = Some(AskReason::MissingEvidence);
            }
        } else if std::mem::take(&mut self.wake)
            && attached
            && REMAINING.get() > 0
            && append_seed(PanelKind::Claude, args, WAKE_PROMPT)
        {
            REMAINING.set(REMAINING.get().saturating_sub(1));
        }
    }
}

/// Whether the start of a panel of the wake list may seed [`WAKE_PROMPT`]: a
/// restored Claude session, under the same opt-in, platform and command rules
/// as a resume brief.
fn wakes_after_restart(launch: &WorkLaunch<'_>, is_restore: bool) -> bool {
    is_restore && launch.session_id.is_some() && launch.continues_work()
}

/// Marks a restored Claude Code or Codex launch with the session ID that it
/// resumes so its `SessionStart` hook can add
/// [`crate::restart_drain::RESTART_CONTEXT`] one time without depending on the
/// work-continuation opt-in.
fn mark_restored_session(
    launch: &WorkLaunch<'_>,
    notify_on_resume: bool,
    attached: bool,
    env: &mut std::collections::HashMap<String, String>,
) {
    if attached
        && notify_on_resume
        && matches!(launch.kind, PanelKind::Claude | PanelKind::Codex)
        && let Some(session_id) = launch.session_id.filter(|id| !id.is_empty())
    {
        env.insert(super::WORK_RESTORED_SESSION_ENV.to_owned(), session_id.to_owned());
    }
}

fn inspect(launch: &WorkLaunch<'_>) -> Option<(RestartDecision, Option<String>)> {
    if !launch.kind.is_agent() {
        return Some((RestartDecision::NotResumable, None));
    }
    if launch.kind != PanelKind::Claude {
        return Some((RestartDecision::Ask(AskReason::MissingEvidence), None));
    }
    let session = launch.session_id?;
    let home = std::env::var_os("HOME")?;
    inspect_at(
        launch,
        session,
        Path::new(&home),
        &WorkStore::new(HorizonHome::resolve().root()),
    )
}

fn inspect_at(
    launch: &WorkLaunch<'_>,
    session: &str,
    home: &Path,
    store: &WorkStore,
) -> Option<(RestartDecision, Option<String>)> {
    let live = super::discovery::session_presence(home, session).ok();
    if live == Some(super::discovery::Presence::Live) {
        return Some((RestartDecision::NotResumable, None));
    }
    let cwd = launch
        .cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())?
        .canonicalize()
        .ok()?;
    let record = store.read(launch.panel).ok()?;
    if record
        .as_ref()
        .is_some_and(|r| r.kind != launch.kind || r.ledger.session_id != session)
    {
        return Some((RestartDecision::NotResumable, None));
    }
    let transcript_path = record
        .as_ref()
        .filter(|r| r.transcript_path.is_file())
        .map(|r| r.transcript_path.clone())
        .or_else(|| super::discovery::transcript(home, session))?;
    let transcript = TranscriptSnapshot::read(&transcript_path, launch.kind).ok()?;
    // Consumption prevents replaying the recorded turn, but a changed unfinished
    // transcript can still need manual review on this and subsequent restarts.
    let waiting_for_user = transcript.state == TurnState::Blocked
        || (transcript.state == TurnState::Working
            && record
                .as_ref()
                .is_some_and(|record| record.ledger.state == TurnState::Blocked));
    let changed_handoff_work = record.as_ref().is_some_and(|record| {
        matches!(transcript.state, TurnState::Working | TurnState::Blocked)
            && record
                .handoff
                .as_ref()
                .and_then(|handoff| handoff.final_transcript.as_ref())
                .is_some_and(|saved| saved != &transcript)
    });
    if !changed_handoff_work && record.as_ref().is_some_and(|record| record.consumed) {
        return Some((RestartDecision::NotResumable, None));
    }
    let fingerprint = super::repository::fingerprint(&cwd);
    let now = current_unix_millis();
    let evidence = RestartEvidence {
        kind: launch.kind,
        panel_local_id: launch.panel,
        session_id: session,
        cwd: cwd.to_str()?,
        policy: launch.policy,
        handoff: record
            .as_ref()
            .filter(|_| !waiting_for_user && !changed_handoff_work)
            .and_then(|r| r.handoff.as_ref()),
        ledger: record.as_ref().map(|r| &r.ledger),
        transcript: Some(&transcript),
        repo_fingerprint: fingerprint.as_deref(),
        session_live_elsewhere: false,
        // An unreadable registry cannot prove that an unfinished session exited
        // cleanly. Keep it on the manual path through the same policy vetoes.
        stale_live_session: changed_handoff_work || live != Some(super::discovery::Presence::Absent),
        now_millis: now,
    };
    let mut decision = evidence.classify(REMAINING.get());
    if (decision == RestartDecision::Resume && (!cfg!(target_os = "linux") || live.is_none()))
        || (decision == RestartDecision::Ask(AskReason::UncleanShutdown) && (live.is_none() || changed_handoff_work))
    {
        decision = RestartDecision::Ask(AskReason::MissingEvidence);
    }
    let seed = if decision == RestartDecision::Resume {
        let record = record.as_ref()?;
        // Re-read the live registry after repository inspection and claim the
        // exact persisted turn before any provider can submit its seeded prompt.
        if super::discovery::session_presence(home, session).ok()? == super::discovery::Presence::Live {
            return Some((RestartDecision::NotResumable, None));
        }
        if !store.claim_handoff(record).ok()? {
            return None;
        }
        Some(resume_brief(record, now))
    } else {
        None
    };
    Some((decision, seed))
}

/// A factual brief deliberately makes no claims about tool side effects or
/// surviving background processes. It never grants additional permissions.
#[must_use]
pub fn resume_brief(record: &StoredWork, now: i64) -> String {
    let suspended = record
        .handoff
        .as_ref()
        .map_or_else(|| "unknown".into(), |r| r.suspended_at_millis.to_string());
    format!(
        "Horizon restored this conversation at Unix time {now} ms. Work was suspended at Unix time {suspended} ms. Re-read the latest user request and conversation before continuing. Re-verify the working tree, tool side effects, and any background processes; interrupted tools may have partially completed. Continue only the work already authorized by the user. Stop and ask if a permission or user decision is needed."
    )
}

pub(crate) fn append_seed(kind: PanelKind, args: &mut [String], brief: &str) -> bool {
    if !matches!(
        kind,
        PanelKind::Claude | PanelKind::Codex | PanelKind::Pi | PanelKind::Grok | PanelKind::OpenCode | PanelKind::Agy
    ) {
        return false;
    }
    if args.len() != 2 || args[0] != "-ic" {
        return false;
    }
    args[1].push_str(if kind == PanelKind::OpenCode {
        " --prompt "
    } else if kind == PanelKind::Agy {
        " --prompt-interactive "
    } else {
        " "
    });
    let _ = write!(args[1], "'{}'", brief.replace('\'', "'\\''"));
    true
}

#[cfg(test)]
mod tests;
