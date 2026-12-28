//! Private host coordination for the public native Device panel lifecycle.
use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};

use super::mcp_input::{deserialize_option_object_or_json_string, flat_tagged_enum_schema};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
pub use super::queue::{has_pending_browser_screenshot, has_pending_browser_screenshot_at};

/// Host coordination commands. Input belongs to the standalone device API.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum Operation {
    /// Create in the calling agent's workspace. Returns immediately; inspect for image readiness.
    Create {
        /// Numeric loopback address and nonzero port of the VNC server, as seen
        /// from this machine or, with `ssh`, from that SSH host.
        endpoint: String,
        /// Optional labels supplied by the session creator, not verified by VNC.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_option_object_or_json_string"
        )]
        identity: Option<DeviceIdentity>,
        /// Reach `endpoint` on another machine's loopback through `ssh -W`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_option_object_or_json_string"
        )]
        ssh: Option<SshRoute>,
    },
    /// Ask for one locally approved, non-persistent desktop over direct SSH.
    Desktop {
        #[serde(deserialize_with = "super::mcp_input::deserialize_object_or_json_string")]
        ssh: SshRoute,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_option_object_or_json_string"
        )]
        identity: Option<DeviceIdentity>,
        /// Ask for input permission. Viewers still opt in. Defaults to false.
        #[serde(default)]
        request_control: bool,
    },
    /// Request a non-persistent desktop through an administrator-provisioned route.
    ManagedDesktop {
        /// Exact managed target alias registered on this Home.
        #[serde(with = "managed_target_id")]
        #[schemars(with = "String", length(min = 1, max = 48), pattern("^[a-z0-9][a-z0-9_-]{0,47}$"))]
        target_id: crate::ManagedTargetId,
        #[serde(default)]
        request_control: bool,
    },
    List,
    Inspect {
        panel_id: String,
    },
    /// Capture the latest connected desktop frame without changing navigation or input.
    Screenshot {
        #[serde(flatten)]
        input: ScreenshotInput,
    },
    /// Record the full VNC desktop as private `WebM`. Start requires a connected owned viewer.
    /// Recording continues offscreen and stops on disconnect, after five minutes, or at 256 MiB.
    /// Stop is asynchronous: poll status until active and finalizing are both false.
    Video {
        panel_id: String,
        action: VideoAction,
    },
    Visibility {
        panel_id: String,
        visible: bool,
    },
    /// Bring an owned viewer into view without reconnecting or claiming image readiness.
    Reveal {
        panel_id: String,
    },
    /// Explicitly reconnect, acquiring an unowned (including restored) viewer.
    Reconnect {
        panel_id: String,
    },
    Close {
        panel_id: String,
    },
}

