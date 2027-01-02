mod agent_model_switch;
mod agent_models;
mod away_pair;
mod browser;
mod cache;
mod capabilities;
mod catalog;
mod client_info;
mod conversation;
mod conversation_file_save;
mod device;
pub mod device_video;
mod discover;
mod folder_list;
mod folder_list_client;
mod frame_jpeg;
mod frame_pacing;
mod home;
mod home_health;
pub mod home_settings;
mod latency;
mod mirror_page_size;
mod mirror_quality;
mod output_coalesce;
pub(crate) mod pairing_link;
mod pairing_qr;
pub(crate) mod panel_file;
mod panel_file_client;
mod panel_file_refuse;
mod panel_file_worker;
pub(crate) mod panel_upload;
mod panel_upload_client;
mod predict;
mod publisher;
pub(crate) mod pull_requests_node;
mod repo_clone_client;
mod repo_clone_node;
mod subscriber;
mod ws_poll;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

pub(crate) use self::agent_model_switch::prefix_chars;
pub use self::agent_model_switch::{
    AgentQuestion, AgentSettingsFile, Confirmation, ModelSwitchPlan, Rejection, SavedSettings, ScreenTally,
    SwitchRefusal, SwitchStep, plan_claude_effort_switch, plan_model_switch, plan_pi_effort_switch,
};
pub(crate) use self::agent_models::split_agy_effort;
pub use self::agent_models::{AgentModelCache, AgentModelReader, MODEL_SWITCH_KINDS};
pub use self::away_pair::{
    AwayPairEndpoint, AwayPairError, AwayPairProgress, AwayPairRequest, AwayPairTarget, AwaySubscriberTiming,
    apply_away_pair, away_pair_progress, away_subscriber_config, friendly_away_error, host_display_label,
    late_home_name, probe_ws_home_name, start_away_pair,
};
pub use self::browser::{
    AwayBrowserPicture, AwayJpegReason, BrowserPictureFormat, HomeBrowserPicture, HomeJpegReason, HomePanelPicture,
    SyncBrowserActionSink, SyncBrowserHandle, SyncBrowserLiveFn, SyncBrowserMirrorHandle, browser_action_to_commands,
    browser_command_to_action, browser_video_codec_allows_h264, decode_browser_frame_rgb, match_local_browser_host_ref,
};
pub use self::cache::{SyncInputRecord, SyncSubscriberCache};
pub use self::client_info::{
    PanelFileClientLookup, format_client_version, horizon_build_commit, horizon_client_version,
};
pub(crate) use self::conversation::refused_canonical_path_group;
pub use self::conversation::{
    CONVERSATION_MIN_UPDATE_INTERVAL, DeltaApplyOutcome, MAX_CONVERSATION_REVISION_HISTORY,
    MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL, MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER, RemoteConversationSnapshot,
    RemoteConversationState, RemoteConversationStatus,
};
pub use self::conversation_file_save::*;
pub use self::device::{
    DeviceFrameDecodeError, HomeDevicePicture, SyncDeviceHandle, decode_device_frame_rgb, dispatch_device_action,
};
pub use self::device_video::{
    DeviceVideoError, DeviceVideoLibraryState, OPENH264_LIBRARY_VERSION, OPENH264_VENDOR_HOST, OpenH264LibraryError,
    PINNED_LIBRARIES, PinnedOpenH264Library,
};
pub use self::discover::{
    DEFAULT_PROBE_TIMEOUT, DEFAULT_SYNC_DISCOVERY_PORT, DEFAULT_TAILSCALE_CMD_TIMEOUT, DiscoveredHome, DiscoveryReport,
    MAX_DISCOVERY_CONCURRENCY, MAX_DISCOVERY_PEERS, MAX_PROBE_RESPONSE_BYTES, SYNC_PROBE_PATH, SYNC_PROBE_VERSION,
    SyncHomeDiscovery, TailnetPeer, TailnetSnapshot, discover_tailnet_homes, parse_tailscale_peers_json,
    probe_home_endpoint, probe_peers,
};
pub use self::folder_list::{DEFAULT_FOLDER_LIST_NODE_TIMEOUT, list_home_folder};
pub use self::folder_list_client::{
    DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT, FolderListError, FolderListHandle, FolderListWake, FolderListing,
    FolderListingEntry, MAX_INFLIGHT_FOLDER_LIST_REQUESTS,
};
pub use self::home::{
    DEFAULT_HUB_PORT, DEFAULT_NETWORK_PROXY_PORT, DEFAULT_PAIRING_TTL_MS, HALF_CLOSE_IDLE_TIMEOUT, HOME_DB_FILENAME,
    HOME_LOCAL_DEVICE_ID, HOME_LOCAL_TOKEN_FILENAME, HomePairedDevice, HomePairingCode, HomeTailnetDiscovery,
    HomeTailnetState, HomeTailscaleStatus, MAX_TAILSCALE_STATUS_BYTES, NetworkProxy, NetworkProxyStatus,
    NetworkShareStatus, Socks5HandshakeError, Socks5Reply, Socks5Target, SyncHomeConfig, SyncHomeService,
    TAILSCALE_STATUS_TIMEOUT, TailscaleRecoveryAction, TailscaleRecoveryOutcome, discover_home_tailnet, encode_reply,
    extract_tailscale_auth_url, map_open_error, map_stream_outcome, parse_connect_request, parse_greeting,
    parse_home_tailnet_status, resolve_home_listen_addrs, run_tailscale_recovery, sanitize_tailscale_auth_url,
};
pub use self::home_health::{
    GIB_BYTES, HOME_HEALTH_SAMPLE_INTERVAL, HomeHealthEvaluation, HomeHealthLevel, HomeHealthSampler,
    HomeResourcePressure, evaluate_home_health, format_bytes_human, format_load_avg, format_uptime_short,
};
pub use self::latency::{
    BROWSER_FPS_WINDOW, BrowserPanelFps, HUB_LATENCY_WINDOW, HubLatencyEvent, HubLatencyHistory, HubLatencySample,
    INPUT_LATENCY_WINDOW, InputLatencySnapshot, LATENCY_LOG_INTERVAL, LatencyPercentiles, MAX_INPUT_LATENCY_SAMPLES,
};
pub use self::mirror_page_size::{
    DESKTOP_PAGE_SIZE, HomePageControl, HomePageSize, MirrorPageSize, MirrorPageSizeState, MirrorPageSizeStatus,
    PHONE_PAGE_SIZE, PageSize, PageSizeInputs, PageSizeStep, fit_page_size, page_fits_panel,
};
pub use self::mirror_quality::{MirrorPictureQuality, MirrorWatchRates};
pub use self::pairing_link::{
    MAX_PAIRING_LINK_LEN, PairingLink, PairingLinkError, ParsedPairingInput, format_pairing_link, parse_pairing_input,
    parse_pairing_link,
};
pub use self::pairing_qr::{PAIRING_QR_QUIET_ZONE_MODULES, PairingQrError, PairingQrMatrix};
pub use self::panel_file::PanelFilePolicy;
pub use self::panel_file_client::{FetchedPanelFile, PanelFileFetchError, PanelFileFetchHandle};
pub use self::panel_upload_client::{PanelFileUploadError, PanelFileUploadHandle, PanelUploadFile};
pub use self::predict::{
    EchoPredictor, MAX_PREDICTIONS_PER_PANEL, PREDICT_EXPIRY_P95_MULTIPLIER, PREDICT_LATENCY_THRESHOLD,
    PREDICT_MIN_EXPIRY, PredictGridState, PredictMode, PredictedChar, prediction_expiry, should_show_predictions,
};
pub use self::publisher::{PanelInputHold, PanelInputHoldState};
pub use self::repo_clone_client::*;
pub use self::repo_clone_node::{
    DEFAULT_CLONE_SHUTDOWN_WAIT, DEFAULT_REPO_CLONE_PROBE_TIMEOUT, DEFAULT_REPO_LIST_TTL,
    DEFAULT_WORKSPACE_CREATE_TIMEOUT, MAX_ACTIVE_CLONES, PROGRESS_MIN_INTERVAL, RepoCloneNodeConfig,
    SyncRepoCloneWorkspaceRequest,
};
pub use self::subscriber::{
    AwayPictureBoxSource, AwayPictureContent, AwayPictureContentAction, AwayPictureContentEvent,
    AwayPictureContentTransition, CONVERSATION_FILE_CLIENT_IDLE_TIMEOUT, CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY,
    CONVERSATION_FILE_CLIENT_TOTAL_TIMEOUT, CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT,
    CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT, ConversationFileEvent, ConversationFileFetchError,
    ConversationFileFetchHandle, ConversationFileFetchRequest, ConversationFileWake, ConversationPictureAbortReason,
    ConversationPictureClientHandle, ConversationPictureDelivery, ConversationPictureFetchRequest,
    ConversationPictureRequestRefusal, ConversationPictureResult, DEAD_LINK_PROBE_RTT_MULTIPLIER,
    DEAD_LINK_REASON_MESSAGE, DeadLinkReason, HomeAwayDevice, HomeAwayDevices, HomeHealthWake, MAX_ACK_PROBE_AFTER,
    MAX_OUTBOUND_PICTURE_FRAMES, MAX_SCHEDULE_STEPS, MIN_ACK_PROBE_AFTER, PairedDevicesView, RemoveDeviceProblem,
    ScheduleStep, ScheduleStepStatus, SimulatedLinkRequest, SimulatedLinkStatus, SyncAnswerResult, SyncInputDelivery,
    SyncInputDispatch, SyncInputReceipt, SyncSubmitResult, SyncSubscriber, away_picture_content_transition,
};
pub use crate::config::{
    DeviceMirrorConfig, DeviceMirrorVideoCodec, MAX_SAVED_HOMES, SavedHome, SyncMode, SyncRole, normalize_home_ws_url,
};
pub use crate::device::{SyncDeviceActionSink, SyncDeviceMirrorHandle};
pub use crate::terminal::{MirrorInputKind, SyncMirrorHandle, SyncMirrorInputSink};
pub use horizon_hub::recovery::RecoveryKey;
pub use horizon_netsim::{
    CustomLinkParams, DirectionMeasurement, LinkMeasurements, LinkSpec, NetworkProfile, ProfileName,
};
pub use horizon_sync_protocol::{
    AgentEffortOption as SyncAgentEffortOption, AgentModelCatalog as SyncAgentModelCatalog,
    AgentModelOption as SyncAgentModelOption, AgentModelWait as SyncAgentModelWait,
    AgentModelWaitState as SyncAgentModelWaitState, AgentTurn as SyncAgentTurn, AgentUpdateWait as SyncAgentUpdateWait,
    ArrangeWorkspaceAction as SyncArrangeWorkspaceAction, Attention as SyncAttention, BROWSER_ACTION_MAX_TTL_MS,
    BoardAction as SyncBoardAction, BoardActionKind as SyncBoardActionKind, BoardSummary as SyncBoardSummary,
    BrowserAction as SyncBrowserAction, BrowserActionKind as SyncBrowserActionKind, BrowserEngine as SyncBrowserEngine,
    BrowserFrame as SyncBrowserFrame, BrowserFrameFormat as SyncBrowserFrameFormat,
    BrowserHostRef as SyncBrowserHostRef, BrowserPanelMeta as SyncBrowserPanelMeta,
    BrowserViewportControl as SyncBrowserViewportControl, BrowserWatchTarget as SyncBrowserWatchTarget,
    CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1,
    CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1, CAPABILITY_DEVICE_FRAMES_V1,
    CAPABILITY_DEVICE_VIDEO_V1, CAPABILITY_FOLDER_LIST_V1, CAPABILITY_HOME_MESSAGE_QUEUE_V1,
    CAPABILITY_NODE_PUBLISH_GRANT_V1, CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_V1,
    CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
    CAPABILITY_PANEL_RESTART_V1, CAPABILITY_REPO_CLONE_V1, CLIENT_INFO_INVALID, CLIENT_INFO_UNKNOWN,
    CLIENT_SOFTWARE_DESKTOP, CLIENT_SOFTWARE_HOME, CONVERSATION_PICTURE_MAX_SIDE,
    ClosePanelAction as SyncClosePanelAction, CloseWorkspaceAction as SyncCloseWorkspaceAction,
    ConversationFallbackReason as SyncConversationFallbackReason,
    ConversationPictureFormat as SyncConversationPictureFormat,
    ConversationPictureOutcome as SyncConversationPictureOutcome, CreatePanelAction as SyncCreatePanelAction,
    CreateWorkspaceAction as SyncCreateWorkspaceAction, DEFAULT_DEVICE_ACTION_TTL_MS, DESKTOP_STREAM_PANEL_ID,
    DesktopReach as SyncDesktopReach, DesktopTarget as SyncDesktopTarget, DeviceAction as SyncDeviceAction,
    DeviceActionKind as SyncDeviceActionKind, DeviceFrame as SyncDeviceFrame, DeviceFrameAck as SyncDeviceFrameAck,
    DeviceFrameFormat as SyncDeviceFrameFormat, DeviceKeyAction as SyncDeviceKeyAction,
    DevicePanelMeta as SyncDevicePanelMeta, DevicePointerAction as SyncDevicePointerAction,
    DeviceRole as SyncDeviceRole, DeviceScrollAction as SyncDeviceScrollAction,
    DeviceTextAction as SyncDeviceTextAction, DeviceWatchDemand as SyncDeviceWatchDemand,
    DeviceWatchTarget as SyncDeviceWatchTarget, FitPanelAction as SyncFitPanelAction, FolderEntry as SyncFolderEntry,
    FolderListOutcome as SyncFolderListOutcome, FolderListReply as SyncFolderListReply,
    FolderListRequest as SyncFolderListRequest, HomeHealth, HomeHealth as SyncHomeHealth,
    InputOutcome as SyncInputOutcome, LineLogBatch as SyncLineLogBatch, MAX_CONVERSATION_FILE_BYTES,
    MAX_COORDINATE_MAGNITUDE, MAX_DEVICE_ACTION_TTL_MS, MAX_FOLDER_LIST_ENTRIES, MAX_FOLDER_LIST_RECENT,
    MAX_FOLDER_NAME_BYTES, MAX_HOME_CPU_CORES, MAX_HOME_LOAD_AVG_X100, MAX_LABEL_CHARS, MAX_NODE_QUEUED_TEXT_BYTES,
    MAX_PAIRING_CODE_FAILED_ATTEMPTS, MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, MAX_PANEL_UPLOAD_BYTES,
    MAX_PANEL_UPLOAD_CHUNKS, MAX_PENDING_INPUTS_PER_DEVICE, MachineSessionSummary as SyncMachineSessionSummary,
    MachineSummary as SyncMachineSummary, MessageQueueAction as SyncMessageQueueAction,
    MessageQueueOperation as SyncMessageQueueOperation, MovePanelAction as SyncMovePanelAction,
    MoveWorkspaceAction as SyncMoveWorkspaceAction, NodeHealth, NodeHealth as SyncNodeHealth,
    NodeSummary as SyncNodeSummary, OpenDesktopAction as SyncOpenDesktopAction,
    OpenMachinePanelAction as SyncOpenMachinePanelAction, PAIRING_CODE_ALPHABET, PANEL_FILE_MEDIA_JPEG,
    PANEL_FILE_MEDIA_PNG, PANEL_FILE_UPLOAD_WINDOW, PanelFileChunk as SyncPanelFileChunk,
    PanelFileChunkAck as SyncPanelFileChunkAck, PanelFileDiscard as SyncPanelFileDiscard,
    PanelFileDiscardOutcome as SyncPanelFileDiscardOutcome, PanelFileDiscardReply as SyncPanelFileDiscardReply,
    PanelFileOutcome as SyncPanelFileOutcome, PanelFileRequest as SyncPanelFileRequest, PanelKind as SyncPanelKind,
    PanelMessageQueue as SyncPanelMessageQueue, PanelMirrorState as SyncPanelMirrorState, PanelRef as SyncPanelRef,
    PanelSummary as SyncPanelSummary, PendingRestart as SyncPendingRestart, PromptAction as SyncPromptAction,
    PromptDecision as SyncPromptDecision, QueuedPanelMessage as SyncQueuedPanelMessage,
    RenamePanelAction as SyncRenamePanelAction, RenameWorkspaceAction as SyncRenameWorkspaceAction,
    RepoCloneDestinationState as SyncRepoCloneDestinationState, RepoCloneErrorKind as SyncRepoCloneErrorKind,
    RepoClonePhase as SyncRepoClonePhase, RestartPanelAction as SyncRestartPanelAction,
    RetentionPolicy as SyncRetentionPolicy, SHORT_PAIRING_CODE_CHARS, ScreenSnapshot as SyncScreenSnapshot,
    ScrollbackPageResponse as SyncScrollbackPage, SetAgentModelAction as SyncSetAgentModelAction,
    SetAgentModelWait as SyncSetAgentModelWait, SetBrowserEngineAction as SyncSetBrowserEngineAction,
    WorkspaceLayoutPreset as SyncWorkspaceLayoutPreset, WorkspaceSummary as SyncWorkspaceSummary,
    decode_short_pairing_code, detect_allowed_panel_file_media_type, encode_short_pairing_code,
    format_short_pairing_code, is_desktop_stream_panel, is_direct_desktop_id, limit_queued_text,
    normalize_pairing_code, panel_file_terminal_chunk, sanitize_home_health, sanitize_label,
    validate_pairing_code_format, validate_sync_id, with_kitty_keyboard_flags,
};
use horizon_sync_protocol::{
    DeviceRole, HELLO_TIMEOUT_MS, InputStatus, PING_INTERVAL_MS, ProtocolValidationError, SILENCE_TIMEOUT_MS,
    WireCodecError, validate_token_format,
};
use thiserror::Error;
use tungstenite::{Error as WsErr, error::ProtocolError};
use url::Url;
pub(crate) use ws_poll::{connect_node_ws, connect_sub_ws, next_backoff_delay, send_payload};
use zeroize::Zeroizing;

