use std::fmt;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use horizon_core::PanelKind;
use horizon_core::agent_work::{
    ForeignSession, HookInput, SESSION_END_ARGUMENT, WORK_KIND_ENV, WORK_OWNER_ENV, WORK_PANEL_ENV,
    WORK_RESTORED_SESSION_ENV, WORK_ROOT_ENV, WORK_SESSION_ENV, WorkStore, codex_hook_is_from_its_panel,
    codex_permission_reviewed_by_agent, codex_session_is_interactive,
};
use horizon_core::message_pickup::{announce, pick_up, takes_messages_between_steps};
use horizon_core::restart_drain::{NoticeStore, RESTART_CONTEXT};

mod agy;
mod grok;
mod session_end;

#[derive(Debug)]
enum HookError {
    Save(io::Error),
    ForeignSession,
    Invalidation,
}

impl fmt::Display for HookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Save(error) => error.fmt(f),
            Self::ForeignSession => ForeignSession.fmt(f),
            Self::Invalidation => {
                f.write_str("agent work evidence could not be invalidated; continuation requires manual review")
            }
        }
    }
}

fn is_foreign_session(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData && matches!(error.get_ref(), Some(inner) if inner.is::<ForeignSession>())
}

/// Runs before tracing, plugin installation, or GUI startup. The command is
/// inert without the panel-specific environment set by an opted-in launch.
pub(crate) fn run_if_requested() -> bool {
    if std::env::args().nth(1).as_deref() != Some("--agent-work-hook") {
        return false;
    }
    let Some(context) = HookContext::from_environment() else {
        return true;
    };
    let session = std::env::var_os(WORK_SESSION_ENV).map(|session| session.to_string_lossy().into_owned());
    if context.kind == PanelKind::Codex && !codex_hook_is_from_its_panel(session.as_deref()) {
        // Codex can run this hook for another panel, and must not see an error.
        eprintln!("agent work hook dropped an event: its Codex process is not in the terminal session of the panel");
        return true;
    }
    if std::env::args().nth(2).as_deref() == Some(SESSION_END_ARGUMENT)
        && let Some(status) = session_end::run(&context)
    {
        if status != 0 {
            std::process::exit(status);
        }
        return true;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let HookAnswer {
        terminal_sequence,
        moment,
        result,
    } = context.answer(io::stdin().lock(), now);
    if let Some(sequence) = terminal_sequence {
        // Claude Code reads the answer only from a hook that succeeds, and the panel needs it also when the ledger
        // could not take the event. The ledger keeps its own veto of such an event.
        if matches!(result, Err(HookError::Save(_) | HookError::Invalidation)) {
            eprintln!("agent work hook could not save evidence of a clear");
        }
        print_terminal_sequence(&sequence);
        return true;
    }
    if moment == Moment::TurnBegins {
        announce(&context.root, &context.panel, &context.owner, context.kind);
    }
    let between_steps = moment == Moment::BetweenSteps;
    if context.kind == PanelKind::Agy {
        // Agy reads a JSON object from every hook, also when nothing changes.
        let notice = result.as_ref().ok().and_then(Option::as_ref);
        let message = between_steps.then(|| context.pick_up_messages()).flatten();
        println!(
            "{}",
            agy::output(notice.map(|output| output.context.as_str()), message.as_deref())
        );
    } else if between_steps {
        // Horizon types the messages while the agent waits for this hook, so they come before its next step.
        let _ = context.pick_up_messages();
    }
    match result {
        Ok(Some(_)) if context.kind == PanelKind::Agy => {}
        Ok(Some(output)) => {
            println!(
                "{}",
                serde_json::json!({"hookSpecificOutput": {"hookEventName": output.event, "additionalContext": output.context}})
            );
        }
        Ok(None) | Err(HookError::ForeignSession) => {}
        Err(HookError::Invalidation) => {
            eprintln!("agent work evidence could not be invalidated; continuation requires manual review");
            // Exit 2 can make a Stop hook continue the agent. Recorder errors
            // must report failure without changing provider turn behavior.
            std::process::exit(3);
        }
        Err(HookError::Save(error)) => {
            eprintln!("agent work hook could not save evidence ({:?})", error.kind());
            std::process::exit(1);
        }
    }
    true
}

/// Asks Claude Code to print `sequence` to its terminal.
fn print_terminal_sequence(sequence: &str) {
    println!("{}", serde_json::json!({"terminalSequence": sequence}));
}

/// Text that the hook adds to the context of the agent for one event.
#[derive(Debug, PartialEq, Eq)]
struct HookOutput {
    event: String,
    context: String,
}

/// Where the agent of the panel stands, as far as a message of its person is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moment {
    /// The agent got a prompt and takes its next messages between the steps.
    TurnBegins,
    /// The agent ended a step and can take a message now.
    BetweenSteps,
    /// A subagent, a stopped tool, or an agent that takes no message in the middle of a turn.
    Other,
}

/// What one run of the hook gives to its program.
struct HookAnswer {
    /// The bytes that Claude Code prints to its terminal.
    terminal_sequence: Option<String>,
    moment: Moment,
    result: Result<Option<HookOutput>, HookError>,
}

/// A hook input after the ledger took it.
enum Applied {
    Lifecycle(HookInput),
    Agy(agy::AgyCall),
    /// An event that does not change the turn of the panel, such as one of a Codex or Grok subagent.
    Ignored,
}

impl Applied {
    fn moment(&self) -> Moment {
        match self {
            Self::Lifecycle(input) => match input.event.hook_event_name.as_str() {
                "UserPromptSubmit" => Moment::TurnBegins,
                "PostToolUse" => Moment::BetweenSteps,
                "PostToolUseFailure" if input.event.is_interrupt != Some(true) => Moment::BetweenSteps,
                _ => Moment::Other,
            },
            Self::Agy(call) if call.event != agy::PRE_INVOCATION || call.foreign => Moment::Other,
            Self::Agy(call) if call.lifecycle.is_some() => Moment::TurnBegins,
            Self::Agy(_) => Moment::BetweenSteps,
            Self::Ignored => Moment::Other,
        }
    }
}

/// Whether a subagent sent this input. Claude Code and Codex name it, and its messages are not for it.
fn names_a_subagent(input: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(input)
        .is_ok_and(|input| input.get("agent_id").is_some_and(|agent| !agent.is_null()))
}

struct HookContext {
    root: PathBuf,
    store: WorkStore,
    panel: String,
    owner: String,
    kind: PanelKind,
    restored_session: Option<String>,
}