mod managed_target_id {
    use crate::ManagedTargetId;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(id: &ManagedTargetId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(id.as_str())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ManagedTargetId, D::Error> {
        ManagedTargetId::parse(&String::deserialize(deserializer)?)
            .map_err(|_| serde::de::Error::custom("invalid managed desktop target_id"))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VideoAction {
    Start,
    Status,
    Stop,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct VideoRecording {
    /// True while the worker is finishing the file. Do not use the file until false.
    pub finalizing: bool,
    /// Encoder counters, the typed `quality` grade, and the private host-local
    /// file path. Files last until panel close or four subsequent recordings.
    #[schemars(with = "serde_json::Value")]
    pub capture: browserctl_core::BrowserVideoCapture,
}

/// Public native Device input.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(transparent)]
pub struct DevicePanelInput(Operation);

impl DevicePanelInput {
    #[must_use]
    pub fn into_operation(self) -> Operation {
        self.0
    }
}

impl JsonSchema for DevicePanelInput {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("DevicePanelInput")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed(concat!(module_path!(), "::DevicePanelInput"))
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        flat_tagged_enum_schema::<Operation>(generator, "operation")
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotInput {
    pub panel_id: String,
    /// Also request an image copy on the Horizon host's clipboard. Defaults to false.
    #[serde(default)]
    pub copy_to_clipboard: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Screenshot {
    pub panel_id: String,
    /// Private PNG, retained until panel close or eight subsequent captures on this panel.
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    /// The host queued a native clipboard image copy; this is not an OS acknowledgement.
    pub clipboard_requested: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    Stopped,
    Connecting,
    Connected,
    Disconnected,
}

/// An SSH host whose loopback holds the VNC server. Horizon runs `ssh -W`
/// with the host machine's own SSH configuration and keys; the route never
/// carries credentials, identity files or extra arguments.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SshRoute {
    /// Host name, address or SSH config alias. Required.
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// SSH port; omitted means the SSH configuration's or 22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl SshRoute {
    /// A host name is at most 253 characters; aliases and addresses are shorter.
    pub const MAX_HOST_CHARS: usize = 253;
    /// Longer than any login name a system accepts.
    pub const MAX_USER_CHARS: usize = 64;

    /// Trim the labels and keep them to the characters a host name, address,
    /// SSH config alias or user name is made of. `ssh` passes `%h` and `%r`
    /// into shell-executed `ProxyCommand` and `Match exec` lines from the
    /// machine's own configuration, so a label is never allowed to carry
    /// shell metacharacters, options (leading `-`), whitespace or controls,
    /// and each label is bounded in length.
    ///
    /// # Errors
    /// Describes the first rejected field.
    pub fn normalize(&mut self) -> Result<(), String> {
        fn label(value: &str, what: &str, extra: &[char], max_chars: usize) -> Result<String, String> {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(format!("ssh.{what} cannot be empty"));
            }
            if trimmed.len() > max_chars {
                return Err(format!("ssh.{what} must be at most {max_chars} characters"));
            }
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || extra.contains(&c);
            if trimmed.starts_with('-') || !trimmed.chars().all(plain) {
                return Err(format!(
                    "ssh.{what} may only contain letters, digits, '.', '_' and '-'{}, and cannot start with '-'",
                    if extra.is_empty() { "" } else { " (and ':' for IPv6)" }
                ));
            }
            Ok(trimmed.to_owned())
        }
        self.host = label(&self.host, "host", &[':'], Self::MAX_HOST_CHARS)?;
        if let Some(user) = &self.user {
            self.user = Some(label(user, "user", &[], Self::MAX_USER_CHARS)?);
        }
        if self.port == Some(0) {
            return Err("ssh.port must be nonzero".into());
        }
        Ok(())
    }
}

/// Machine details supplied by the session creator; never inferred from loopback.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceIdentity {
    pub machine_name: Option<String>,
    pub hostname: Option<String>,
    pub ip_addresses: Vec<std::net::IpAddr>,
    pub tailscale_name: Option<String>,
}

/// Secret-free facts supplied by the native host, not verified by VNC.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeSessionMetadata {
    pub session_id: String,
    pub run_id: Option<String>,
    pub model: String,
    pub os: String,
    pub form: String,
    pub provider: String,
    /// One-based matrix lane, independent of allocation order.
    pub lane: usize,
    pub lanes: usize,
    pub app: String,
    pub build_sha256: String,
    pub recipe: Option<String>,
    pub step: Option<String>,
    pub recipes: Vec<NativeRecipeResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeRecipeResult {
    pub recipe: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
}

impl NativeRecipeResult {
    #[must_use]
    pub fn status_label(&self) -> &'static str {
        if self.blocked {
            "BLOCKED"
        } else if self.passed {
            "PASS"
        } else {
            "FAIL"
        }
    }
}

impl NativeSessionMetadata {
    const PREFIX: &str = "horizon-native-session-v1:";
    pub const MAX_WIRE_BYTES: usize = 64 * 1024;

    /// Reserved RFB `ServerCutText` envelope; never copied to the OS clipboard.
    #[must_use]
    pub fn wire_text(&self) -> Option<String> {
        let json = serde_json::to_string(self).ok()?;
        let text = format!("{}{json}", Self::PREFIX);
        Self::from_wire_text(&text).map(|_| text)
    }

    /// Ignore clipboard text, unknown versions and malformed or oversized metadata.
    #[must_use]
    pub fn from_wire_text(text: &str) -> Option<Self> {
        if text.len() > Self::MAX_WIRE_BYTES {
            return None;
        }
        let value: Self = serde_json::from_str(text.strip_prefix(Self::PREFIX)?).ok()?;
        let plain = |s: &str| {
            !s.is_empty() && s.chars().count() <= 256 && s.chars().all(|c|
            !c.is_control() && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        };
        if value.lane == 0
            || value.lane > value.lanes
            || value.lanes > 32
            || value.recipes.len() > 128
            || ![
                &value.session_id,
                &value.model,
                &value.os,
                &value.form,
                &value.provider,
                &value.app,
            ]
            .into_iter()
            .all(|s| plain(s))
            || ![&value.run_id, &value.recipe, &value.step]
                .into_iter()
                .flatten()
                .all(|s| plain(s))
            || !value
                .recipes
                .iter()
                .all(|r| plain(&r.recipe) && !(r.blocked && r.passed))
            || value.build_sha256.len() != 64
            || !value.build_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        Some(value)
    }
}

/// Why a viewer's transport failed, when Horizon can name the cause. The
/// `code` is what a caller branches on; `connection_error` keeps the text that
/// a person reads. No operation trusts a host key, and Horizon accepts none
/// from a caller.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ConnectionFailure {
    pub code: ConnectionFailureCode,
    /// The SSH host whose key was refused, when this failure is a host key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_host_key: Option<SshHostKeyFailure>,
    /// What a person can do next. It names no key to accept and no ssh option.
    pub action: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionFailureCode {
    /// ssh holds no `known_hosts` entry for this host, so it refuses the
    /// tunnel. A person must verify and add the host key before a viewer can
    /// connect.
    HostNotTrusted,
    /// `known_hosts` holds a different key for this host. A changed host key
    /// is a verification failure that a person investigates out of band.
    HostKeyChanged,
}

/// The SSH host whose host key ssh refused.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct SshHostKeyFailure {
    /// The host as the viewer's ssh route named it.
    pub host: String,
    /// The SSH port the route named; omitted leaves it to the SSH configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The key the host presented to an unauthenticated probe. Observing a key
    /// is not trust: compare the fingerprint with the machine out of band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<ObservedSshHostKey>,
}

/// A host key that a probe observed. Nothing is written to `known_hosts`.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ObservedSshHostKey {
    /// The SSH key algorithm, for example `ssh-ed25519`.
    pub key_type: String,
    /// The fingerprint in the form `ssh-keygen -lf` prints.
    pub sha256: String,
}

/// Details observed on this VNC connection, not persisted machine identity.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(default)]
pub struct DeviceServerDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session: Option<NativeSessionMetadata>,
    pub name: Option<String>,
    pub desktop_size: Option<[usize; 2]>,
}