use crate::terminal::SyncTerminalHandle;

pub type SyncError = SyncPublisherError;
pub(crate) type PubResult<T> = Result<T, SyncPublisherError>;

#[derive(Debug, Error)]
pub enum SyncPublisherError {
    #[error("invalid hub URL: {0}")]
    InvalidUrl(String),
    #[error("invalid publisher timing configuration: {0}")]
    InvalidTiming(&'static str),
    #[error("invalid sync cache: {0}")]
    InvalidCache(String),
    #[error("invalid home service configuration: {0}")]
    HomeConfig(String),
    #[error("Check the live prompt and any earlier input before trying again")]
    PromptUnavailable,
    #[error("sync input outbox is full")]
    OutboxFull,
    #[error(transparent)]
    Validation(#[from] ProtocolValidationError),
    #[error(transparent)]
    Hub(#[from] horizon_hub::HubError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<WsErr>),
    #[error("wire codec error: {0}")]
    Codec(#[from] WireCodecError),
    #[error("hub handshake failed: {0}")]
    Handshake(String),
    #[error("hub HTTP {status}: {message}")]
    HttpRejected { status: u16, message: String },
    #[error("home discovery failed: {0}")]
    Discovery(String),
}

/// Typed subscriber connection failure cause derived without any new hub protocol messages (`SYNC-50`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncConnectionFailure {
    /// Pairing code was rejected by the home or hub (HTTP 401/403 while redeeming a pairing code).
    RefusedPairingCode,
    /// Saved bearer token was rejected by the home or hub (HTTP 401/403 or revocation error).
    RemovedDevice,
    /// Home or hub could not be reached over the network (connect error, DNS, timeout, or early close).
    Unreachable,
    /// Any other configuration, cache, or protocol error.
    Other(String),
}

pub(crate) fn classify_subscriber_failure(err: &SyncError, using_pairing_code: bool) -> SyncConnectionFailure {
    match err {
        SyncPublisherError::HttpRejected { status, .. } if matches!(*status, 401 | 403) => {
            if using_pairing_code {
                SyncConnectionFailure::RefusedPairingCode
            } else {
                SyncConnectionFailure::RemovedDevice
            }
        }
        SyncPublisherError::Io(_) => SyncConnectionFailure::Unreachable,
        SyncPublisherError::WebSocket(ws)
            if matches!(
                ws.as_ref(),
                WsErr::Io(_)
                    | WsErr::ConnectionClosed
                    | WsErr::AlreadyClosed
                    | WsErr::Protocol(ProtocolError::HandshakeIncomplete | ProtocolError::ResetWithoutClosingHandshake)
            ) =>
        {
            SyncConnectionFailure::Unreachable
        }
        SyncPublisherError::Handshake(msg) if msg.contains("timed out") || msg.contains("closed before Welcome") => {
            SyncConnectionFailure::Unreachable
        }
        other => SyncConnectionFailure::Other(other.to_string()),
    }
}

pub(crate) fn classify_protocol_error(code: &str, message: &str) -> SyncConnectionFailure {
    let lower = code.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "unauthorized" | "revoked" | "device_revoked") {
        SyncConnectionFailure::RemovedDevice
    } else {
        SyncConnectionFailure::Other(format!("{code}: {message}"))
    }
}

#[derive(Clone)]
pub struct SyncPublisherConfig {
    pub hub_url: String,
    pub bearer_token: Zeroizing<String>,
    pub device_id: String,
    pub node_id: String,
    pub display_name: String,
    pub color_idx: u32,
    pub ping_interval: Duration,
    pub silence_timeout: Duration,
    pub hello_timeout: Duration,
    pub poll_interval: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    pub stop_on_identity_mismatch: bool,
    pub allow_panel_file_fetch: bool,
    pub panel_file_policy: Option<PanelFilePolicy>,
    /// Optional override for the home folder root used by folder listing (defaults to the OS user home folder).
    pub folder_list_home_dir: Option<PathBuf>,
    /// Optional overrides for the home-side `repo-clone-v1` service (defaults to OS home dir and `PATH` tools).
    pub repo_clone_node: Option<RepoCloneNodeConfig>,
    /// Read the model catalogs of the local coding agents and publish them (a home sets this).
    pub read_agent_models: bool,
    /// Optional pre-populated agent model catalogs used instead of spawning a discovery thread (for deterministic tests).
    pub static_agent_models: Option<Vec<SyncAgentModelCatalog>>,
    /// Home-side VNC device mirroring codec, FPS, height, and CPU budget settings.
    pub device_mirror: DeviceMirrorConfig,
    /// Optional Horizon home root where verified runtime codec libraries are stored.
    pub horizon_root: Option<PathBuf>,
    /// Advertise `conversation-v1` and stream agent conversations to subscribed away devices.
    pub enable_conversation_sync: bool,
    pub client_software: String,
    pub client_version: String,
    pub panel_file_client_lookup: Option<PanelFileClientLookup>,
}

impl fmt::Debug for SyncPublisherConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (u, n) = (&self.hub_url, &self.node_id);
        write!(
            f,
            "SyncPublisherConfig {{ hub_url: {u:?}, node_id: {n:?}, bearer_token: \"[REDACTED]\", .. }}"
        )
    }
}