impl HookContext {
    fn from_environment() -> Option<Self> {
        let kind = match std::env::var(WORK_KIND_ENV).ok()?.as_str() {
            "claude" => PanelKind::Claude,
            "codex" => PanelKind::Codex,
            "pi" => PanelKind::Pi,
            "agy" => PanelKind::Agy,
            "grok" => PanelKind::Grok,
            _ => return None,
        };
        let root = PathBuf::from(std::env::var_os(WORK_ROOT_ENV)?);
        if !root.is_absolute() {
            return None;
        }
        let restored_session = std::env::var(WORK_RESTORED_SESSION_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        Some(Self {
            store: WorkStore::new(&root),
            root,
            panel: std::env::var(WORK_PANEL_ENV).ok()?,
            owner: std::env::var(WORK_OWNER_ENV).ok()?,
            kind,
            restored_session,
        })
    }

    fn fail(&self, error: io::Error) -> HookError {
        if self.store.invalidate(&self.panel, &self.owner).is_err() {
            HookError::Invalidation
        } else if is_foreign_session(&error) {
            HookError::ForeignSession
        } else {
            HookError::Save(error)
        }
    }

    fn answer(&self, input: impl Read, now: i64) -> HookAnswer {
        // The ledger knows of this hook before the hook waits for its input.
        let begun = self.store.begin_hook(&self.panel, &self.owner);
        let input = HookInput::read_bytes(self.kind, input);
        let terminal_sequence = input.as_ref().ok().and_then(|input| self.clear_sequence(input));
        let from_subagent = input.as_ref().is_ok_and(|input| names_a_subagent(input));
        let mut moment = Moment::Other;
        let result = self.record(begun, input, now, &mut moment);
        if from_subagent || !takes_messages_between_steps(self.kind) {
            moment = Moment::Other;
        }
        HookAnswer {
            terminal_sequence,
            moment,
            result,
        }
    }

    /// Lets Horizon give the waiting messages of the panel to the agent. Returns the text that only the hook can give.
    fn pick_up_messages(&self) -> Option<String> {
        pick_up(&self.root, &self.panel, &self.owner, self.kind)
    }

    /// The marker of a clear, which Claude Code prints before it erases the screen. Horizon then keeps the rows in view.
    fn clear_sequence(&self, input: &[u8]) -> Option<String> {
        if self.kind != PanelKind::Claude {
            return None;
        }
        let input: serde_json::Value = serde_json::from_slice(input).ok()?;
        if input["hook_event_name"] != "SessionEnd" || input["reason"] != "clear" {
            return None;
        }
        horizon_core::clear_marker(&self.owner)
    }

    fn record(
        &self,
        begun: io::Result<String>,
        input: io::Result<Vec<u8>>,
        now: i64,
        moment: &mut Moment,
    ) -> Result<Option<HookOutput>, HookError> {
        let token = begun.map_err(|error| self.fail(error))?;
        let applied = match input.and_then(|input| self.apply(&input, now)) {
            Ok(applied) => applied,
            Err(error) => {
                // Invalidate launch health before removing the in-flight marker so
                // concurrent readers never observe an unvetoed window.
                let failure = self.fail(error);
                let _ = self.store.finish_hook(&self.panel, &self.owner, &token);
                return Err(failure);
            }
        };
        self.store
            .finish_hook(&self.panel, &self.owner, &token)
            .map_err(|error| self.fail(error))?;
        *moment = applied.moment();
        let input = match applied {
            Applied::Lifecycle(input) => input,
            Applied::Agy(call) => return Ok(self.agy_notice(&call, now)),
            Applied::Ignored => return Ok(None),
        };
        let resume = self.resume_context(&input, now).map_err(|error| self.fail(error))?;
        let session_context = match (resume, self.restart_context(&input)) {
            (Some(brief), Some(restart)) => Some(format!("{brief}\n\n{restart}")),
            (Some(context), None) | (None, Some(context)) => Some(context),
            (None, None) => None,
        };
        Ok(session_context
            .map(|context| HookOutput {
                event: "SessionStart".to_owned(),
                context,
            })
            .or_else(|| self.restart_notice(&input, now)))
    }

    /// Gives [`RESTART_CONTEXT`] one time when a restored Claude Code or Codex
    /// launch resumes its saved session. A claim that fails gives `None` and
    /// never changes the work evidence.
    fn restart_context(&self, input: &HookInput) -> Option<String> {
        if !matches!(self.kind, PanelKind::Claude | PanelKind::Codex) {
            return None;
        }
        if input.event.hook_event_name != "SessionStart" || input.event.source.as_deref() != Some("resume") {
            return None;
        }
        let expected_session = self.restored_session.as_deref()?;
        if input.event.session_id != expected_session {
            return None;
        }
        self.store
            .claim_restart_context(&self.panel, &self.owner)
            .ok()?
            .then(|| RESTART_CONTEXT.to_owned())
    }

    /// Gives the pending restart notice of the home to each agent session one
    /// time, at its next tool result or prompt. A notice that cannot be read
    /// or claimed is skipped: it never changes the work evidence.
    fn restart_notice(&self, input: &HookInput, now: i64) -> Option<HookOutput> {
        let event = input.event.hook_event_name.as_str();
        // Grok gives the model the context of a tool result, and drops the context of a prompt.
        let carries_context = match self.kind {
            PanelKind::Grok => event == "PostToolUse",
            _ => matches!(event, "PostToolUse" | "UserPromptSubmit"),
        };
        if !carries_context {
            return None;
        }
        let now = u64::try_from(now).ok()?;
        NoticeStore::new(&self.root)
            .deliver_once(&input.event.session_id, now)
            .map(|context| HookOutput {
                event: event.to_owned(),
                context,
            })
    }

    /// Gives the pending restart notice to the Agy conversation of the panel one
    /// time, before its next model call. Another conversation, such as a
    /// subagent, does not take it.
    fn agy_notice(&self, call: &agy::AgyCall, now: i64) -> Option<HookOutput> {
        if call.event != agy::PRE_INVOCATION || call.foreign {
            return None;
        }
        let now = u64::try_from(now).ok()?;
        NoticeStore::new(&self.root)
            .deliver_once(&call.conversation_id, now)
            .map(|context| HookOutput {
                event: call.event.clone(),
                context,
            })
    }

    fn apply(&self, bytes: &[u8], now: i64) -> io::Result<Applied> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid lifecycle input");
        if matches!(self.kind, PanelKind::Agy | PanelKind::Grok) {
            let record = self.store.read_report(&self.panel)?;
            let ledger = record
                .as_ref()
                .filter(|record| record.owner_token == self.owner)
                .map(|record| &record.ledger);
            if self.kind == PanelKind::Grok {
                let Some(input) = grok::translate(bytes, ledger).ok_or_else(invalid)?.lifecycle else {
                    return Ok(Applied::Ignored);
                };
                self.store
                    .apply_hook(&self.panel, self.kind, &self.owner, &input, now)?;
                return Ok(Applied::Lifecycle(input));
            }
            let call = agy::translate(bytes, ledger, now).ok_or_else(invalid)?;
            if let Some(input) = &call.lifecycle {
                self.store.apply_hook(&self.panel, self.kind, &self.owner, input, now)?;
            }
            return Ok(Applied::Agy(call));
        }
        let mut input: HookInput = if self.kind == PanelKind::Codex {
            let mut value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
            if !codex_input(&mut value) {
                return Ok(Applied::Ignored);
            }
            serde_json::from_value(value).map_err(|_| invalid())?
        } else {
            serde_json::from_slice(bytes).map_err(|_| invalid())?
        };
        if matches!(
            input.event.hook_event_name.as_str(),
            "SessionStart" | "UserPromptSubmit"
        ) {
            input.event.from_interactive_session = match self.kind {
                PanelKind::Codex => codex_session_is_interactive(&input.transcript_path, &input.event.session_id),
                PanelKind::Claude | PanelKind::Pi => true,
                _ => false,
            };
        }
        if self.kind == PanelKind::Codex
            && input.event.hook_event_name == "PermissionRequest"
            && codex_permission_reviewed_by_agent(&input.transcript_path)
        {
            input.event.reviewed_by_agent = true;
        }
        self.store
            .apply_hook(&self.panel, self.kind, &self.owner, &input, now)?;
        Ok(Applied::Lifecycle(input))
    }

    fn resume_context(&self, input: &HookInput, now: i64) -> io::Result<Option<String>> {
        if input.event.hook_event_name == "SessionStart"
            && input.event.source.as_deref() == Some("resume")
            && let Some(record) = self.store.read(&self.panel)?
            && record.owner_token == self.owner
            && record.ledger.session_id == input.event.session_id
            && let Some(handoff) = &record.handoff
            && handoff.session_id == input.event.session_id
            && handoff.generation.saturating_add(2) == record.ledger.generation
            && handoff.cwd == input.cwd.to_string_lossy()
        {
            return Ok(Some(horizon_core::agent_work::resume_brief(&record, now)));
        }
        Ok(None)
    }
}

