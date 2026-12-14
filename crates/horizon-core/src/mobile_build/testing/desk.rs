//! One job per host. Only the matching workspace sees the report. Only
//! a user action for the current host decision can start a paid session.
use super::{
    Account, Approval, Build, Check, CheckedBuild, CredentialWorkbench, Duration, Evidence, Instant, Outcome, Phone,
    Platform, Problem, Release, ResultAndUpload, Transfer, Upload,
};
use crate::{BackgroundWork, WorkSource};
use crate::{Board, WorkspaceId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Inspect { platform: Platform },
    Devices { platform: Platform },
    Propose { check: Check },
    Status {},
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Busy,
    Checking,
    Devices,
    Inspected,
    AwaitingApproval,
    Running,
    Stopping,
    Finished,
    Declined,
    Expired,
    Blocked,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub phase: Phase,
    pub build: Option<Build>,
    pub check: Option<Check>,
    pub reuse: bool,
    pub devices: Vec<Phone>,
    pub evidence: Option<Evidence>,
    pub problem: Option<Problem>,
}

impl Status {
    fn new(phase: Phase) -> Self {
        Self {
            phase,
            build: None,
            check: None,
            reuse: false,
            devices: Vec::new(),
            evidence: None,
            problem: None,
        }
    }

    fn blocked(problem: Problem) -> Self {
        Self {
            problem: Some(problem),
            ..Self::new(Phase::Blocked)
        }
    }

    #[must_use]
    pub fn next_step(&self) -> String {
        if self.uncertain() {
            return "Check the provider dashboard before another test. No retry is automatic.".into();
        }
        if let Some(problem) = self.problem.or_else(|| self.evidence.as_ref()?.problem) {
            return problem.to_string();
        }
        match self.phase {
            Phase::Idle => "Choose a platform and inspect this project's build.",
            Phase::Checking | Phase::Running | Phase::Stopping => "Check status again. Do not start a second test.",
            Phase::Busy => "Finish the active request first.",
            Phase::Devices if self.devices.is_empty() => "No physical device was found. Check the platform and plan.",
            Phase::Devices => "Choose an exact phone and OS version from this list.",
            Phase::Inspected => "List devices, then propose one launch check.",
            Phase::AwaitingApproval => "Ask the user to open App test in the sidebar and review this exact request.",
            Phase::Finished => "Report the visibility result and session release separately.",
            Phase::Declined => "The user declined. Do not resubmit it.",
            Phase::Expired => "Review the project, account and build before proposing a new check.",
            Phase::Blocked => "Check the selected workspace and account.",
        }
        .to_owned()
    }

    fn uncertain(&self) -> bool {
        self.evidence
            .as_ref()
            .is_some_and(|e| e.release == Release::Unknown || e.transfer == Transfer::Unknown)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Decline,
    Stop,
    Acknowledge,
}

/// The ticket is for the host decision UI, never the agent tool.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub ticket: String,
    pub status: Status,
}

fn valid_evidence(evidence: &Evidence, reuse: bool) -> bool {
    if evidence.release == Release::Unknown && evidence.transfer == Transfer::Unknown {
        return evidence.outcome == Outcome::Unknown
            && evidence.duration_seconds.is_none()
            && evidence.problem == Some(Problem::Unknown);
    }
    if matches!(evidence.transfer, Transfer::Uploaded | Transfer::Unknown) && reuse
        || evidence.transfer == Transfer::Reused && !reuse
        || evidence.duration_seconds.is_some() && evidence.release != Release::Confirmed
    {
        return false;
    }
    if evidence.release != Release::NoSession && matches!(evidence.transfer, Transfer::None | Transfer::Unknown) {
        return false;
    }
    match evidence.outcome {
        Outcome::Visible | Outcome::NotVisible | Outcome::Mismatch => {
            evidence.release == Release::Confirmed && evidence.problem.is_none()
        }
        Outcome::NotStarted => evidence.release == Release::NoSession && evidence.problem.is_some(),
        Outcome::Canceled => evidence.problem == Some(Problem::Canceled),
        Outcome::Unknown => evidence.release != Release::NoSession,
    }
}