impl SyncPublisherConfig {
    #[must_use]
    pub fn new(url: &str, token: &str, dev_id: &str, node_id: &str, display_name: &str) -> Self {
        Self {
            hub_url: url.into(),
            bearer_token: Zeroizing::new(token.into()),
            device_id: dev_id.into(),
            node_id: node_id.into(),
            display_name: display_name.into(),
            color_idx: 0,
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            silence_timeout: Duration::from_millis(SILENCE_TIMEOUT_MS),
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            poll_interval: Duration::from_millis(40),
            reconnect_min: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(30),
            stop_on_identity_mismatch: false,
            allow_panel_file_fetch: false,
            panel_file_policy: None,
            folder_list_home_dir: None,
            repo_clone_node: None,
            read_agent_models: false,
            static_agent_models: None,
            device_mirror: DeviceMirrorConfig::default(),
            horizon_root: None,
            enable_conversation_sync: false,
            client_software: CLIENT_SOFTWARE_DESKTOP.into(),
            client_version: horizon_client_version(),
            panel_file_client_lookup: None,
        }
    }

    /// # Errors
    /// Returns [`SyncPublisherError`] when the URL, token, identifiers, or timers are invalid.
    pub fn validate(&self) -> PubResult<()> {
        validate_ws_endpoint_and_timers(
            &self.hub_url,
            self.ping_interval,
            self.silence_timeout,
            self.hello_timeout,
            self.poll_interval,
            self.reconnect_min,
            self.reconnect_max,
        )?;
        validate_token_format(&self.bearer_token)?;
        validate_sync_id(&self.device_id, "device_id")?;
        validate_sync_id(&self.node_id, "node_id")?;
        self.device_mirror
            .validate()
            .map_err(|e| SyncPublisherError::HomeConfig(e.to_string()))?;
        Ok(())
    }
}