/// Prepares the hook input of Codex for the ledger. Codex gives no transcript
/// path for a session without a rollout file, so the folder of the session
/// stands in for it. Gives `false` for an event of a subagent, which names
/// its `agent_id`.
fn codex_input(value: &mut serde_json::Value) -> bool {
    let Some(input) = value.as_object_mut() else {
        return true;
    };
    if input.get("agent_id").is_some_and(|agent| !agent.is_null()) {
        return false;
    }
    if input.get("transcript_path").is_none_or(serde_json::Value::is_null)
        && let Some(cwd) = input.get("cwd").cloned()
    {
        input.insert("transcript_path".to_owned(), cwd);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    impl HookContext {
        fn process(&self, input: impl Read, now: i64) -> Result<Option<HookOutput>, HookError> {
            self.answer(input, now).result
        }
    }

    fn pending_markers(root: &std::path::Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![root.join("agent-work/health")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && name.contains(".pending.")
                {
                    found.push(name.to_owned());
                }
            }
        }
        found
    }

    #[test]
    fn malformed_oversized_and_rejected_inputs_invalidate_health_without_leaking_pending_markers() {
        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Claude, "owner", Some("session"), temp.path())
            .expect("register");
        let malformed = context.process(b"not JSON".as_slice(), 1).expect_err("malformed input");
        assert_eq!(malformed.to_string(), "invalid lifecycle input");
        assert_eq!(pending_markers(temp.path()), Vec::<String>::new());

        let oversized = context
            .process(io::repeat(b' ').take(HookInput::MAX_BYTES + 1), 1)
            .expect_err("oversized input");
        assert_eq!(oversized.to_string(), "hook input exceeds limit");
        assert_eq!(pending_markers(temp.path()), Vec::<String>::new());

        // A rejected hook event (hijack from another session on an active turn, or wrong owner)
        // also removes its pending marker immediately.
        let transcript = temp.path().join("transcript.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        let wrong_session = serde_json::to_vec(&serde_json::json!({
            "session_id": "foreign-session",
            "prompt_id": "p",
            "hook_event_name": "Stop",
            "cwd": temp.path(),
            "transcript_path": transcript,
        }))
        .expect("json");
        assert!(context.process(wrong_session.as_slice(), 2).is_err());
        assert_eq!(pending_markers(temp.path()), Vec::<String>::new());

        let wrong_owner = HookContext {
            owner: "wrong-owner".into(),
            ..HookContext {
                root: temp.path().to_path_buf(),
                store: WorkStore::new(temp.path()),
                panel: "panel".into(),
                owner: "owner".into(),
                kind: PanelKind::Claude,
                restored_session: None,
            }
        };
        assert!(wrong_owner.process(wrong_session.as_slice(), 3).is_err());
        assert_eq!(pending_markers(temp.path()), Vec::<String>::new());
        assert!(context.store.read("panel").is_err());
    }

    #[test]
    fn clear_session_sequence_succeeds_without_errors_or_pending_markers() {
        use horizon_core::agent_work::TurnState;

        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Claude, "owner", Some("s1"), temp.path())
            .expect("register");
        let t1 = temp.path().join("s1.jsonl");
        let t2 = temp.path().join("s2.jsonl");
        std::fs::write(&t1, "{}\n").expect("t1");
        std::fs::write(&t2, "{}\n").expect("t2");

        let events = [
            (
                10,
                serde_json::json!({"session_id":"s1","hook_event_name":"SessionStart","source":"startup","cwd":temp.path(),"transcript_path":t1}),
            ),
            (
                11,
                serde_json::json!({"session_id":"s1","prompt_id":"p1","hook_event_name":"UserPromptSubmit","cwd":temp.path(),"transcript_path":t1}),
            ),
            (
                12,
                serde_json::json!({"session_id":"s1","prompt_id":"p1","hook_event_name":"SessionEnd","reason":"clear","cwd":temp.path(),"transcript_path":t1}),
            ),
            (
                13,
                serde_json::json!({"session_id":"s2","hook_event_name":"SessionStart","source":"clear","cwd":temp.path(),"transcript_path":t2}),
            ),
            (
                14,
                serde_json::json!({"session_id":"s2","prompt_id":"p2","hook_event_name":"UserPromptSubmit","cwd":temp.path(),"transcript_path":t2}),
            ),
            (
                15,
                serde_json::json!({"session_id":"s2","prompt_id":"p2","hook_event_name":"PreToolUse","tool_name":"Read","tool_use_id":"u1","cwd":temp.path(),"transcript_path":t2}),
            ),
            (
                16,
                serde_json::json!({"session_id":"s2","prompt_id":"p2","hook_event_name":"PostToolUse","tool_name":"Read","tool_use_id":"u1","cwd":temp.path(),"transcript_path":t2}),
            ),
        ];
        for (at, payload) in events {
            let bytes = serde_json::to_vec(&payload).expect("payload");
            assert!(
                context.process(bytes.as_slice(), at).expect("hook succeeds").is_none(),
                "clear sequence produces no resume brief"
            );
            assert_eq!(pending_markers(temp.path()), Vec::<String>::new());
        }

        let record = context
            .store
            .read("panel")
            .expect("launch health stays valid")
            .expect("work record");
        assert_eq!(record.ledger.session_id, "s2");
        assert_eq!(record.ledger.prompt_id.as_deref(), Some("p2"));
        assert_eq!(record.ledger.state, TurnState::Working);
        assert!(!record.ledger.deliberate_exit);
        assert!(record.ledger.ended_at_millis.is_none());
    }
    #[test]
    fn resume_context_is_metadata_only_and_only_for_the_first_matching_launch() {
        use horizon_core::agent_work::{SuspendRecord, TranscriptSnapshot, TurnState};
        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "old".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", context.kind, "old", Some("session"), temp.path())
            .expect("owner");
        let path = temp.path().join("transcript.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"private prompt\"}}\n",
        )
        .expect("transcript");
        let event = |name: &str, source: &str| {
            serde_json::to_vec(&serde_json::json!({"session_id":"session","prompt_id":"prompt","hook_event_name":name,"source":source,"cwd":temp.path(),"transcript_path":path})).expect("event")
        };
        context
            .process(event("UserPromptSubmit", "").as_slice(), 10)
            .expect("prompt");
        context
            .store
            .save_handoff(
                "old",
                SuspendRecord {
                    kind: context.kind,
                    before_cancel: Some(TranscriptSnapshot {
                        bytes: 1,
                        tail_sha256: [0; 32],
                        state: TurnState::Working,
                    }),
                    panel_local_id: context.panel.clone(),
                    session_id: "session".into(),
                    prompt_id: "prompt".into(),
                    generation: 1,
                    suspended_at_millis: 11,
                    cwd: temp.path().to_str().expect("cwd").into(),
                    repo_fingerprint: None,
                    final_transcript: None,
                    cancelled_by_horizon: true,
                },
            )
            .expect("handoff");
        context
            .store
            .register_owner("panel", context.kind, "new", Some("session"), temp.path())
            .expect("new launch");
        let context = HookContext {
            owner: "new".into(),
            ..context
        };
        let brief = context
            .process(event("SessionStart", "resume").as_slice(), 20)
            .expect("hook")
            .expect("context");
        assert_eq!(brief.event, "SessionStart");
        assert!(brief.context.contains("Unix time 11 ms"));
        assert!(!brief.context.contains("private prompt"));
        assert!(
            context
                .process(event("SessionStart", "resume").as_slice(), 21)
                .expect("repeat")
                .is_none()
        );
        assert!(
            context
                .process(event("UserPromptSubmit", "").as_slice(), 22)
                .expect("new prompt")
                .is_none()
        );
    }

    #[test]
    fn restart_notice_reaches_each_session_once_at_a_tool_result_or_prompt() {
        use horizon_core::restart_drain::{NoticeStore, RestartNotice};
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("fixture");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Claude, "owner", Some("s1"), temp.path())
            .expect("register");
        let transcript = temp.path().join("s1.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        let event = |session: &str, name: &str, prompt: &str| {
            serde_json::to_vec(&serde_json::json!({
                "session_id": session, "prompt_id": prompt, "hook_event_name": name,
                "tool_name": "Bash", "tool_use_id": "u1", "cwd": temp.path(), "transcript_path": transcript,
            }))
            .expect("event")
        };
        let run = |session: &str, name: &str, prompt: &str, at: i64| {
            context
                .process(event(session, name, prompt).as_slice(), at)
                .expect("hook succeeds")
        };
        assert_eq!(run("s1", "UserPromptSubmit", "p1", 10), None, "no notice is pending");

        let notice = RestartNotice::new(1_000, std::time::Duration::from_secs(180), Some("update")).expect("notice");
        NoticeStore::new(temp.path()).write(&notice).expect("write notice");
        assert_eq!(
            run("s1", "PreToolUse", "p1", 1_000),
            None,
            "only results and prompts carry it"
        );
        let delivered = run("s1", "PostToolUse", "p1", 1_000).expect("notice delivered");
        assert_eq!(delivered.event, "PostToolUse");
        assert_eq!(
            delivered.context,
            "Horizon restarts in 3 min (update). Finish the current step, commit and push, do not start long jobs."
        );
        assert_eq!(run("s1", "PostToolUse", "p1", 2_000), None, "one time per session");
        assert_eq!(run("s1", "UserPromptSubmit", "p2", 3_000), None);

        let replacement = RestartNotice::new(4_000, std::time::Duration::from_secs(60), None).expect("notice");
        NoticeStore::new(temp.path())
            .write(&replacement)
            .expect("replace notice");
        let again = run("s1", "UserPromptSubmit", "p3", 4_000).expect("new notice delivered");
        assert_eq!(again.event, "UserPromptSubmit");
        assert!(again.context.starts_with("Horizon restarts in 1 min. Finish"));

        NoticeStore::new(temp.path()).clear().expect("clear");
        assert_eq!(run("s1", "PostToolUse", "p3", 5_000), None, "a cleared notice is gone");
        assert!(
            context.store.read("panel").expect("health stays valid").is_some(),
            "the notice never changes the work evidence"
        );
    }

    #[test]
    fn pi_extension_events_open_and_close_the_turn_and_take_the_notice() {
        use horizon_core::agent_work::TurnState;
        use horizon_core::restart_drain::{NoticeStore, RestartNotice};
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("fixture");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Pi,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Pi, "owner", None, temp.path())
            .expect("register");
        let session_file = temp.path().join("session.jsonl");
        let run = |name: &str, extra: serde_json::Value, at: i64| {
            let mut event = serde_json::json!({
                "session_id": "pi-session", "hook_event_name": name,
                "cwd": temp.path(), "transcript_path": session_file,
            });
            if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
                event.extend(extra.clone());
            }
            context
                .process(serde_json::to_vec(&event).expect("event").as_slice(), at)
                .expect("hook succeeds")
        };
        let state = || {
            context
                .store
                .read_report("panel")
                .expect("read")
                .expect("record")
                .ledger
                .state
        };

        assert_eq!(run("SessionStart", serde_json::json!({"source": "startup"}), 10), None);
        let notice = RestartNotice::new(1_000, std::time::Duration::from_secs(120), None).expect("notice");
        NoticeStore::new(temp.path()).write(&notice).expect("write notice");
        let delivered = run("UserPromptSubmit", serde_json::json!({"prompt_id": "run-1"}), 1_000)
            .expect("the run start takes the notice");
        assert!(delivered.context.starts_with("Horizon restarts in 2 min."));
        assert_eq!(state(), TurnState::Working);
        assert_eq!(
            run(
                "PostToolUse",
                serde_json::json!({"prompt_id": "run-1", "tool_name": "bash", "tool_use_id": "t1"}),
                2_000
            ),
            None,
            "one time per session"
        );
        assert_eq!(state(), TurnState::Working);
        assert_eq!(run("Stop", serde_json::json!({"prompt_id": "run-1"}), 3_000), None);
        assert_eq!(state(), TurnState::Finished);
    }

    #[test]
    fn inline_image_closes_its_tool_and_keeps_the_panel_healthy() {
        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", context.kind, "owner", Some("s1"), temp.path())
            .expect("register");
        let event = |name, response, at| {
            let input = serde_json::json!({
                "hook_event_name": name, "session_id": "s1", "turn_id": "t1",
                "cwd": temp.path(), "transcript_path": null,
                "tool_name": "view_image", "tool_use_id": "tool-1", "tool_response": response
            });
            context.process(serde_json::to_string(&input).expect("json").as_bytes(), at)
        };
        let open = || {
            context
                .store
                .read("panel")
                .expect("healthy")
                .expect("record")
                .ledger
                .open_tool_use_count()
        };
        event("UserPromptSubmit", serde_json::Value::Null, 1).expect("turn");
        event("PreToolUse", serde_json::Value::Null, 2).expect("start");
        assert_eq!(open(), 1);
        let image = serde_json::json!([{
            "type": "input_image", "detail": "original",
            "image_url": format!("data:application/octet-stream;base64,{}", "AQID".repeat(300_000))
        }]);
        assert_eq!(event("PostToolUse", image, 3).expect("image result"), None);
        assert_eq!(open(), 0);
        event("Stop", serde_json::Value::Null, 4).expect("stop");
        assert!(pending_markers(temp.path()).is_empty());
    }

    #[test]
    fn codex_hooks_open_and_close_the_turn_and_take_the_notice_once() {
        use horizon_core::agent_work::TurnState;
        use horizon_core::restart_drain::{NoticeStore, RestartNotice};
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("fixture");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Codex, "owner", None, temp.path())
            .expect("register");
        let run = |name: &str, extra: serde_json::Value, at: i64| {
            let mut event = serde_json::json!({
                "session_id": "019a-thread", "hook_event_name": name, "cwd": temp.path(),
                "transcript_path": null, "model": "gpt-5", "permission_mode": "default",
            });
            if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
                event.extend(extra.clone());
            }
            context
                .process(serde_json::to_vec(&event).expect("event").as_slice(), at)
                .expect("hook succeeds")
        };
        let state = || {
            let record = context.store.read_report("panel").expect("read").expect("record");
            (record.ledger.state, record.transcript_path)
        };

        assert_eq!(run("SessionStart", serde_json::json!({"source": "startup"}), 10), None);
        assert_eq!(run("UserPromptSubmit", serde_json::json!({"turn_id": "t1"}), 20), None);
        assert_eq!(state(), (TurnState::Working, temp.path().to_path_buf()));

        let notice = RestartNotice::new(1_000, std::time::Duration::from_secs(120), None).expect("notice");
        NoticeStore::new(temp.path()).write(&notice).expect("write notice");
        let subagent =
            serde_json::json!({"turn_id": "t1", "tool_name": "shell", "tool_use_id": "u0", "agent_id": "a1"});
        assert_eq!(run("PostToolUse", subagent, 1_000), None, "a subagent does not take it");
        let tool = serde_json::json!({"turn_id": "t1", "tool_name": "shell", "tool_use_id": "u1"});
        let delivered = run("PostToolUse", tool.clone(), 1_100).expect("the tool result takes it");
        assert_eq!(delivered.event, "PostToolUse");
        assert!(delivered.context.starts_with("Horizon restarts in 2 min."));
        assert_eq!(run("PostToolUse", tool, 1_200), None, "one time per session");
        assert_eq!(state().0, TurnState::Working);
        assert_eq!(
            run(
                "Stop",
                serde_json::json!({"turn_id": "t1", "stop_hook_active": false}),
                1_300
            ),
            None
        );
        assert_eq!(state().0, TurnState::Finished);
    }

    #[test]
    fn agy_hooks_open_and_close_the_turn_and_inject_the_notice_once() {
        use horizon_core::agent_work::TurnState;
        use horizon_core::restart_drain::{NoticeStore, RestartNotice};
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("fixture");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Agy,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Agy, "owner", None, temp.path())
            .expect("register");
        let transcript = temp.path().join("conversation.jsonl");
        let run = |name: &str, conversation: &str, at: i64| {
            let event = serde_json::json!({
                "conversationId": conversation, "hookEventName": name, "cwd": temp.path(),
                "transcriptPath": transcript, "invocationNum": 1, "terminationReason": "NO_TOOL_CALL",
            });
            context
                .process(serde_json::to_vec(&event).expect("event").as_slice(), at)
                .expect("hook succeeds")
        };
        let state = || {
            let record = context.store.read_report("panel").expect("read").expect("record");
            (record.ledger.state, record.ledger.prompt_id)
        };

        assert_eq!(run("SessionStart", "c1", 10), None);
        assert_eq!(run("PreInvocation", "c1", 20), None);
        assert_eq!(state(), (TurnState::Working, Some("agy-20".to_owned())));

        let notice = RestartNotice::new(1_000, std::time::Duration::from_secs(120), None).expect("notice");
        NoticeStore::new(temp.path()).write(&notice).expect("write notice");
        assert_eq!(run("Stop", "c1", 1_000), None, "only a model call carries it");
        assert_eq!(state().0, TurnState::Finished);
        assert_eq!(run("PreInvocation", "subagent", 1_100), None, "another conversation");
        assert_eq!(state().0, TurnState::Finished);
        let delivered = run("PreInvocation", "c1", 1_200).expect("the next model call takes it");
        assert_eq!(delivered.event, "PreInvocation");
        assert!(delivered.context.starts_with("Horizon restarts in 2 min."));
        assert_eq!(state(), (TurnState::Working, Some("agy-1200".to_owned())));
        assert_eq!(run("PreInvocation", "c1", 1_300), None, "one time per conversation");
        assert_eq!(
            state(),
            (TurnState::Working, Some("agy-1200".to_owned())),
            "the same turn"
        );
        assert_eq!(run("Stop", "c1", 1_400), None);
        assert_eq!(state().0, TurnState::Finished);
    }

    #[test]
    fn only_the_agent_of_the_panel_asks_for_messages_and_only_between_two_steps() {
        let temp = tempfile::tempdir().expect("fixture");
        let context = |kind| {
            let context = HookContext {
                root: temp.path().to_path_buf(),
                store: WorkStore::new(temp.path()),
                panel: format!("{kind:?}"),
                owner: "owner".into(),
                kind,
                restored_session: None,
            };
            context
                .store
                .register_owner(&context.panel, kind, "owner", None, temp.path())
                .expect("register");
            context
        };
        let moment = |context: &HookContext, event: &serde_json::Value| {
            let answer = context.answer(event.to_string().as_bytes(), 1_000);
            assert!(answer.result.is_ok(), "{event}: {:?}", answer.result.err());
            answer.moment
        };

        let transcript = temp.path().join("s1.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        for kind in [PanelKind::Claude, PanelKind::Codex, PanelKind::Pi] {
            let context = context(kind);
            let turn = if kind == PanelKind::Codex {
                "turn_id"
            } else {
                "prompt_id"
            };
            let event = |name: &str| {
                serde_json::json!({
                    "session_id": "s1", turn: "p1", "hook_event_name": name, "tool_name": "Bash",
                    "tool_use_id": "u1", "cwd": temp.path(), "transcript_path": transcript,
                })
            };
            for (name, expected) in [
                ("UserPromptSubmit", Moment::TurnBegins),
                ("PreToolUse", Moment::Other),
                ("PostToolUse", Moment::BetweenSteps),
                ("PostToolUseFailure", Moment::BetweenSteps),
            ] {
                assert_eq!(moment(&context, &event(name)), expected, "{kind:?} {name}");
            }
            let mut stopped = event("PostToolUseFailure");
            stopped["is_interrupt"] = true.into();
            assert_eq!(
                moment(&context, &stopped),
                Moment::Other,
                "{kind:?}: the person stopped it"
            );
            let mut subagent = event("PostToolUse");
            subagent["agent_id"] = "helper".into();
            assert_eq!(moment(&context, &subagent), Moment::Other, "{kind:?}: a subagent");
        }

        let agy = context(PanelKind::Agy);
        let call = |conversation: &str| serde_json::json!({"conversationId": conversation, "hookEventName": "PreInvocation", "cwd": temp.path()});
        assert_eq!(moment(&agy, &call("c1")), Moment::TurnBegins, "the prompt itself");
        assert_eq!(moment(&agy, &call("c1")), Moment::BetweenSteps, "a later model call");
        assert_eq!(moment(&agy, &call("subagent")), Moment::Other);
    }

    #[test]
    fn grok_hooks_open_and_close_the_turn_and_take_the_notice_once() {
        use horizon_core::agent_work::TurnState;
        use horizon_core::restart_drain::{NoticeStore, RestartNotice};
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("fixture");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Grok,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Grok, "owner", None, temp.path())
            .expect("register");
        let run = |name: &str, fields: serde_json::Value, at: i64| {
            let mut event = serde_json::json!({"hook_event_name": name, "sessionId": "s1", "cwd": temp.path()});
            let (Some(event_fields), serde_json::Value::Object(extra)) = (event.as_object_mut(), fields) else {
                panic!("the fields of an event are an object");
            };
            event_fields.extend(extra);
            context
                .process(serde_json::to_vec(&event).expect("event").as_slice(), at)
                .expect("hook succeeds")
        };
        let state = || {
            let record = context.store.read_report("panel").expect("read").expect("record");
            (record.ledger.state, record.ledger.prompt_id)
        };
        let prompt = |id: &str| serde_json::json!({"promptId": id});
        let tool = serde_json::json!({"toolName": "run_terminal_command", "toolUseId": "call-1"});

        assert_eq!(run("SessionStart", serde_json::json!({"source": "new"}), 10), None);
        let notice = RestartNotice::new(1_000, std::time::Duration::from_secs(120), None).expect("notice");
        NoticeStore::new(temp.path()).write(&notice).expect("write notice");
        assert_eq!(
            run("UserPromptSubmit", prompt("p1"), 1_000),
            None,
            "Grok drops this context"
        );
        assert_eq!(run("PreToolUse", tool.clone(), 1_100), None);
        assert_eq!(state(), (TurnState::Working, Some("p1".to_owned())));
        let delivered = run("PostToolUse", tool.clone(), 1_200).expect("a tool result takes it");
        assert_eq!(delivered.event, "PostToolUse");
        assert!(delivered.context.starts_with("Horizon restarts in 2 min."));
        assert_eq!(run("PostToolUse", tool, 1_300), None, "one time per session");

        let subagent = serde_json::json!({"promptId": "p1", "subagentType": "explore"});
        assert_eq!(run("Stop", subagent, 1_400), None);
        assert_eq!(state().0, TurnState::Working, "the end of a subagent");
        assert_eq!(run("Stop", prompt("p1"), 1_500), None);
        assert_eq!(state(), (TurnState::Finished, Some("p1".to_owned())));
    }

    #[test]
    fn restart_context_reaches_a_restored_claude_session_once_and_skips_other_events() {
        let temp = tempfile::tempdir().expect("fixture");
        let transcript = temp.path().join("s1.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        let session_start = |session: &str, source: &str| {
            serde_json::to_vec(&serde_json::json!({
                "session_id": session,
                "hook_event_name": "SessionStart",
                "source": source,
                "cwd": temp.path(),
                "transcript_path": transcript,
            }))
            .expect("event")
        };

        let restored = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner-1".into(),
            kind: PanelKind::Claude,
            restored_session: Some("s1".into()),
        };
        restored
            .store
            .register_owner("panel", PanelKind::Claude, "owner-1", Some("s1"), temp.path())
            .expect("register");

        assert_eq!(
            restored
                .process(session_start("s1", "startup").as_slice(), 10)
                .expect("startup"),
            None,
            "startup does not get restart context"
        );
        assert_eq!(
            restored
                .process(session_start("s1", "clear").as_slice(), 11)
                .expect("clear"),
            None,
            "clear does not get restart context"
        );
        assert_eq!(
            restored
                .process(session_start("other-session", "resume").as_slice(), 12)
                .expect("other session"),
            None,
            "another session ID does not get restart context"
        );

        let delivered = restored
            .process(session_start("s1", "resume").as_slice(), 13)
            .expect("resume")
            .expect("restart context delivered");
        assert_eq!(delivered.event, "SessionStart");
        assert_eq!(delivered.context, RESTART_CONTEXT);
        assert_eq!(
            restored
                .process(session_start("s1", "resume").as_slice(), 14)
                .expect("repeat"),
            None,
            "a later resume in the same launch gets no output"
        );
        assert!(
            restored.store.read("panel").expect("health stays valid").is_some(),
            "the claim marker does not invalidate launch health"
        );

        let not_restored = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel-2".into(),
            owner: "owner-2".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        not_restored
            .store
            .register_owner("panel-2", PanelKind::Claude, "owner-2", Some("s2"), temp.path())
            .expect("register");
        assert_eq!(
            not_restored
                .process(session_start("s2", "resume").as_slice(), 15)
                .expect("not restored"),
            None,
            "a launch without the restored mark gets no output"
        );

        let pi = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel-pi".into(),
            owner: "owner-pi".into(),
            kind: PanelKind::Pi,
            restored_session: Some("s-pi".into()),
        };
        pi.store
            .register_owner("panel-pi", PanelKind::Pi, "owner-pi", Some("s-pi"), temp.path())
            .expect("register");
        assert_eq!(
            pi.process(session_start("s-pi", "resume").as_slice(), 16).expect("pi"),
            None,
            "Pi is out of scope for restart context"
        );
    }

    #[test]
    fn restart_context_combines_with_resume_brief_when_both_apply() {
        use horizon_core::agent_work::{SuspendRecord, TranscriptSnapshot, TurnState};

        let temp = tempfile::tempdir().expect("fixture");
        let store = WorkStore::new(temp.path());
        let old = HookContext {
            root: temp.path().to_path_buf(),
            store: store.clone(),
            panel: "panel".into(),
            owner: "old".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        store
            .register_owner("panel", PanelKind::Claude, "old", Some("session"), temp.path())
            .expect("old owner");
        let path = temp.path().join("transcript.jsonl");
        std::fs::write(&path, "{}\n").expect("transcript");
        let event = |name: &str, source: &str| {
            serde_json::to_vec(&serde_json::json!({
                "session_id": "session",
                "prompt_id": "prompt",
                "hook_event_name": name,
                "source": source,
                "cwd": temp.path(),
                "transcript_path": path,
            }))
            .expect("event")
        };
        old.process(event("UserPromptSubmit", "").as_slice(), 10)
            .expect("prompt");
        store
            .save_handoff(
                "old",
                SuspendRecord {
                    kind: PanelKind::Claude,
                    before_cancel: Some(TranscriptSnapshot {
                        bytes: 1,
                        tail_sha256: [0; 32],
                        state: TurnState::Working,
                    }),
                    panel_local_id: "panel".into(),
                    session_id: "session".into(),
                    prompt_id: "prompt".into(),
                    generation: 1,
                    suspended_at_millis: 11,
                    cwd: temp.path().to_str().expect("cwd").into(),
                    repo_fingerprint: None,
                    final_transcript: None,
                    cancelled_by_horizon: true,
                },
            )
            .expect("handoff");

        store
            .register_owner("panel", PanelKind::Claude, "new", Some("session"), temp.path())
            .expect("new owner");
        let restored = HookContext {
            root: temp.path().to_path_buf(),
            store,
            panel: "panel".into(),
            owner: "new".into(),
            kind: PanelKind::Claude,
            restored_session: Some("session".into()),
        };
        let output = restored
            .process(event("SessionStart", "resume").as_slice(), 20)
            .expect("resume")
            .expect("combined context");
        assert_eq!(output.event, "SessionStart");
        let (brief, restart) = output
            .context
            .split_once("\n\n")
            .expect("brief and restart text separated by a blank line");
        assert!(brief.contains("Unix time 11 ms"));
        assert_eq!(restart, RESTART_CONTEXT);
        assert_eq!(
            restored
                .process(event("SessionStart", "resume").as_slice(), 21)
                .expect("repeat"),
            None
        );
    }

    #[test]
    fn restart_context_works_for_codex_session_start_resume_once() {
        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: Some("019a-thread".into()),
        };
        context
            .store
            .register_owner("panel", PanelKind::Codex, "owner", Some("019a-thread"), temp.path())
            .expect("register");
        let run = |extra: serde_json::Value, at: i64| {
            let mut event = serde_json::json!({
                "session_id": "019a-thread",
                "hook_event_name": "SessionStart",
                "cwd": temp.path(),
                "transcript_path": null,
                "model": "gpt-5",
                "permission_mode": "default",
            });
            if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
                event.extend(extra.clone());
            }
            context
                .process(serde_json::to_vec(&event).expect("event").as_slice(), at)
                .expect("hook succeeds")
        };

        assert_eq!(
            run(serde_json::json!({"source": "resume", "agent_id": "a1"}), 10),
            None,
            "a Codex subagent does not claim or receive restart context"
        );
        assert_eq!(
            run(serde_json::json!({"source": "startup"}), 11),
            None,
            "startup does not get restart context"
        );
        let delivered = run(serde_json::json!({"source": "resume"}), 12).expect("Codex restart context");
        assert_eq!(delivered.event, "SessionStart");
        assert_eq!(delivered.context, RESTART_CONTEXT);
        assert_eq!(
            run(serde_json::json!({"source": "resume"}), 13),
            None,
            "one time per launch"
        );
    }

    #[test]
    fn codex_permission_request_skips_block_under_auto_review_and_blocks_for_user() {
        use horizon_core::agent_work::{BlockedCause, TurnState};

        let temp = tempfile::tempdir().expect("fixture");
        let rollout = temp.path().join("rollout.jsonl");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Codex, "owner", None, temp.path())
            .expect("register");

        let send = |name: &str, path: &std::path::Path, extra: serde_json::Value, at: i64| {
            let mut payload = serde_json::json!({
                "session_id": "019a-thread",
                "hook_event_name": name,
                "cwd": temp.path(),
                "transcript_path": path,
                "model": "gpt-5",
                "permission_mode": "default",
            });
            if let (Some(map), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
                map.extend(extra.clone());
            }
            context
                .process(serde_json::to_vec(&payload).expect("json").as_slice(), at)
                .expect("hook succeeds");
            context.store.read_report("panel").expect("read").expect("record")
        };
        let perm = |turn: &str| {
            serde_json::json!({
                "turn_id": turn,
                "tool_name": "Bash",
                "tool_input": {"command": "git push"},
            })
        };

        std::fs::write(
            &rollout,
            "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
        )
        .expect("rollout");
        send("SessionStart", &rollout, serde_json::json!({"source": "startup"}), 10);
        send("UserPromptSubmit", &rollout, serde_json::json!({"turn_id": "t1"}), 20);

        // auto_review and legacy guardian_subagent keep the turn Working.
        for (rollout_body, at) in [
            (
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
                30,
            ),
            (
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"guardian_subagent\"}}\n",
                40,
            ),
        ] {
            std::fs::write(&rollout, rollout_body).expect("rollout");
            let rec = send("PermissionRequest", &rollout, perm("t1"), at);
            assert_eq!(rec.ledger.state, TurnState::Working);
            assert_eq!(rec.ledger.blocked_cause(), None);
        }

        // Switching newest turn_context to "user" blocks as usual.
        std::fs::write(
            &rollout,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"user\"}}\n",
            ),
        )
        .expect("rollout");
        let rec = send("PermissionRequest", &rollout, perm("t1"), 50);
        assert_eq!(rec.ledger.state, TurnState::Blocked);
        assert_eq!(rec.ledger.blocked_cause(), Some(BlockedCause::Permission));

        // Missing rollout file conservatively blocks on a new turn.
        let missing = temp.path().join("missing-rollout.jsonl");
        send("UserPromptSubmit", &missing, serde_json::json!({"turn_id": "t2"}), 60);
        let rec = send("PermissionRequest", &missing, perm("t2"), 70);
        assert_eq!(rec.ledger.state, TurnState::Blocked);
        assert_eq!(rec.ledger.blocked_cause(), Some(BlockedCause::Permission));
    }

    #[test]
    fn claude_permission_request_still_blocks_even_if_transcript_has_turn_context() {
        use horizon_core::agent_work::{BlockedCause, TurnState};

        let temp = tempfile::tempdir().expect("fixture");
        let transcript = temp.path().join("claude.jsonl");
        std::fs::write(
            &transcript,
            "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
        )
        .expect("transcript");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Claude,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Claude, "owner", Some("s1"), temp.path())
            .expect("register");
        for (name, at) in [("UserPromptSubmit", 10), ("PermissionRequest", 20)] {
            let payload = serde_json::to_vec(&serde_json::json!({
                "session_id": "s1",
                "prompt_id": "p1",
                "hook_event_name": name,
                "tool_name": "Bash",
                "cwd": temp.path(),
                "transcript_path": transcript,
            }))
            .expect("json");
            context.process(payload.as_slice(), at).expect("hook succeeds");
        }
        let rec = context.store.read_report("panel").expect("read").expect("record");
        assert_eq!(rec.ledger.state, TurnState::Blocked);
        assert_eq!(rec.ledger.blocked_cause(), Some(BlockedCause::Permission));
    }

    #[test]
    fn a_refused_session_exits_quietly() {
        use horizon_core::agent_work::TurnState;

        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Codex, "owner", None, temp.path())
            .expect("register");
        let t1 = temp.path().join("s1.jsonl");
        let t2 = temp.path().join("s2.jsonl");
        std::fs::write(&t1, "{}\n").expect("t1");
        std::fs::write(&t2, "{}\n").expect("t2");

        for (at, payload) in [
            (
                10,
                serde_json::json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup", "cwd": temp.path(), "transcript_path": t1}),
            ),
            (
                20,
                serde_json::json!({"session_id": "s1", "turn_id": "turn-1", "hook_event_name": "UserPromptSubmit", "cwd": temp.path(), "transcript_path": t1}),
            ),
        ] {
            let bytes = serde_json::to_vec(&payload).expect("json");
            assert_eq!(context.process(bytes.as_slice(), at).expect("ok"), None);
        }

        // Foreign SessionStart(startup) while turn-1 is open returns HookError::ForeignSession,
        // invalidates health, leaks no pending marker, and leaves the ledger on s1.
        let foreign = serde_json::to_vec(&serde_json::json!({
            "session_id": "s2",
            "hook_event_name": "SessionStart",
            "source": "startup",
            "cwd": temp.path(),
            "transcript_path": t2,
        }))
        .expect("json");
        let err = context
            .process(foreign.as_slice(), 30)
            .expect_err("foreign session refused while open");
        assert!(matches!(err, HookError::ForeignSession), "unexpected error: {err:?}");
        assert_eq!(pending_markers(temp.path()), Vec::<String>::new());
        assert!(
            context.store.read("panel").is_err(),
            "health marker must be invalidated"
        );
        let report = context.store.read_report("panel").expect("report").expect("record");
        assert_eq!(report.ledger.session_id, "s1");
        assert_eq!(report.ledger.state, TurnState::Working);

        // Wrong kind, wrong owner, and malformed input keep HookError::Save (never ForeignSession).
        let wrong_kind = HookContext {
            kind: PanelKind::Claude,
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            restored_session: None,
        };
        assert!(matches!(
            wrong_kind.process(foreign.as_slice(), 40),
            Err(HookError::Save(_))
        ));
        let wrong_owner = HookContext {
            owner: "wrong-owner".into(),
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        assert!(matches!(
            wrong_owner.process(foreign.as_slice(), 50),
            Err(HookError::Save(_))
        ));
        assert!(matches!(
            context.process(b"{bad".as_slice(), 60),
            Err(HookError::Save(_))
        ));
    }

    #[test]
    fn codex_new_session_sequence_succeeds_through_hook_context() {
        use horizon_core::agent_work::TurnState;

        let temp = tempfile::tempdir().expect("fixture");
        let context = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel".into(),
            owner: "owner".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        context
            .store
            .register_owner("panel", PanelKind::Codex, "owner", None, temp.path())
            .expect("register");
        let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
        let t1 = "01a25da4-1a4f-7093-9fc6-e50ee8991218";
        let s2 = "01a25da4-6da3-7401-aca6-320e174f3924";
        let t2 = "01a25da4-ea2c-7613-97b9-fdb82c97801a";
        let r1 = temp.path().join("rollout-s1.jsonl");
        let r2 = temp.path().join("rollout-s2.jsonl");
        std::fs::write(
            &r1,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s1}\",\"source\":\"cli\"}}}}\n"),
        )
        .expect("r1");
        std::fs::write(
            &r2,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s2}\",\"source\":\"cli\"}}}}\n"),
        )
        .expect("r2");

        let events = [
            (
                10,
                serde_json::json!({"session_id": s1, "hook_event_name": "SessionStart", "source": "startup", "cwd": temp.path(), "transcript_path": r1, "model": "gpt-6.2-sol"}),
            ),
            (
                20,
                serde_json::json!({"session_id": s1, "turn_id": t1, "hook_event_name": "UserPromptSubmit", "cwd": temp.path(), "transcript_path": r1, "model": "gpt-6.2-sol"}),
            ),
            (
                30,
                serde_json::json!({"session_id": s1, "turn_id": t1, "hook_event_name": "Stop", "stop_hook_active": false, "cwd": temp.path(), "transcript_path": r1, "model": "gpt-6.2-sol"}),
            ),
            (
                40,
                serde_json::json!({"session_id": s2, "hook_event_name": "SessionStart", "source": "startup", "cwd": temp.path(), "transcript_path": r2, "model": "gpt-6.2-sol"}),
            ),
            (
                50,
                serde_json::json!({"session_id": s2, "turn_id": t2, "hook_event_name": "UserPromptSubmit", "cwd": temp.path(), "transcript_path": r2, "model": "gpt-6.2-sol"}),
            ),
            (
                60,
                serde_json::json!({"session_id": s2, "turn_id": t2, "hook_event_name": "Stop", "stop_hook_active": false, "cwd": temp.path(), "transcript_path": r2, "model": "gpt-6.2-sol"}),
            ),
        ];
        let mut gen_after_s1 = 0;
        for (idx, (at, payload)) in events.into_iter().enumerate() {
            let bytes = serde_json::to_vec(&payload).expect("payload");
            assert_eq!(
                context.process(bytes.as_slice(), at).expect("hook succeeds"),
                None,
                "step {idx}"
            );
            assert_eq!(pending_markers(temp.path()), Vec::<String>::new());
            if idx == 2 {
                gen_after_s1 = context
                    .store
                    .read("panel")
                    .expect("healthy after s1")
                    .expect("record")
                    .ledger
                    .generation;
            }
        }

        let record = context
            .store
            .read("panel")
            .expect("launch health stays valid after /new")
            .expect("work record");
        assert_eq!(record.ledger.session_id, s2);
        assert_eq!(record.ledger.prompt_id.as_deref(), Some(t2));
        assert_eq!(record.ledger.state, TurnState::Finished);
        assert_eq!(record.ledger.generation, gen_after_s1 + 1);
        assert_eq!(record.transcript_path, r2);
    }

    fn invalid_codex_rollout_paths(root: &std::path::Path, s1: &str, s_nested: &str) -> Vec<serde_json::Value> {
        let exec_rollout = root.join("rollout-exec.jsonl");
        std::fs::write(
            &exec_rollout,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s_nested}\",\"source\":\"exec\"}}}}\n"),
        )
        .expect("exec rollout");
        let truncated_rollout = root.join("truncated-rollout.jsonl");
        std::fs::write(
            &truncated_rollout,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s_nested}\",\"source\":\"cli\"}}}}"),
        )
        .expect("truncated");
        let oversized_rollout = root.join("oversized-rollout.jsonl");
        std::fs::write(
            &oversized_rollout,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s_nested}\",\"source\":\"cli\",\"pad\":\"{}\"}}}}\n",
                "x".repeat(1024 * 1024 + 64),
            ),
        )
        .expect("oversized");
        let wrong_id_rollout = root.join("wrong-id-rollout.jsonl");
        std::fs::write(
            &wrong_id_rollout,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s1}\",\"source\":\"cli\"}}}}\n"),
        )
        .expect("wrong id");
        let mut paths = vec![
            serde_json::json!(exec_rollout),
            serde_json::json!(root.join("missing-rollout.jsonl")),
            serde_json::json!(null),
            serde_json::json!(truncated_rollout),
            serde_json::json!(oversized_rollout),
            serde_json::json!(wrong_id_rollout),
        ];
        #[cfg(unix)]
        {
            let cli_target = root.join("cli-target.jsonl");
            std::fs::write(
                &cli_target,
                format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s_nested}\",\"source\":\"cli\"}}}}\n"),
            )
            .expect("cli target");
            let link = root.join("symlink-rollout.jsonl");
            std::os::unix::fs::symlink(&cli_target, &link).expect("symlink");
            paths.push(serde_json::json!(link));
        }
        paths
    }

    #[test]
    fn codex_idle_panel_refuses_exec_and_invalid_rollouts_quietly() {
        use horizon_core::agent_work::TurnState;

        let temp = tempfile::tempdir().expect("fixture");
        let codex = HookContext {
            root: temp.path().to_path_buf(),
            store: WorkStore::new(temp.path()),
            panel: "panel-codex".into(),
            owner: "owner-codex".into(),
            kind: PanelKind::Codex,
            restored_session: None,
        };
        codex
            .store
            .register_owner("panel-codex", PanelKind::Codex, "owner-codex", None, temp.path())
            .expect("register codex");

        let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
        let s_nested = "01a25e71-2000-79b1-b7bb-19df6fb875a7";
        let r1 = temp.path().join("rollout-s1.jsonl");
        std::fs::write(
            &r1,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{s1}\",\"source\":\"cli\"}}}}\n"),
        )
        .expect("r1");
        for (at, payload) in [
            (
                10,
                serde_json::json!({"session_id": s1, "hook_event_name": "SessionStart", "source": "startup", "cwd": temp.path(), "transcript_path": r1}),
            ),
            (
                20,
                serde_json::json!({"session_id": s1, "turn_id": "t1", "hook_event_name": "UserPromptSubmit", "cwd": temp.path(), "transcript_path": r1}),
            ),
            (
                30,
                serde_json::json!({"session_id": s1, "turn_id": "t1", "hook_event_name": "Stop", "cwd": temp.path(), "transcript_path": r1}),
            ),
        ] {
            let bytes = serde_json::to_vec(&payload).expect("json");
            assert_eq!(codex.process(bytes.as_slice(), at).expect("s1 ok"), None);
        }
        let gen_before = codex
            .store
            .read("panel-codex")
            .expect("healthy")
            .expect("record")
            .ledger
            .generation;

        let mut clock = 40;
        for tp in invalid_codex_rollout_paths(temp.path(), s1, s_nested) {
            for (name, extra) in [
                (
                    "SessionStart",
                    serde_json::json!({"source": "startup", "from_interactive_session": true}),
                ),
                (
                    "UserPromptSubmit",
                    serde_json::json!({"turn_id": "tn", "from_interactive_session": true}),
                ),
            ] {
                let mut payload = serde_json::json!({
                    "session_id": s_nested,
                    "hook_event_name": name,
                    "cwd": temp.path(),
                    "transcript_path": tp,
                });
                if let (Some(map), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
                    map.extend(extra.clone());
                }
                let bytes = serde_json::to_vec(&payload).expect("json");
                let err = codex
                    .process(bytes.as_slice(), clock)
                    .expect_err("non-interactive or invalid rollout must be refused");
                assert!(
                    matches!(err, HookError::ForeignSession),
                    "expected ForeignSession for {name} / {tp}, got {err:?}"
                );
                assert_eq!(pending_markers(temp.path()), Vec::<String>::new());
                clock += 5;
            }
        }
        let kept = codex.store.read_report("panel-codex").expect("report").expect("record");
        assert_eq!(kept.ledger.session_id, s1);
        assert_eq!(kept.ledger.generation, gen_before);
        assert_eq!(kept.ledger.state, TurnState::Finished);
        assert!(
            codex.store.read("panel-codex").is_err(),
            "health marker stays truncated"
        );
    }

    #[test]
    fn claude_and_pi_idle_panels_adopt_new_sessions_without_codex_rollout() {
        use horizon_core::agent_work::TurnState;

        let temp = tempfile::tempdir().expect("fixture");
        for (panel, kind) in [("panel-claude", PanelKind::Claude), ("panel-pi", PanelKind::Pi)] {
            let ctx = HookContext {
                root: temp.path().to_path_buf(),
                store: WorkStore::new(temp.path()),
                panel: panel.into(),
                owner: "owner".into(),
                kind,
                restored_session: None,
            };
            ctx.store
                .register_owner(panel, kind, "owner", Some("s1"), temp.path())
                .expect("register");
            let t2 = temp.path().join(format!("{panel}-s2.jsonl"));
            std::fs::write(&t2, "{}\n").expect("t2");
            let start = serde_json::to_vec(&serde_json::json!({
                "session_id": "s2",
                "hook_event_name": "SessionStart",
                "source": "startup",
                "cwd": temp.path(),
                "transcript_path": t2,
            }))
            .expect("json");
            assert_eq!(ctx.process(start.as_slice(), 10).expect("adopt s2"), None);
            let prompt = serde_json::to_vec(&serde_json::json!({
                "session_id": "s3",
                "prompt_id": "p3",
                "hook_event_name": "UserPromptSubmit",
                "cwd": temp.path(),
                "transcript_path": t2,
            }))
            .expect("json");
            assert_eq!(ctx.process(prompt.as_slice(), 20).expect("adopt s3"), None);
            let rec = ctx.store.read(panel).expect("healthy").expect("record");
            assert_eq!(rec.ledger.session_id, "s3");
            assert_eq!(rec.ledger.state, TurnState::Working);
        }
    }
}
