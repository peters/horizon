//! Test capacity and project requests. A request can select no path, account,
//! network address or machine. Only the addressed live host can answer.
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
use crate::browser::remote_usage::testing::TestAccess;
use crate::mobile_build::testing::desk::{Command, Status};

/// No credentials, account names, environment variables, or machine overrides.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckInput {}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppInput {
    /// Choose inspect or devices with a platform, propose with a check, or status alone.
    #[serde(deserialize_with = "read_command")]
    pub request: Command,
}

fn read_command<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Command, D::Error> {
    let request = Command::deserialize(input)?;
    if matches!(&request, Command::Propose { check } if !check.valid()) {
        return Err(serde::de::Error::custom(
            "Choose an exact device, OS version and accessibility ID.",
        ));
    }
    Ok(request)
}

#[derive(Serialize, JsonSchema)]
pub struct AppReport {
    pub host: HostState,
    pub status: Option<Box<Status>>,
    pub next_step: String,
}

impl From<Report> for AppReport {
    fn from(report: Report) -> Self {
        let (host, status) = match (report.state, report.app) {
            (HostState::Checked, Some(status)) => (HostState::Checked, Some(status)),
            (HostState::Checked, None) => (HostState::Unavailable, None),
            (state, _) => (state, None),
        };
        let next_step = status
            .as_ref()
            .map_or_else(|| host.next_step().to_owned(), |s| s.next_step());
        Self {
            host,
            status,
            next_step,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    Checked,
    Offline,
    MultipleHosts,
    UseHome,
    Unavailable,
    AccountChanged,
    TimedOut,
}

impl HostState {
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::Checked => {
                "Check the product status. For a native app, call app_test with request.action set to inspect and request.platform set to android or ios. Or run horizon app-test inspect android or horizon app-test inspect ios."
            }
            Self::Offline => "Open the project on a running host and check again.",
            Self::MultipleHosts => "Use a terminal or agent in the intended project.",
            Self::UseHome => "Run the check in an agent or terminal on the selected home.",
            Self::Unavailable => "Start an agent in the intended workspace and check again.",
            Self::AccountChanged => "Check again with the current account.",
            Self::TimedOut => "Reconnect to the host and check again.",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<Box<Status>>,
    pub state: HostState,
    pub checked_at_millis: i64,
    pub products: Vec<TestAccess>,
}

impl Report {
    #[must_use]
    pub fn unavailable(state: HostState) -> Self {
        Self {
            app: None,
            state,
            checked_at_millis: 0,
            products: Vec::new(),
        }
    }

    #[must_use]
    pub fn checked(products: &[TestAccess]) -> Self {
        Self {
            app: None,
            state: HostState::Checked,
            checked_at_millis: now_millis(),
            products: products.to_vec(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<Command>,
    id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    request: Request,
    report: Report,
}

/// The user-facing response. Explanations come from the client binary, never the network.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct Capabilities {
    pub host: HostState,
    pub next_step: &'static str,
    pub checked_at_millis: Option<i64>,
    pub products: Vec<ProductStatus>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct ProductStatus {
    #[serde(flatten)]
    pub status: TestAccess,
    pub next_step: &'static str,
}

impl From<Report> for Capabilities {
    fn from(report: Report) -> Self {
        let checked = report.state == HostState::Checked;
        Self {
            host: report.state,
            next_step: report.state.next_step(),
            checked_at_millis: checked.then_some(report.checked_at_millis),
            products: if checked {
                report
                    .products
                    .into_iter()
                    .map(|status| ProductStatus {
                        next_step: status.next_step(),
                        status,
                    })
                    .collect()
            } else {
                vec![]
            },
        }
    }
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/test-capabilities")
}

#[must_use]
pub fn default_root() -> PathBuf {
    BrowserRuntimePaths::resolve().root().to_path_buf()
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the test request is not for this caller",
    )
}

impl Request {
    pub const MAX_WAITING: usize = MAX_PENDING_REQUESTS;

    fn path(&self, root: &Path, kind: &str) -> PathBuf {
        directory(root).join(format!("{}.{kind}.json", safe_local_id(&self.id)))
    }

    /// # Errors
    /// Requires a live host identity, space in the queue and a writable private runtime directory.
    pub fn enqueue(root: &Path, identity: AgentIdentity<'_>, timeout: Duration) -> io::Result<Self> {
        Self::with_app(root, identity, timeout, None)
    }

    /// # Errors
    /// Requires a live host and the same bounded queue as a capacity check.
    pub fn with_app(
        root: &Path,
        identity: AgentIdentity<'_>,
        timeout: Duration,
        app: Option<Command>,
    ) -> io::Result<Self> {
        if matches!(&app,Some(Command::Propose{check}) if !check.valid()) {
            return Err(mismatch());
        }
        validate_actor(identity.actor)?;
        let host_instance = identity
            .host_instance
            .filter(|host| valid_host_instance(host))
            .ok_or_else(mismatch)?;
        let dir = directory(root);
        std::fs::create_dir_all(&dir)?;
        let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
        prune_at(&dir)?;
        if request_count(&dir)? >= MAX_PENDING_REQUESTS {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        let request = Self {
            app,
            id: browserctl_core::new_action_id(),
            actor: identity.actor.to_owned(),
            host_instance: host_instance.into(),
            deadline_at_millis: now_millis().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
        };
        write_private_json(&request.path(root, "request"), &request)?;
        Ok(request)
    }

    /// # Errors
    /// Returns an error if the coordination directory cannot be read or locked.
    pub fn claim(root: &Path, host: &str) -> io::Result<Vec<Self>> {
        let dir = directory(root);
        if !dir.is_dir() {
            return Ok(vec![]);
        }
        let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
        let mut claimed = vec![];
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().ends_with(".request.json")
                || !entry.file_type()?.is_file()
                || entry.metadata()?.len() > 4096
            {
                continue;
            }
            let Ok(Some(request)) = read_json::<Request>(&entry.path()) else {
                continue;
            };
            if request.host_instance != host
                || request.id.is_empty()
                || request.id.len() > 128
                || entry.path() != request.path(root, "request")
            {
                continue;
            }
            std::fs::remove_file(entry.path())?;
            if validate_actor(&request.actor).is_ok() && request.deadline_at_millis > now_millis() {
                claimed.push(request);
            }
            if claimed.len() == MAX_PENDING_REQUESTS {
                break;
            }
        }
        Ok(claimed)
    }

    /// # Errors
    /// Returns a file error if the result cannot be written.
    pub fn complete(self, root: &Path, report: Report) -> io::Result<()> {
        if self.deadline_at_millis <= now_millis() {
            return Ok(());
        }
        write_private_json(&self.path(root, "result"), &Answer { request: self, report })
    }

    /// # Errors
    /// Returns a file error or rejects a result for a different request or caller.
    pub fn take(&self, root: &Path) -> io::Result<Option<Report>> {
        let path = self.path(root, "result");
        let Some(answer) = read_json::<Answer>(&path)? else {
            return Ok(None);
        };
        if answer.request != *self {
            return Err(mismatch());
        }
        std::fs::remove_file(path)?;
        Ok(Some(answer.report))
    }

    /// # Errors
    /// Returns a file error or rejects a request from a different caller.
    pub fn cancel(&self, root: &Path) -> io::Result<()> {
        let dir = directory(root);
        if !dir.is_dir() {
            return Ok(());
        }
        let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
        let path = self.path(root, "request");
        let Some(request) = read_json::<Request>(&path)? else {
            return Ok(());
        };
        if request != *self {
            return Err(mismatch());
        }
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "0123456789abcdef0123456789abcdef";
    const OTHER: &str = "0123456789abcdef0123456789abcdee";

    #[test]
    fn app_test_requires_a_project_reply_from_the_current_host() {
        use crate::mobile_build::testing::desk::Phase;
        let empty = AppReport::from(Report::checked(&[]));
        assert_eq!(empty.host, HostState::Unavailable);
        assert!(empty.status.is_none());
        let mut reply = Report::checked(&[]);
        reply.app = Some(Box::new(Status {
            phase: Phase::AwaitingApproval,
            build: None,
            check: None,
            reuse: false,
            devices: Vec::new(),
            evidence: None,
            problem: None,
        }));
        let current = AppReport::from(reply.clone());
        assert!(current.next_step.contains("App test"));
        assert_eq!(current.status, reply.app);
        reply.state = HostState::AccountChanged;
        let stale = AppReport::from(reply);
        assert_eq!(stale.next_step, HostState::AccountChanged.next_step());
        assert!(stale.status.is_none());
    }

    #[test]
    fn only_the_addressed_host_and_caller_reach_a_check() {
        let temp = tempfile::tempdir().expect("private home");
        let root = temp.path();
        let identity = || AgentIdentity::new("agent", Some(HOST));
        let request = Request::enqueue(root, identity(), Duration::from_secs(30)).expect("enqueue");
        assert!(Request::claim(root, OTHER).expect("other host").is_empty());
        let mut wrong = request.clone();
        wrong.actor = "different".to_owned();
        assert!(wrong.cancel(root).is_err());
        let requests = Request::claim(root, HOST).expect("host");
        assert_eq!(requests, vec![request.clone()]);
        requests[0]
            .clone()
            .complete(root, Report::unavailable(HostState::AccountChanged))
            .expect("publish");
        assert!(wrong.take(root).is_err());
        assert_eq!(
            request.take(root).expect("answer").expect("present").state,
            HostState::AccountChanged
        );
        assert!(request.take(root).expect("consumed").is_none());
        Request::enqueue(root, identity(), Duration::ZERO).expect("expired");
        let cancelled = Request::enqueue(root, identity(), Duration::from_secs(30)).expect("new");
        cancelled.cancel(root).expect("cancel");
        assert!(Request::claim(root, HOST).expect("no checks").is_empty());
    }
}