#[derive(Clone)]
pub enum SyncSubscriberAuth {
    BearerToken(Zeroizing<String>),
    PairingCode(Zeroizing<String>),
}

impl SyncSubscriberAuth {
    #[must_use]
    pub fn bearer(token: &str) -> Self {
        Self::BearerToken(Zeroizing::new(token.into()))
    }
    #[must_use]
    pub fn pairing_code(code: &str) -> Self {
        Self::PairingCode(Zeroizing::new(code.into()))
    }
}

impl fmt::Debug for SyncSubscriberAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let idx = usize::from(matches!(self, Self::PairingCode(_)));
        write!(f, "{}([REDACTED])", ["BearerToken", "PairingCode"][idx])
    }
}

#[derive(Clone)]
pub struct SyncSubscriberConfig {
    pub hub_url: String,
    pub auth: SyncSubscriberAuth,
    pub cache_path: PathBuf,
    pub device_id: String,
    pub node_id: String,
    pub display_name: String,
    pub role: DeviceRole,
    pub adopt_granted_role: bool,
    pub retention: SyncRetentionPolicy,
    pub initial_catchup_lines: u32,
    pub ping_interval: Duration,
    pub silence_timeout: Duration,
    pub hello_timeout: Duration,
    pub poll_interval: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    /// Optional Horizon home root where verified runtime codec libraries are stored.
    pub horizon_root: Option<PathBuf>,
    /// Run-time codec gate for away-side browser H.264 decoding (`browser_video_codec_allows_h264`).
    pub allow_browser_video_h264: bool,
    /// Advertise `conversation-v1` and subscribe to agent conversations when supported.
    pub enable_conversation_sync: bool,
    pub client_software: String,
    pub client_version: String,
}

