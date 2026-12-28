#![forbid(unsafe_code)]

//! Multi-node binary WebSocket and SQLite persistence hub for Horizon Sync v2.
//!
//! ```
//! use std::path::PathBuf;
//! use horizon_hub::{DEFAULT_HUB_PORT, HubConfig};
//!
//! let cfg = HubConfig::loopback_default(PathBuf::from("hub.sqlite"));
//! assert_eq!(cfg.bind.port(), DEFAULT_HUB_PORT);
//! assert!(cfg.validate().is_ok());
//! ```

mod abr;
mod auth;
mod browser;
mod conversation;
mod device;
mod folder_list;
mod frame_relay;
mod home_settings;
mod network_share;
mod node_health;
mod paired_devices;
mod panel_file;
mod probe;
mod push_target;
mod queue;
pub mod recovery;
mod repo_clone;
mod self_revoke;
mod server;
mod session;
mod store;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use horizon_sync_protocol::{
    DEFAULT_INPUT_TTL_MS, DeviceRole, HELLO_TIMEOUT_MS, MAX_FRAME_BYTES, MAX_LABEL_CHARS, PING_INTERVAL_MS,
    ProtocolValidationError, RetentionPolicy, SILENCE_TIMEOUT_MS, WireCodecError, sanitize_label,
    validate_pairing_code_format, validate_sync_id, validate_token_format,
};
use thiserror::Error;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::{HeaderValue, Request};
use tungstenite::protocol::WebSocketConfig;
use zeroize::Zeroizing;

pub use self::home_settings::HomeSettingsCall;
pub use self::network_share::{NetworkShareStatus, NetworkStream, NetworkStreamOpenError};
pub use self::push_target::{PushTargetCall, PushTargetRequest};
pub use self::self_revoke::{HOME_LOCAL_DEVICE_ID, is_internal_home_publisher};
pub use self::server::{HubHandle, start_hub};
pub use self::store::HubStore;

pub const DEFAULT_HUB_PORT: u16 = 8787;
pub const SYNC_PROBE_PATH: &str = "/sync/probe";
pub const SYNC_PROBE_VERSION: u32 = 1;
pub const DEFAULT_HOME_NAME: &str = "Horizon Home";
pub const DEFAULT_FLUSH_INTERVAL_MS: u64 = 120;
/// Longer than the time that a slow peer needs to empty a full receive queue.
pub const DEFAULT_WRITE_STALL_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_PAIRING_TTL_MS: u64 = 600_000;
pub const MAX_PAIRING_TTL_MS: u64 = 3_600_000;
pub const MAX_ACTIVE_PAIRING_CODES: usize = 32;
pub const MAX_REGISTERED_DEVICES: usize = 128;
pub const MAX_CONCURRENT_SESSIONS: usize = 64;
pub const MAX_HUB_INPUT_TTL_MS: u32 = DEFAULT_INPUT_TTL_MS;
pub const AUTH_RATE_WINDOW_MS: u64 = 10_000;
pub const MAX_AUTH_FAILURES_PER_WINDOW: usize = 20;
pub const DEFAULT_PANEL_FILE_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_PANEL_FILE_RATE_WINDOW_MS: u64 = 60_000;
pub const DEFAULT_PANEL_FILE_MAX_REQUESTS_PER_WINDOW: usize = 20;
pub const DEFAULT_FOLDER_LIST_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_FOLDER_LIST_RATE_WINDOW_MS: u64 = 60_000;
pub const DEFAULT_FOLDER_LIST_MAX_REQUESTS_PER_WINDOW: usize = 30;
pub const DEFAULT_REPO_SEARCH_TIMEOUT_MS: u64 = 10_000;
pub const DEFAULT_REPO_CLONE_PROBE_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_REPO_CLONE_RATE_WINDOW_MS: u64 = 10_000;
pub const DEFAULT_REPO_CLONE_MAX_REQUESTS_PER_WINDOW: usize = 30;
pub const DEFAULT_STORY_FILM_RATE_WINDOW_MS: u64 = 60_000;
pub const DEFAULT_STORY_FILM_MAX_REQUESTS_PER_WINDOW: usize = 240;
pub const MAX_REPO_CLONES_PER_DEVICE: usize = 1;
pub const MAX_REPO_CLONES_PER_NODE: usize = 2;

pub const PAIRING_CODE_HEADER: &str = "X-Horizon-Pairing-Code";
pub const DEVICE_ID_HEADER: &str = "X-Horizon-Device-Id";
pub const DEVICE_NAME_HEADER: &str = "X-Horizon-Device-Name";
pub const DEVICE_TOKEN_HEADER: &str = "X-Horizon-Device-Token";
pub const DEVICE_ROLE_HEADER: &str = "X-Horizon-Device-Role";
pub const NODE_ID_HEADER: &str = "X-Horizon-Node-Id";