impl Review {
    /// Validate every display field before presenting a remote approval.
    #[must_use]
    pub fn valid(&self) -> bool {
        let status = &self.status;
        let (Some(build), Some(check)) = (&status.build, &status.check) else {
            return false;
        };
        let hex = |text: &str, length| text.len() == length && text.bytes().all(|c| c.is_ascii_hexdigit());
        hex(&self.ticket, 32)
            && super::super::valid_name(&build.project)
            && super::super::valid_name(&build.identifier)
            && build.identifier.contains('.')
            && hex(&build.revision, 40)
            && hex(&build.sha256, 64)
            && (1..=512 * 1024 * 1024).contains(&build.bytes)
            && check.valid()
            && build.package.platform() == check.platform
            && status.devices.is_empty()
            && status.problem.is_none()
            && match status.phase {
                Phase::AwaitingApproval | Phase::Running | Phase::Stopping => status.evidence.is_none(),
                Phase::Finished => status
                    .evidence
                    .as_ref()
                    .is_some_and(|e| valid_evidence(e, status.reuse)),
                _ => false,
            }
    }
}

#[derive(PartialEq, Eq)]
struct Owner {
    local_id: String,
    id: WorkspaceId,
    root: PathBuf,
    generation: u64,
}

impl Owner {
    fn current(&self, board: &Board, credentials: &CredentialWorkbench) -> bool {
        self.generation == credentials.generation()
            && board.workspace(self.id).is_some_and(|workspace| {
                workspace.local_id == self.local_id
                    && workspace.remote_workspace.is_none()
                    && workspace.place.is_local()
                    && !workspace.transient
                    && workspace.cwd.as_ref() == Some(&self.root)
            })
    }

    fn resolve(board: &Board, id: WorkspaceId, credentials: &CredentialWorkbench) -> Option<Self> {
        let workspace = board.workspace(id)?;
        if workspace.remote_workspace.is_some() || !workspace.place.is_local() || workspace.transient {
            return None;
        }
        let root = workspace.cwd.clone().filter(|p| p.is_absolute())?;
        Some(Self {
            local_id: workspace.local_id.clone(),
            id,
            root,
            generation: credentials.generation(),
        })
    }
}

enum Reply {
    Checked(Build),
    Phones(Vec<Phone>),
    Proposed(Build, Check),
    Ran(ResultAndUpload),
}

struct Task {
    canceled: Arc<AtomicBool>,
    answers: Receiver<Result<Reply, Problem>>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Desk {
    work: BackgroundWork,
    entry: Option<Entry>,
}

struct Entry {
    owner: Owner,
    view: Review,
    changed: Instant,
    upload: Option<Upload>,
    task: Option<Task>,
}

impl Entry {
    fn new(owner: Owner) -> Self {
        Self {
            owner,
            view: Review {
                ticket: String::new(),
                status: Status::new(Phase::Idle),
            },
            changed: Instant::now(),
            upload: None,
            task: None,
        }
    }

    fn display(&mut self, status: Status) {
        self.view = Review {
            ticket: uuid::Uuid::new_v4().simple().to_string(),
            status,
        };
        self.changed = Instant::now();
    }

    fn busy(&self) -> bool {
        self.task.is_some() || self.view.status.phase == Phase::AwaitingApproval || self.view.status.uncertain()
    }