impl fmt::Debug for SyncSubscriberConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (u, d, a) = (&self.hub_url, &self.device_id, &self.auth);
        write!(f, "SyncSubscriberConfig({u:?}, {d:?}, {a:?})")
    }
}

impl SyncSubscriberConfig {
    #[must_use]
    pub fn new(url: &str, auth: SyncSubscriberAuth, db: PathBuf, id: &str, name: &str, role: DeviceRole) -> Self {
        Self {
            hub_url: url.into(),
            auth,
            cache_path: db,
            device_id: id.into(),
            node_id: String::new(),
            display_name: name.into(),
            role,
            adopt_granted_role: false,
            retention: SyncRetentionPolicy::default(),
            initial_catchup_lines: 256,
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            silence_timeout: Duration::from_millis(SILENCE_TIMEOUT_MS),
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            poll_interval: Duration::from_millis(40),
            reconnect_min: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(30),
            horizon_root: None,
            allow_browser_video_h264: browser::browser_video_codec_allows_h264(DeviceMirrorConfig::default()),
            enable_conversation_sync: false,
            client_software: CLIENT_SOFTWARE_DESKTOP.into(),
            client_version: horizon_client_version(),
        }
    }

    /// # Errors
    /// Returns [`SyncError`] when the URL, credentials, role, cache path, or timers are invalid.
    pub fn validate(&self) -> PubResult<()> {
        validate_ws_endpoint_and_timers(
            &self.hub_url,
            self.ping_interval,
            self.silence_timeout,
            self.hello_timeout,
            self.poll_interval,
            self.reconnect_min,
            self.reconnect_max,
        )?;
        match &self.auth {
            SyncSubscriberAuth::BearerToken(token) => validate_token_format(token)?,
            SyncSubscriberAuth::PairingCode(code) => {
                let _ = validate_pairing_code_format(code)?;
            }
        }
        validate_sync_id(&self.device_id, "device_id")?;
        let trimmed_node = self.node_id.trim();
        if !trimmed_node.is_empty() {
            validate_sync_id(trimmed_node, "node_id")?;
            if self.role != DeviceRole::Full {
                return Err(SyncError::Validation(ProtocolValidationError::RoleDenied));
            }
        }
        if self.cache_path.as_os_str().is_empty() {
            return Err(SyncError::InvalidCache("cache_path must not be empty".into()));
        }
        let denied = SyncError::Validation(ProtocolValidationError::RoleDenied);
        (self.role != DeviceRole::Unspecified).then_some(()).ok_or(denied)
    }
}