#[derive(Debug, Error)]
pub enum HubError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<tungstenite::Error>),
    #[error("wire codec error: {0}")]
    Codec(#[from] WireCodecError),
    #[error("validation error: {0}")]
    Validation(#[from] ProtocolValidationError),
    #[error("authentication failed: {0}")]
    Auth(&'static str),
    #[error("authentication rate limit exceeded")]
    RateLimited,
    #[error("invalid hub configuration: {0}")]
    Config(String),
}

pub type Result<T = ()> = std::result::Result<T, HubError>;

#[derive(Clone, Debug)]
pub struct HubConfig {
    pub bind: SocketAddr,
    pub bind_addrs: Vec<SocketAddr>,
    pub db_path: PathBuf,
    pub home_name: String,
    pub ping_interval: Duration,
    pub silence_timeout: Duration,
    /// Ends a session whose peer still sends, but whose socket accepts no byte.
    pub write_stall_timeout: Duration,
    pub hello_timeout: Duration,
    pub flush_interval: Duration,
    pub retention: RetentionPolicy,
    pub panel_file_timeout: Duration,
    pub panel_file_rate_window: Duration,
    pub panel_file_max_requests_per_window: usize,
    pub folder_list_timeout: Duration,
    pub folder_list_rate_window: Duration,
    pub folder_list_max_requests_per_window: usize,
    pub repo_search_timeout: Duration,
    pub repo_clone_probe_timeout: Duration,
    pub repo_clone_rate_window: Duration,
    pub repo_clone_max_requests_per_window: usize,
    pub story_film_rate_window: Duration,
    pub story_film_max_requests_per_window: usize,
    /// Only the embedded home supplies this bounded channel and its own node ID.
    pub home_settings: Option<(String, std::sync::mpsc::SyncSender<HomeSettingsCall>)>,
    /// Only the embedded home supplies this bounded channel for `push-target-v1`.
    pub push_target: Option<(String, std::sync::mpsc::SyncSender<PushTargetCall>)>,
    #[cfg(any(test, feature = "test-support"))]
    pub welcome_capabilities_override: Option<Vec<String>>,
}

impl HubConfig {
    #[must_use]
    pub fn new(bind: SocketAddr, db_path: PathBuf) -> Self {
        Self {
            bind,
            bind_addrs: Vec::new(),
            db_path,
            home_name: String::new(),
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            silence_timeout: Duration::from_millis(SILENCE_TIMEOUT_MS),
            write_stall_timeout: Duration::from_millis(DEFAULT_WRITE_STALL_TIMEOUT_MS),
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            flush_interval: Duration::from_millis(DEFAULT_FLUSH_INTERVAL_MS),
            retention: RetentionPolicy::default(),
            panel_file_timeout: Duration::from_millis(DEFAULT_PANEL_FILE_TIMEOUT_MS),
            panel_file_rate_window: Duration::from_millis(DEFAULT_PANEL_FILE_RATE_WINDOW_MS),
            panel_file_max_requests_per_window: DEFAULT_PANEL_FILE_MAX_REQUESTS_PER_WINDOW,
            folder_list_timeout: Duration::from_millis(DEFAULT_FOLDER_LIST_TIMEOUT_MS),
            folder_list_rate_window: Duration::from_millis(DEFAULT_FOLDER_LIST_RATE_WINDOW_MS),
            folder_list_max_requests_per_window: DEFAULT_FOLDER_LIST_MAX_REQUESTS_PER_WINDOW,
            repo_search_timeout: Duration::from_millis(DEFAULT_REPO_SEARCH_TIMEOUT_MS),
            repo_clone_probe_timeout: Duration::from_millis(DEFAULT_REPO_CLONE_PROBE_TIMEOUT_MS),
            repo_clone_rate_window: Duration::from_millis(DEFAULT_REPO_CLONE_RATE_WINDOW_MS),
            repo_clone_max_requests_per_window: DEFAULT_REPO_CLONE_MAX_REQUESTS_PER_WINDOW,
            story_film_rate_window: Duration::from_millis(DEFAULT_STORY_FILM_RATE_WINDOW_MS),
            story_film_max_requests_per_window: DEFAULT_STORY_FILM_MAX_REQUESTS_PER_WINDOW,
            home_settings: None,
            push_target: None,
            #[cfg(any(test, feature = "test-support"))]
            welcome_capabilities_override: None,
        }
    }

    #[must_use]
    pub fn with_bind_addrs(bind_addrs: Vec<SocketAddr>, db_path: PathBuf) -> Self {
        let primary = bind_addrs
            .first()
            .copied()
            .unwrap_or_else(|| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_HUB_PORT));
        let mut cfg = Self::new(primary, db_path);
        cfg.bind_addrs = bind_addrs;
        cfg
    }

    #[must_use]
    pub fn with_home_name(mut self, home_name: impl Into<String>) -> Self {
        self.home_name = home_name.into();
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_welcome_capabilities_override(mut self, capabilities: Vec<String>) -> Self {
        self.welcome_capabilities_override = Some(capabilities);
        self
    }

    #[must_use]
    pub fn loopback_default(db_path: PathBuf) -> Self {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_HUB_PORT);
        Self::new(addr, db_path)
    }

    /// # Errors
    /// Returns [`HubError::Config`] if timing intervals are zero or `silence_timeout <= ping_interval`.
    pub fn validate(&self) -> Result {
        if self.ping_interval.is_zero()
            || self.write_stall_timeout.is_zero()
            || self.hello_timeout.is_zero()
            || self.flush_interval.is_zero()
            || self.panel_file_timeout.is_zero()
            || self.panel_file_rate_window.is_zero()
            || self.panel_file_max_requests_per_window == 0
            || self.folder_list_timeout.is_zero()
            || self.folder_list_rate_window.is_zero()
            || self.folder_list_max_requests_per_window == 0
            || self.repo_search_timeout.is_zero()
            || self.repo_clone_probe_timeout.is_zero()
            || self.repo_clone_rate_window.is_zero()
            || self.repo_clone_max_requests_per_window == 0
            || self.story_film_rate_window.is_zero()
            || self.story_film_max_requests_per_window == 0
        {
            return Err(HubError::Config("hub intervals must be non-zero".into()));
        }
        (self.silence_timeout > self.ping_interval)
            .then_some(())
            .ok_or_else(|| HubError::Config("silence_timeout must exceed ping_interval".into()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device_id: String,
    pub display_name: String,
    pub role: DeviceRole,
    pub node_id: String,
    pub created_at_ms: u64,
    pub revoked_at_ms: Option<u64>,
    pub last_seen_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubDeviceStatus {
    pub device_id: String,
    pub display_name: String,
    pub role: DeviceRole,
    pub node_id: String,
    pub online: bool,
    pub created_at_ms: u64,
    pub last_seen_ms: u64,
}

pub struct IssuedDevice {
    pub info: DeviceInfo,
    pub bearer_token: Zeroizing<String>,
}

pub struct IssuedPairingCode {
    pub code_id: String,
    pub pairing_code: Zeroizing<String>,
    pub role: DeviceRole,
    pub node_id: String,
    pub expires_at_ms: u64,
}

#[must_use]
pub fn ws_transport_config() -> WebSocketConfig {
    let cap = MAX_FRAME_BYTES.saturating_add(4_096);
    WebSocketConfig::default()
        .max_message_size(Some(cap))
        .max_frame_size(Some(cap))
        .accept_unmasked_frames(false)
}

fn ws_request_with_headers(url: &str, headers: &[(&'static str, &str, bool)]) -> Result<Request<()>> {
    let mut req = url.into_client_request().map_err(Box::new)?;
    for &(name, raw, sensitive) in headers {
        if !raw.is_empty() {
            let mut val = HeaderValue::from_str(raw).map_err(|_| HubError::Config(format!("invalid header {name}")))?;
            val.set_sensitive(sensitive);
            req.headers_mut().insert(name, val);
        }
    }
    Ok(req)
}

/// # Errors
/// Returns [`HubError`] if the URL or bearer token header is invalid.
pub fn build_bearer_ws_request(url: &str, token: &str) -> Result<Request<()>> {
    validate_token_format(token)?;
    ws_request_with_headers(url, &[("Authorization", &format!("Bearer {token}"), true)])
}

/// # Errors
/// Returns [`HubError`] if the URL, pairing code, or device identifier is invalid.
pub fn build_pairing_ws_request(url: &str, code: &str, device_id: &str, display_name: &str) -> Result<Request<()>> {
    build_pairing_ws_request_with_node(url, code, device_id, display_name, "")
}

/// # Errors
/// Returns [`HubError`] if the URL, pairing code, device identifier, or optional node identifier is invalid.
pub fn build_pairing_ws_request_with_node(
    url: &str,
    code: &str,
    device_id: &str,
    display_name: &str,
    node_id: &str,
) -> Result<Request<()>> {
    let _ = validate_pairing_code_format(code)?;
    validate_sync_id(device_id, "device_id")?;
    let trimmed_node = node_id.trim();
    if !trimmed_node.is_empty() {
        validate_sync_id(trimmed_node, "node_id")?;
    }
    let clean = sanitize_label(display_name, MAX_LABEL_CHARS);
    let hdrs = [
        (PAIRING_CODE_HEADER, code.trim_ascii(), true),
        (DEVICE_ID_HEADER, device_id, false),
        (DEVICE_NAME_HEADER, &clean, false),
        (NODE_ID_HEADER, trimmed_node, false),
    ];
    ws_request_with_headers(url, &hdrs)
}

#[must_use]
pub fn recordable_log_target(metadata: &tracing::Metadata<'_>) -> bool {
    let t = metadata.target();
    !(t == "tungstenite" || t.starts_with("tungstenite::"))
}

#[must_use]
pub fn unix_now_ms() -> u64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(ms).unwrap_or(i64::MAX as u64)
}