    fn schedule(
        &mut self,
        work: &BackgroundWork,
        phase: Phase,
        action: impl FnOnce(&AtomicBool) -> Result<Reply, Problem> + Send + 'static,
    ) {
        let canceled = Arc::new(AtomicBool::new(false));
        let flag = canceled.clone();
        let (sender, answers) = mpsc::channel();
        if work
            .spawn(WorkSource::Coordination, "app-test", move |ticket| {
                let _ = sender.send(action(&flag));
                ticket.finish_quiet();
            })
            .is_err()
        {
            self.display(Status::blocked(Problem::Unknown));
            return;
        }
        self.task = Some(Task { canceled, answers });
        if phase == Phase::Running {
            self.view.status.phase = phase;
            self.view.ticket = uuid::Uuid::new_v4().simple().to_string();
        } else {
            self.display(Status::new(phase));
        }
    }

    fn begin(&mut self, work: &BackgroundWork, command: Command, credentials: &CredentialWorkbench) {
        let root = self.owner.root.clone();
        let account = match command {
            Command::Propose { .. } | Command::Devices { .. } => Account::capture(credentials),
            _ => Err(Problem::Invalid),
        };
        self.schedule(work, Phase::Checking, move |canceled| {
            super::active(canceled)?;
            let inspect = |p| {
                CheckedBuild::open(&root, p)
                    .map(|build| build.info().clone())
                    .map_err(Problem::Build)
            };
            match command {
                Command::Inspect { platform } => Ok(Reply::Checked(inspect(platform)?)),
                Command::Devices { platform } => Ok(Reply::Phones(account?.devices(platform)?)),
                Command::Propose { check } if check.valid() => {
                    let build = inspect(check.platform)?;
                    super::active(canceled)?;
                    let account = account?;
                    super::available(&account.cloud, &check)?;
                    Ok(Reply::Proposed(build, check))
                }
                _ => Err(Problem::Invalid),
            }
        });
    }

    fn apply(&mut self, answer: Result<Reply, Problem>) {
        let status = match answer {
            Ok(Reply::Checked(build)) => Status {
                build: Some(build),
                ..Status::new(Phase::Inspected)
            },
            Ok(Reply::Phones(devices)) => Status {
                devices,
                ..Status::new(Phase::Devices)
            },
            Ok(Reply::Proposed(build, check)) => Status {
                reuse: self
                    .upload
                    .as_ref()
                    .is_some_and(|token| token.matches(&build, self.owner.generation)),
                build: Some(build),
                check: Some(check),
                ..Status::new(Phase::AwaitingApproval)
            },
            Ok(Reply::Ran(result)) => {
                self.upload = result.upload;
                Status {
                    evidence: Some(result.evidence),
                    phase: Phase::Finished,
                    ..self.view.status.clone()
                }
            }
            Err(_) if matches!(self.view.status.phase, Phase::Running | Phase::Stopping) => {
                let evidence = Evidence {
                    outcome: Outcome::Unknown,
                    release: Release::Unknown,
                    transfer: Transfer::Unknown,
                    problem: Some(Problem::Unknown),
                    duration_seconds: None,
                };
                Status {
                    evidence: Some(evidence),
                    phase: Phase::Finished,
                    ..self.view.status.clone()
                }
            }
            Err(problem) => Status::blocked(problem),
        };
        self.display(status);
    }

    fn cancel(&mut self) {
        if let Some(task) = &self.task {
            task.canceled.store(true, Ordering::Release);
            if self.view.status.phase != Phase::Stopping {
                self.view.ticket = uuid::Uuid::new_v4().simple().to_string();
                self.view.status.phase = Phase::Stopping;
            }
        }
    }

    fn approve(&mut self, work: &BackgroundWork, credentials: &CredentialWorkbench) -> Result<(), Problem> {
        let status = &self.view.status;
        let reuse = if status.reuse {
            Some(self.upload.clone().ok_or(Problem::Changed)?)
        } else {
            None
        };
        let approval = Approval::new(
            status.build.clone().ok_or(Problem::Changed)?,
            status.check.clone().ok_or(Problem::Changed)?,
            self.owner.generation,
            reuse,
        )?;
        let account = Account::capture(credentials)?;
        let root = self.owner.root.clone();
        self.upload = None;
        self.schedule(work, Phase::Running, move |canceled| {
            Ok(Reply::Ran(account.run(&root, approval, canceled)))
        });
        Ok(())
    }
}

impl Desk {
    #[must_use]
    pub fn working(&self) -> bool {
        self.entry.as_ref().is_some_and(|entry| entry.task.is_some())
    }