fn validate_ws_endpoint_and_timers(
    hub_url: &str,
    ping_interval: Duration,
    silence_timeout: Duration,
    hello_timeout: Duration,
    poll_interval: Duration,
    reconnect_min: Duration,
    reconnect_max: Duration,
) -> PubResult<()> {
    let parsed = Url::parse(hub_url).map_err(|e| SyncPublisherError::InvalidUrl(e.to_string()))?;
    if parsed.scheme() != "ws" || parsed.host_str().is_none_or(str::is_empty) {
        return Err(SyncPublisherError::InvalidUrl("expected ws:// URL with host".into()));
    }
    let bad = [ping_interval, hello_timeout, poll_interval, reconnect_min].contains(&Duration::ZERO);
    if bad || silence_timeout <= ping_interval || reconnect_max < reconnect_min {
        return Err(SyncPublisherError::InvalidTiming("invalid timer bounds"));
    }
    Ok(())
}

pub use horizon_conversation::composer::PROMPT_SUBMIT_ENTER_DELAY;

/// Splits a trailing carriage return (`\r`) off non-empty prompt input bytes
/// so the body can be written first and Enter can follow after
/// [`PROMPT_SUBMIT_ENTER_DELAY`].
#[must_use]
pub fn split_prompt_submit_bytes(bytes: &[u8]) -> (&[u8], Option<&[u8]>) {
    if bytes.len() > 1 && bytes.ends_with(b"\r") {
        (&bytes[..bytes.len() - 1], Some(b"\r"))
    } else {
        (bytes, None)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncActivePrompt {
    pub prompt_id: String,
    pub label: String,
    pub approve_bytes: Vec<u8>,
    pub reject_bytes: Vec<u8>,
}

impl SyncActivePrompt {
    /// Resolves a prompt action into the exact terminal input bytes for the
    /// waiting agent PTY. Shared by the home sync publisher and local desktop
    /// prompt controls so remote and local approvals send identical bytes.
    #[must_use]
    pub fn resolve_action_bytes(&self, action: &SyncPromptAction) -> Option<Vec<u8>> {
        match SyncPromptDecision::try_from(action.decision).ok()? {
            SyncPromptDecision::Approve if !self.approve_bytes.is_empty() => Some(self.approve_bytes.clone()),
            SyncPromptDecision::Reject if !self.reject_bytes.is_empty() => Some(self.reject_bytes.clone()),
            SyncPromptDecision::ReplyText if !crate::TitlePermission::recognizes_id(&self.prompt_id) => {
                let mut bytes = action.reply_text.as_bytes().to_vec();
                if !bytes.ends_with(b"\r") && !bytes.ends_with(b"\n") {
                    bytes.push(b'\r');
                }
                Some(bytes)
            }
            _ => None,
        }
    }
}

pub use self::catalog::{SyncNodeCatalog, SyncPanelRegistration};

/// Validated inbound [`SyncBoardAction`] queued for the home workstation UI to execute.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncInboundBoardAction {
    pub device_id: String,
    pub input_seq: u64,
    pub action: SyncBoardAction,
}

pub(crate) const MAX_INBOUND_BOARD_ACTIONS: usize = 64;
const MAX_BOARD_ACTION_RESULTS: usize = 256;

#[derive(Default)]
pub(crate) struct PublisherSlot {
    pub(crate) catalog: Mutex<Option<SyncNodeCatalog>>,
    pub(crate) status: Mutex<(bool, Option<String>)>,
    pub(crate) board_actions: Mutex<VecDeque<(SyncInboundBoardAction, u64)>>,
    pub(crate) board_action_results: Mutex<VecDeque<InputStatus>>,
    pub(crate) clone_workspaces: repo_clone_node::CloneWorkspaceQueue,
    pub(crate) home_input_holds: publisher::HomeInputHolds,
    pub(crate) allow_panel_file_fetch: AtomicBool,
    pub(crate) agent_models: Option<agent_models::AgentModelCache>,
    pub(crate) device_video_library: Arc<device_video::DeviceVideoLibraryManager>,
    pub(crate) browser_pictures: publisher::PictureSlot,
    pub(crate) device_pictures: publisher::PictureSlot,
    pub(crate) home_health: home_health::HomeHealthSlot,
    pub(crate) linked_pull_requests: Mutex<Arc<HashMap<String, crate::agent_work::SessionLinkedPullRequests>>>,
    #[cfg(test)]
    pub(crate) browser_video_test_override: Option<Arc<dyn device_video::DeviceH264EncoderFactory>>,
    pub(crate) stop: AtomicBool,
    pub(crate) condvar: Condvar,
    pub(crate) io_wake: ws_poll::WsWakeSlot,
}

impl PublisherSlot {
    pub(crate) fn catalog_lock(&self) -> std::sync::MutexGuard<'_, Option<SyncNodeCatalog>> {
        self.catalog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn status_lock(&self) -> std::sync::MutexGuard<'_, (bool, Option<String>)> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_status(&self, online: bool, error: Option<String>) {
        *self.status_lock() = (online, error);
    }

    pub(crate) fn set_online(&self, online: bool) {
        self.status_lock().0 = online;
    }

    pub(crate) fn set_error(&self, error: Option<String>) {
        self.status_lock().1 = error;
    }

    pub(crate) fn board_actions_lock(&self) -> std::sync::MutexGuard<'_, VecDeque<(SyncInboundBoardAction, u64)>> {
        self.board_actions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn linked_pull_requests_snapshot(
        &self,
    ) -> Arc<HashMap<String, crate::agent_work::SessionLinkedPullRequests>> {
        Arc::clone(&self.linked_pull_requests.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn board_action_results_lock(&self) -> std::sync::MutexGuard<'_, VecDeque<InputStatus>> {
        self.board_action_results.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn push_board_action_results(&self, statuses: impl IntoIterator<Item = InputStatus>) {
        let mut results = self.board_action_results_lock();
        for status in statuses {
            if results.len() >= MAX_BOARD_ACTION_RESULTS {
                results.pop_front();
            }
            results.push_back(status);
        }
        drop(results);
        self.wake();
    }

    pub(crate) fn wake(&self) {
        self.condvar.notify_all();
        self.io_wake.wake();
    }

    pub(crate) fn sweep_expired_board_actions(&self, now_ms: u64) -> Vec<InputStatus> {
        let mut expired = Vec::new();
        self.board_actions_lock().retain(|(item, expires_at_ms)| {
            if *expires_at_ms <= now_ms {
                expired.push(expired_board_action_status(item.device_id.clone(), item.input_seq));
                false
            } else {
                true
            }
        });
        expired
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn allow_panel_file_fetch(&self) -> bool {
        self.allow_panel_file_fetch.load(Ordering::Acquire)
    }
}

/// Off-UI-thread node publisher streaming catalog metadata, grid-backed scrollback,
/// and latest screens to a `horizon-hub` instance while routing `ClientInput` frames.
pub struct SyncPublisher(Arc<PublisherSlot>, Option<JoinHandle<()>>);

impl SyncPublisher {
    /// # Errors
    /// Returns [`SyncPublisherError`] if `config` is invalid or thread spawning fails.
    pub fn start(config: SyncPublisherConfig) -> PubResult<Self> {
        config.validate()?;
        let slot = Arc::new(PublisherSlot {
            agent_models: agent_models::AgentModelCache::from_publisher_config(
                config.read_agent_models,
                config.static_agent_models.as_deref(),
            ),
            device_video_library: Arc::new(device_video::DeviceVideoLibraryManager::new(
                config.horizon_root.clone(),
                config.device_mirror.video_codec.allows_h264(),
                None,
            )),
            ..PublisherSlot::default()
        });
        slot.allow_panel_file_fetch
            .store(config.allow_panel_file_fetch, Ordering::Release);
        let bg = Arc::clone(&slot);
        let b = std::thread::Builder::new().name("horizon-sync-pub".into());
        let worker = b.spawn(move || publisher::run_publisher_worker(&config, &bg))?;
        Ok(Self(slot, Some(worker)))
    }

    #[must_use]
    pub fn device_video_library_state(&self) -> DeviceVideoLibraryState {
        self.0.device_video_library.state()
    }

    #[must_use]
    pub fn allow_panel_file_fetch(&self) -> bool {
        self.0.allow_panel_file_fetch()
    }

    pub fn set_allow_panel_file_fetch(&self, enabled: bool) {
        self.0.allow_panel_file_fetch.store(enabled, Ordering::Release);
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        self.0.status_lock().0
    }

    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.0.status_lock().1.clone()
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.1.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn set_catalog(&self, catalog: SyncNodeCatalog) {
        *self.0.catalog_lock() = Some(catalog);
        self.0.wake();
    }

    #[must_use]
    pub fn try_set_linked_pull_requests(
        &self,
        links: Arc<HashMap<String, crate::agent_work::SessionLinkedPullRequests>>,
    ) -> bool {
        match self.0.linked_pull_requests.try_lock() {
            Ok(mut guard) => {
                *guard = links;
                true
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                *poisoned.into_inner() = links;
                true
            }
            Err(std::sync::TryLockError::WouldBlock) => false,
        }
    }

    #[must_use]
    pub fn linked_pull_requests_snapshot(&self) -> Arc<HashMap<String, crate::agent_work::SessionLinkedPullRequests>> {
        self.0.linked_pull_requests_snapshot()
    }

    pub fn notify_output(&self) {
        self.0.wake();
    }

    /// Drain validated, non-expired inbound [`SyncBoardAction`] commands queued by the publisher worker.
    #[must_use]
    pub fn take_board_actions(&self) -> Vec<SyncInboundBoardAction> {
        let now_ms = u64::try_from(crate::current_unix_millis()).unwrap_or(0);
        let (mut live, mut expired) = (Vec::new(), Vec::new());
        for (item, expires_at_ms) in self.0.board_actions_lock().drain(..) {
            if expires_at_ms <= now_ms {
                expired.push(expired_board_action_status(item.device_id, item.input_seq));
            } else {
                live.push(item);
            }
        }
        if !expired.is_empty() {
            self.0.push_board_action_results(expired);
        }
        live
    }

    /// Report the terminal delivery outcome for a previously taken [`SyncInboundBoardAction`].
    pub fn complete_board_action(&self, device_id: &str, input_seq: u64, outcome: SyncInputOutcome, detail: &str) {
        if input_seq == 0 || validate_sync_id(device_id, "device_id").is_err() {
            return;
        }
        let status = InputStatus {
            device_id: device_id.to_string(),
            input_seq,
            outcome: outcome as i32,
            detail: sanitize_label(detail, MAX_LABEL_CHARS),
        };
        self.0.push_board_action_results([status]);
    }

    /// Drain workspace creation requests queued by finished `repo-clone-v1` jobs.
    #[must_use]
    pub fn take_repo_clone_workspace_requests(&self) -> Vec<SyncRepoCloneWorkspaceRequest> {
        self.0.clone_workspaces.take_requests()
    }

    /// Report the created workspace ID (or `None` on failure) for a finished clone job.
    pub fn complete_repo_clone_workspace(&self, request_id: u64, workspace_id: Option<&str>) {
        if self.0.clone_workspaces.complete(request_id, workspace_id) {
            self.0.wake();
        }
    }

    #[must_use]
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.0.stop.store(true, Ordering::Release);
        self.stop_agent_models();
        self.0.wake();
        let Some(handle) = self.1.take() else { return true };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || _ = (handle.join(), tx.send(())));
        rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for SyncPublisher {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Release);
        self.stop_agent_models();
        self.0.wake();
    }
}

pub(crate) fn node_hello_capabilities(video: device_video::VideoCapabilities, conversation_sync: bool) -> Vec<String> {
    capabilities::node_hello_capabilities(video, conversation_sync)
}

fn expired_board_action_status(device_id: String, input_seq: u64) -> InputStatus {
    InputStatus {
        device_id,
        input_seq,
        outcome: SyncInputOutcome::Expired as i32,
        detail: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::ws_poll::parse_device_role_header;
    use super::*;

    impl SyncPublisher {
        pub(crate) fn start_with_browser_video_for_test(
            config: SyncPublisherConfig,
            library: Arc<device_video::DeviceVideoLibraryManager>,
            factory: Arc<dyn device_video::DeviceH264EncoderFactory>,
        ) -> PubResult<Self> {
            config.validate()?;
            let slot = Arc::new(PublisherSlot {
                agent_models: agent_models::AgentModelCache::from_publisher_config(
                    config.read_agent_models,
                    config.static_agent_models.as_deref(),
                ),
                device_video_library: library,
                browser_video_test_override: Some(factory),
                ..PublisherSlot::default()
            });
            slot.allow_panel_file_fetch
                .store(config.allow_panel_file_fetch, Ordering::Release);
            let bg = Arc::clone(&slot);
            let b = std::thread::Builder::new().name("horizon-sync-pub".into());
            let worker = b.spawn(move || publisher::run_publisher_worker(&config, &bg))?;
            Ok(Self(slot, Some(worker)))
        }
    }

    #[test]
    fn parse_device_role_header_accepts_known_roles_and_ignores_unknown_values() {
        assert_eq!(parse_device_role_header("full"), Some(DeviceRole::Full));
        assert_eq!(
            parse_device_role_header(" view_and_approve "),
            Some(DeviceRole::ViewAndApprove)
        );
        assert_eq!(parse_device_role_header(""), None);
        assert_eq!(parse_device_role_header("admin"), None);
        assert_eq!(parse_device_role_header("FULL"), None);
    }

    #[test]
    fn subscriber_config_defaults_adopt_granted_role_to_false() {
        let cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:8787/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            PathBuf::from("/tmp/sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        assert!(!cfg.adopt_granted_role);
    }

    #[test]
    fn node_hello_includes_browser_video_with_shipped_constant_and_omits_when_disabled() {
        let cfg = DeviceMirrorConfig::default();
        assert!(
            browser::can_advertise_browser_video(cfg, true, browser::BROWSER_VIDEO_ADVERTISED),
            "shipped constant must advertise browser-video-v1 with default config and ready library"
        );
        let shipped_caps = node_hello_capabilities(
            device_video::VideoCapabilities {
                device_video: true,
                browser_video: browser::can_advertise_browser_video(cfg, true, browser::BROWSER_VIDEO_ADVERTISED),
            },
            false,
        );
        assert!(shipped_caps.iter().any(|c| c == CAPABILITY_DEVICE_VIDEO_V1));
        assert!(shipped_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));
        assert!(!shipped_caps.iter().any(|c| c == CAPABILITY_CONVERSATION_V1));
        assert!(!shipped_caps.iter().any(|c| c == CAPABILITY_CONVERSATION_EPOCH_V1));

        assert!(!browser::can_advertise_browser_video(
            cfg,
            false,
            browser::BROWSER_VIDEO_ADVERTISED
        ));
        let jpeg_cfg = DeviceMirrorConfig {
            video_codec: DeviceMirrorVideoCodec::Jpeg,
            ..cfg
        };
        assert!(!browser::can_advertise_browser_video(
            jpeg_cfg,
            true,
            browser::BROWSER_VIDEO_ADVERTISED
        ));
        assert!(!browser::can_advertise_browser_video(cfg, true, false));

        let disabled_caps = node_hello_capabilities(
            device_video::VideoCapabilities {
                device_video: true,
                browser_video: browser::can_advertise_browser_video(cfg, true, false),
            },
            false,
        );
        assert!(disabled_caps.iter().any(|c| c == CAPABILITY_DEVICE_VIDEO_V1));
        assert!(!disabled_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));

        let enabled_caps = node_hello_capabilities(
            device_video::VideoCapabilities {
                device_video: true,
                browser_video: true,
            },
            true,
        );
        assert!(enabled_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));
        assert!(enabled_caps.iter().any(|c| c == CAPABILITY_CONVERSATION_V1));
        assert!(enabled_caps.iter().any(|c| c == CAPABILITY_CONVERSATION_EPOCH_V1));

        let off = device_video::VideoCapabilities::default();
        let both = device_video::VideoCapabilities {
            device_video: true,
            browser_video: true,
        };
        assert!(device_video::video_capabilities_are_stale(off, both));
        assert!(!device_video::video_capabilities_are_stale(both, both));
    }
}
