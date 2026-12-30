//! Private host coordination queue for the public `notify_person` MCP tool.
//!
//! The MCP server queues a message under `<runtime-root>/runtime/notify-requests/`,
//! the live Horizon host claims it, gives it to the push alerts of its Device
//! Sync home in memory, and writes the answer next to it.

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
use crate::push_alerts::{MAX_QUESTION_LABEL_CHARS, clean_text_bounded};

/// The longest message, in characters. An alert shows no more, so the tool
/// refuses a longer message and the agent can write a shorter one.
pub const MAX_MESSAGE_CHARS: usize = MAX_QUESTION_LABEL_CHARS;

/// Input of the `notify_person` tool.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NotifyInput {
    /// The message, as one short line of plain text without secrets.
    #[schemars(length(min = 1, max = 240))]
    pub message: String,
}

impl NotifyInput {
    /// The message as one clean line.
    ///
    /// # Errors
    /// Returns the answer for a message without visible text or above [`MAX_MESSAGE_CHARS`].
    pub fn validate(&self) -> Result<String, NotifyOutcome> {
        let text = clean_text_bounded(&self.message, MAX_MESSAGE_CHARS + 1);
        if text.is_empty() {
            return Err(NotifyOutcome::refused(
                "empty_message",
                "the message has no visible text",
            ));
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            return Err(NotifyOutcome::refused(
                "message_too_long",
                format!("write the message in at most {MAX_MESSAGE_CHARS} characters"),
            ));
        }
        Ok(text)
    }
}

/// Answer of the `notify_person` tool.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct NotifyOutcome {
    /// Whether the home accepted the message for an alert. It does not prove that the person saw it.
    pub accepted: bool,
    /// Why the home did not accept the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub detail: String,
}

impl NotifyOutcome {
    #[must_use]
    pub fn accepted() -> Self {
        Self {
            accepted: true,
            code: None,
            detail: "The home accepted the message. Quiet hours or the hourly limit can hold it, and a newer message \
                     from this panel then replaces it."
                .into(),
        }
    }

    #[must_use]
    pub fn refused(code: &str, detail: impl Into<String>) -> Self {
        Self {
            accepted: false,
            code: Some(code.into()),
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub input: NotifyInput,
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: NotifyOutcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/notify-requests")
}

fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "notify_person request identity mismatch",
    )
}

/// Queue a bounded `notify_person` request against an explicit runtime root.
///
/// # Errors
/// Rejects missing host identity, invalid actors, full queues, and storage failures.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    input: NotifyInput,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    let Some(host) = identity.host_instance.filter(|host| valid_host_instance(host)) else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "notify_person requires a valid live Horizon host identity",
        ));
    };
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "notify_person request queue is full",
        ));
    }
    let request = Request {
        request_id: browserctl_core::new_action_id(),
        actor: identity.actor.into(),
        host_instance: host.into(),
        deadline_at_millis: now_millis().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
        input,
    };
    write_private_json(&path(root, &request.request_id, "request"), &request)?;
    Ok(request)
}

/// Remove an unclaimed request of the exact caller.
///
/// # Errors
/// Returns coordination I/O errors or a mismatched request identity.
pub fn cancel_at(root: &Path, request: &Request) -> io::Result<()> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(());
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    let file = path(root, &request.request_id, "request");
    let Some(pending) = read_json::<Request>(&file)? else {
        return Ok(());
    };
    if pending.actor != request.actor || pending.host_instance != request.host_instance {
        return Err(mismatch());
    }
    std::fs::remove_file(file)
}

/// The requests that wait for `host`, with their files. The caller holds the queue lock.
fn waiting(root: &Path, host: &str) -> io::Result<Vec<(PathBuf, Request)>> {
    let mut requests = Vec::new();
    for entry in std::fs::read_dir(directory(root))? {
        let file = entry?.path();
        if !file.to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<Request>(&file) else {
            continue;
        };
        if request.host_instance == host && file == path(root, &request.request_id, "request") {
            requests.push((file, request));
        }
    }
    Ok(requests)
}

/// Whether a message waits for this host. Does not claim or remove it.
///
/// # Errors
/// Returns coordination I/O errors.
pub fn has_pending_at(root: &Path, host: &str) -> io::Result<bool> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(false);
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    Ok(!waiting(root, host)?.is_empty())
}

/// Atomically claim only the requests addressed to this host, the oldest first.
///
/// # Errors
/// Returns coordination I/O errors.
pub fn claim_at(root: &Path, host: &str) -> io::Result<Vec<Request>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    let mut requests = Vec::new();
    for (file, request) in waiting(root, host)? {
        std::fs::remove_file(file)?;
        requests.push(request);
    }
    requests.sort_by_key(|request| request.deadline_at_millis);
    Ok(requests)
}