/// Mirror status of a watched device panel as its home reports it.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct DeviceMirror {
    pub watchers: u32,
    /// Short display name of the picture format, for example `H.264` or `JPEG`.
    pub picture_format: String,
    /// Plain text reason when the format is JPEG; absent for H.264.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DeviceMirror {
    /// Build a device mirror status from a home picture snapshot entry.
    #[must_use]
    pub fn from_home_picture(picture: &crate::sync::HomePanelPicture) -> Self {
        Self {
            watchers: picture.watchers(),
            picture_format: picture.format().label().to_string(),
            reason: picture.jpeg_reason().map(|reason| reason.description().to_string()),
        }
    }
}

/// Host observation, separate from request dispatch or VNC handshake success.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct PanelState {
    pub panel_id: String,
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<DeviceIdentity>,
    /// The SSH host `endpoint` is reached through, when tunnelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshRoute>,
    #[serde(default)]
    pub server: DeviceServerDetails,
    pub visible: bool,
    pub owned_by_caller: bool,
    pub connection: Connection,
    pub connection_error: Option<String>,
    /// Typed cause of a failed connection; absent when Horizon cannot name one.
    /// A `host_not_trusted` or `host_key_changed` code needs a person, not a retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_failure: Option<ConnectionFailure>,
    /// Absent on older hosts; lack of diagnostics is not proof of a stalled stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Diagnostics>,
    /// Home-side Device Sync mirror status while at least one away device watches this panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<DeviceMirror>,
    #[serde(flatten)]
    pub image: ImageEvidence,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Stopped,
    Connecting,
    Disconnected,
    Hidden,
    NotRendered,
    AwaitingFrame,
    Clipped,
    Displayed,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Diagnostics {
    pub observed_at_millis: i64,
    pub connection_generation: u64,
    pub presentation: Presentation,
    /// Legacy pause signal. Current viewers keep sampling while hidden or off canvas.
    pub sampling_paused: bool,
    /// Decoded frames, independent of texture uploads and rendering.
    pub decoded_frame_sequence: u64,
    pub last_decoded_age_millis: Option<u64>,
    /// Last received-frame texture submission; repainting retained pixels does not refresh it.
    #[serde(default)]
    pub last_uploaded_age_millis: Option<u64>,
    pub last_displayed_age_millis: Option<u64>,
    /// Last completed host pass, separate from transport and actual image evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostPresentation>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostViewport {
    Root,
    Detached,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostExclusion {
    Hidden,
    OtherPanelFullscreen,
    OutsideCanvas,
    HostOverlay,
    DetachedViewportNotRendered,
    Unclassified,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
pub struct HostCanvas {
    pub pan_offset: [f32; 2],
    pub zoom: f32,
    /// Canvas bounds [left, top, right, bottom] in viewport points.
    pub rect: [f32; 4],
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct HostPresentation {
    pub observed_at_millis: i64,
    pub viewport: HostViewport,
    /// Why the host omitted this viewer, if known. None does not prove an image.
    pub exclusion: Option<HostExclusion>,
    pub canvas: Option<HostCanvas>,
    /// Navigation after panel rendering may already have changed the next view.
    pub canvas_after_pass: Option<HostCanvas>,
    /// Viewport-local egui pass number, not a platform presentation counter.
    pub ui_pass: u64,
    /// `will_discard` sampled at UI callback completion, before end-pass plugins.
    pub discarded: bool,
    /// Changes to the observed viewport/canvas, not an attribution to an actor.
    pub view_revision: u64,
    pub reveal_requests: u64,
    /// Most recent request applied to the canvas; dispatch alone is not application.
    pub applied_reveal_request: u64,
    /// Current view differs from the applied reveal; moving away and back resets it.
    /// None until both an applied reveal and a subsequent canvas observation exist.
    pub view_changed_since_reveal: Option<bool>,
}

/// Reception, upload and completed-frame presentation evidence for one connection.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct ImageEvidence {
    /// A decoded image was uploaded in this connection; may be stale after disconnect.
    pub image_received: bool,
    /// The most recent completed UI frame painted the connected image.
    pub image_displayed: bool,
    pub frame_sequence: u64,
    /// Worker-published image updates, including while hidden; not a heartbeat.
    #[serde(default)]
    pub received_frame_sequence: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
#[schemars(extend("type" = "object"))]
pub enum Outcome {
    Panels { panels: Vec<PanelState> },
    Screenshot { capture: Screenshot },
    Video { recording: VideoRecording },
    Closed { panel_id: String },
    Failed { code: String, message: String },
}

impl Outcome {
    #[must_use]
    pub fn failed(code: &str, message: &str) -> Self {
        Self::Failed {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub operation: Operation,
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: Outcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/device-panel-requests")
}
fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

/// Queue a bounded request. Only Horizon-injected identities may use this API.
/// # Errors
/// Rejects missing host identity, invalid actors, full queues and storage failures.
pub fn enqueue(identity: AgentIdentity<'_>, operation: Operation, timeout: Duration) -> io::Result<Request> {
    enqueue_at(BrowserRuntimePaths::resolve().root(), identity, operation, timeout)
}

/// Queue a request under an explicit runtime root.
///
/// # Errors
/// Rejects missing host identity, invalid actors, full queues and storage failures.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: Operation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    let host = identity.host_instance.filter(|host| valid_host_instance(host));
    if !identity.workspace_scoped() || host.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "device_panel requires an agent launched inside Horizon with its host identity",
        ));
    }
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Device panel request queue is full",
        ));
    }
    let request = Request {
        request_id: browserctl_core::new_action_id(),
        actor: identity.actor.into(),
        host_instance: host.unwrap_or_default().into(),
        deadline_at_millis: now_millis().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
        operation,
    };
    write_private_json(&path(root, &request.request_id, "request"), &request)?;
    Ok(request)
}