    /// The local owner or a full, direct subscriber can see the current request.
    #[must_use]
    pub fn review(&self) -> Option<&Review> {
        self.entry
            .as_ref()
            .map(|entry| &entry.view)
            .filter(|r| r.status.check.is_some() && r.status.build.is_some())
    }

    /// Poll from the host loop and just before a read or a decision. Dropped
    /// callers cannot replace an in-flight job or hide an unknown release.
    pub fn poll(&mut self, board: &Board, credentials: &CredentialWorkbench) -> bool {
        let Some(entry) = &mut self.entry else {
            return false;
        };
        let same = entry.owner.current(board, credentials);
        if !same {
            entry.upload = None;
            if entry.task.is_some() && matches!(entry.view.status.phase, Phase::Running | Phase::Stopping) {
                entry.cancel();
            } else if !entry.view.status.uncertain() {
                self.entry = None;
                return true;
            }
        }
        if entry.view.status.phase == Phase::AwaitingApproval && entry.changed.elapsed() > Duration::from_secs(300) {
            entry.display(Status::new(Phase::Expired));
            return true;
        }
        let Some(task) = &entry.task else {
            return false;
        };
        let response = match task.answers.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err(Problem::Unknown),
        };
        entry.task = None;
        entry.apply(response);
        if !same {
            entry.upload = None;
            if !entry.view.status.uncertain() {
                self.entry = None;
            }
        }
        true
    }

    /// The caller has already been resolved against the live host and board.
    pub fn request(
        &mut self,
        board: &Board,
        id: WorkspaceId,
        credentials: &CredentialWorkbench,
        command: Command,
    ) -> Status {
        self.poll(board, credentials);
        let Some(owner) = Owner::resolve(board, id, credentials) else {
            return Status::blocked(Problem::Build(super::BuildError::NoProject));
        };
        if let Some(entry) = &self.entry {
            if matches!(command, Command::Status {}) && entry.owner == owner {
                return entry.view.status.clone();
            }
            if entry.busy() {
                return Status::new(Phase::Busy);
            }
        }
        if matches!(command, Command::Status {}) {
            return Status::new(Phase::Idle);
        }
        if self.work.in_flight() > 0 {
            return Status::new(Phase::Busy);
        }
        if self.entry.as_ref().is_some_and(|entry| entry.owner != owner) {
            self.entry = None;
        }
        let entry = self.entry.get_or_insert_with(|| Entry::new(owner));
        entry.begin(&self.work, command, credentials);
        entry.view.status.clone()
    }

    /// # Errors
    /// A stale ticket, different owner, expired request or unsupported decision.
    pub fn decide(
        &mut self,
        board: &Board,
        credentials: &CredentialWorkbench,
        ticket: &str,
        decision: Decision,
    ) -> Result<(), Problem> {
        self.poll(board, credentials);
        let entry = self
            .entry
            .as_mut()
            .filter(|e| e.view.ticket == ticket)
            .ok_or(Problem::Changed)?;
        match (entry.view.status.phase, decision) {
            (Phase::AwaitingApproval, Decision::Allow) => entry.approve(&self.work, credentials)?,
            (Phase::AwaitingApproval, Decision::Decline) => entry.display(Status::new(Phase::Declined)),
            (Phase::Running, Decision::Stop) => entry.cancel(),
            (Phase::Finished, Decision::Acknowledge) if entry.view.status.uncertain() => {
                entry.upload = None;
                entry.display(Status::new(Phase::Idle));
            }
            _ => return Err(Problem::Changed),
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) use tests::proposal as app_test_proposal;

#[cfg(test)]
mod tests;