/// Publish the host's answer.
///
/// # Errors
/// Returns storage failures.
pub fn complete_at(root: &Path, request: &Request, outcome: NotifyOutcome) -> io::Result<()> {
    write_private_json(
        &path(root, &request.request_id, "result"),
        &ResultEnvelope {
            actor: request.actor.clone(),
            host_instance: request.host_instance.clone(),
            outcome,
        },
    )
}

/// Consume only an answer for the exact requesting actor and host.
///
/// # Errors
/// Returns storage failures or a mismatched result identity.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<NotifyOutcome>> {
    let file = path(root, &request.request_id, "result");
    let Some(result) = read_json::<ResultEnvelope>(&file)? else {
        return Ok(None);
    };
    if result.actor != request.actor || result.host_instance != request.host_instance {
        return Err(mismatch());
    }
    std::fs::remove_file(file)?;
    Ok(Some(result.outcome))
}

/// The runtime root that the queue functions use by default.
#[must_use]
pub fn default_root() -> PathBuf {
    BrowserRuntimePaths::resolve().root().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "0123456789abcdef0123456789abcdef";
    const TIMEOUT: Duration = Duration::from_secs(10);

    fn input(message: &str) -> NotifyInput {
        NotifyInput {
            message: message.into(),
        }
    }

    #[test]
    fn a_notify_message_becomes_one_clean_line_and_an_empty_or_long_one_is_refused() {
        let code = |message: &str| input(message).validate().expect_err("refused").code;
        assert_eq!(
            input("  Approve the login\n\ton your phone\u{7}").validate().as_deref(),
            Ok("Approve the login on your phone")
        );
        let longest = "å".repeat(MAX_MESSAGE_CHARS);
        assert_eq!(input(&longest).validate().as_deref(), Ok(longest.as_str()));
        assert_eq!(code(&format!("{longest}å")).as_deref(), Some("message_too_long"));
        assert_eq!(code(" \n\u{1b}").as_deref(), Some("empty_message"));
        assert_eq!(MAX_MESSAGE_CHARS, 240, "the schema states this limit");
    }

    #[test]
    fn only_the_addressed_host_claims_a_notify_request_and_only_its_caller_reads_the_answer() {
        let root = tempfile::tempdir().expect("root");
        assert!(!has_pending_at(root.path(), HOST).expect("no queue"));
        let identity = AgentIdentity::new("horizon:agent", Some(HOST));
        let request = enqueue_at(root.path(), identity, input("Look"), TIMEOUT).expect("enqueue");
        assert!(!has_pending_at(root.path(), "other-host").expect("other host"));
        assert_eq!(claim_at(root.path(), "other-host").expect("other host"), []);
        assert!(has_pending_at(root.path(), HOST).expect("host"));
        assert_eq!(claim_at(root.path(), HOST).expect("claim"), vec![request.clone()]);
        assert!(!has_pending_at(root.path(), HOST).expect("claimed"));

        complete_at(root.path(), &request, NotifyOutcome::accepted()).expect("complete");
        let mut stranger = request.clone();
        stranger.actor = "horizon:other".into();
        assert!(take_result_at(root.path(), &stranger).is_err());
        assert_eq!(
            take_result_at(root.path(), &request).expect("result"),
            Some(NotifyOutcome::accepted())
        );
        assert_eq!(take_result_at(root.path(), &request).expect("taken"), None);
    }

    #[test]
    fn a_cancelled_notify_request_leaves_no_text_and_a_full_queue_or_missing_host_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let identity = || AgentIdentity::new("horizon:agent", Some(HOST));
        assert!(enqueue_at(root.path(), AgentIdentity::new("a", None), input("Look"), TIMEOUT).is_err());
        let requests: Vec<_> = (0..MAX_PENDING_REQUESTS)
            .map(|_| enqueue_at(root.path(), identity(), input("Look"), TIMEOUT).expect("enqueue"))
            .collect();
        let full = enqueue_at(root.path(), identity(), input("Look"), TIMEOUT).expect_err("full");
        assert_eq!(full.kind(), io::ErrorKind::WouldBlock);
        for request in &requests {
            cancel_at(root.path(), request).expect("cancel");
        }
        assert_eq!(claim_at(root.path(), HOST).expect("claim"), []);
        assert_eq!(request_count(&directory(root.path())).expect("count"), 0);
    }
}