/// Whether this host has a request waiting. Does not claim or remove it.
///
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending(host: &str) -> io::Result<bool> {
    has_pending_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`has_pending`], against an explicit runtime root.
///
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests are ignored.
pub fn has_pending_at(root: &Path, host: &str) -> io::Result<bool> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(false);
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<Request>(&entry.path()) else {
            continue;
        };
        if request.host_instance == host && entry.path() == path(root, &request.request_id, "request") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Atomically claim only requests addressed to this host. The UI checks live workspace and ownership.
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests cannot block the queue.
pub fn claim(host: &str) -> io::Result<Vec<Request>> {
    claim_at(BrowserRuntimePaths::resolve().root(), host)
}

/// Same as [`claim`], against an explicit runtime root.
///
/// # Errors
/// Returns coordination I/O errors. Malformed individual requests cannot block the queue.
pub fn claim_at(root: &Path, host: &str) -> io::Result<Vec<Request>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    let mut requests = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<Request>(&entry.path()) else {
            continue;
        };
        if request.host_instance != host || entry.path() != path(root, &request.request_id, "request") {
            continue;
        }
        std::fs::remove_file(entry.path())?;
        requests.push(request);
    }
    Ok(requests)
}

/// Publish a host result after checking the current board state.
/// # Errors
/// Returns storage failures; callers must not replay a mutation on failure.
pub fn complete(request: &Request, outcome: Outcome) -> io::Result<()> {
    complete_at(BrowserRuntimePaths::resolve().root(), request, outcome)
}

/// Same as [`complete`], against an explicit runtime root.
///
/// # Errors
/// Returns storage failures; callers must not replay a mutation on failure.
pub fn complete_at(root: &Path, request: &Request, outcome: Outcome) -> io::Result<()> {
    write_private_json(
        &path(root, &request.request_id, "result"),
        &ResultEnvelope {
            actor: request.actor.clone(),
            host_instance: request.host_instance.clone(),
            outcome,
        },
    )
}

/// Consume only a result for the exact requesting actor and host.
/// # Errors
/// Returns storage failures or a mismatched result identity.
pub fn take_result(request: &Request) -> io::Result<Option<Outcome>> {
    take_result_at(BrowserRuntimePaths::resolve().root(), request)
}

/// Same as [`take_result`], against an explicit runtime root.
///
/// # Errors
/// Returns storage failures or a mismatched result identity.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<Outcome>> {
    let path = path(root, &request.request_id, "result");
    let Some(result) = read_json::<ResultEnvelope>(&path)? else {
        return Ok(None);
    };
    if result.actor != request.actor || result.host_instance != request.host_instance {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Device panel result identity mismatch",
        ));
    }
    std::fs::remove_file(path)?;
    Ok(Some(result.outcome))
}

#[cfg(test)]
mod tests;
