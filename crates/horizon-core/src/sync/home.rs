mod network_proxy;
mod tailnet;

use std::fmt;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub use self::network_proxy::{
    DEFAULT_NETWORK_PROXY_PORT, HALF_CLOSE_IDLE_TIMEOUT, NetworkProxy, NetworkProxyStatus, Socks5HandshakeError,
    Socks5Reply, Socks5Target, encode_reply, map_open_error, map_stream_outcome, parse_connect_request, parse_greeting,
};
pub use self::tailnet::{
    HomeTailnetDiscovery, HomeTailnetState, HomeTailscaleStatus, MAX_TAILSCALE_STATUS_BYTES, TAILSCALE_STATUS_TIMEOUT,
    TailscaleRecoveryAction, TailscaleRecoveryOutcome, discover_home_tailnet, extract_tailscale_auth_url,
    parse_home_tailnet_status, resolve_home_listen_addrs, run_tailscale_recovery, sanitize_tailscale_auth_url,
};
use self::tailnet::{non_empty_trimmed, trim_dns_name};
use horizon_hub::{
    DEFAULT_FLUSH_INTERVAL_MS, HubConfig, HubError, HubHandle, is_internal_home_publisher, start_hub, unix_now_ms,
};
pub use horizon_hub::{DEFAULT_HUB_PORT, DEFAULT_PAIRING_TTL_MS, HOME_LOCAL_DEVICE_ID, NetworkShareStatus};
use horizon_sync_protocol::{
    DeviceRole, HELLO_TIMEOUT_MS, HomeHealth, MAX_LABEL_CHARS, PING_INTERVAL_MS, SILENCE_TIMEOUT_MS, sanitize_label,
    validate_sync_id,
};
use zeroize::Zeroizing;

use super::{
    AgentModelReader, DeviceMirrorConfig, DeviceVideoLibraryState, HomeBrowserPicture, HomeDevicePicture,
    SyncAgentModelCatalog, SyncError, SyncInboundBoardAction, SyncInputOutcome, SyncNodeCatalog, SyncPanelKind,
    SyncPublisher, SyncPublisherConfig, SyncRetentionPolicy,
};
use crate::push_alerts::runtime::PushAlertRuntime;
use crate::push_alerts::{AgentNoticeInput, NoticeReach, PromptInput};
use crate::{Config, Error as CoreError};

pub const HOME_DB_FILENAME: &str = "sync-home.sqlite";
pub const HOME_LOCAL_TOKEN_FILENAME: &str = "sync-home-local-token";

#[derive(Clone)]
pub struct HomePairingCode {
    pub code_id: String,
    pub pairing_code: Zeroizing<String>,
    pub role: DeviceRole,
    pub expires_at_ms: u64,
}

impl HomePairingCode {
    #[must_use]
    pub fn code(&self) -> &str {
        self.pairing_code.as_str()
    }
}

impl fmt::Debug for HomePairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomePairingCode")
            .field("code_id", &self.code_id)
            .field("pairing_code", &"[REDACTED]")
            .field("role", &self.role)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomePairedDevice {
    pub device_id: String,
    pub display_name: String,
    pub role: DeviceRole,
    pub online: bool,
    pub created_at_ms: u64,
    pub last_seen_ms: u64,
}

#[derive(Clone, Debug)]
pub struct SyncHomeConfig {
    pub horizon_root: PathBuf,
    pub node_id: String,
    pub display_name: String,
    pub color_idx: u32,
    pub port: u16,
    pub tailnet_ips: Option<Vec<IpAddr>>,
    pub tailscale_status_override: Option<HomeTailscaleStatus>,
    pub tailnet_device_name: Option<String>,
    pub tailnet_dns_name: Option<String>,
    pub retention: SyncRetentionPolicy,
    pub ping_interval: Duration,
    pub silence_timeout: Duration,
    pub hello_timeout: Duration,
    pub flush_interval: Duration,
    pub poll_interval: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    pub allow_panel_file_fetch: bool,
    pub read_agent_models: bool,
    pub static_agent_models: Option<Vec<SyncAgentModelCatalog>>,
    pub network_proxy_port: Option<u16>,
    pub network_proxy_half_close_idle_timeout: Duration,
    pub device_mirror: DeviceMirrorConfig,
    pub enable_conversation_sync: bool,
    pub client_software: String,
}

impl SyncHomeConfig {
    #[must_use]
    pub fn new(horizon_root: PathBuf, node_id: impl Into<String>, display_name: impl Into<String>) -> Self {
        Self {
            horizon_root,
            node_id: node_id.into(),
            display_name: display_name.into(),
            color_idx: 0,
            port: DEFAULT_HUB_PORT,
            tailnet_ips: None,
            tailscale_status_override: None,
            tailnet_device_name: None,
            tailnet_dns_name: None,
            retention: SyncRetentionPolicy::default(),
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            silence_timeout: Duration::from_millis(SILENCE_TIMEOUT_MS),
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            flush_interval: Duration::from_millis(DEFAULT_FLUSH_INTERVAL_MS),
            poll_interval: Duration::from_millis(40),
            reconnect_min: Duration::from_millis(200),
            reconnect_max: Duration::from_secs(5),
            allow_panel_file_fetch: false,
            read_agent_models: false,
            static_agent_models: None,
            network_proxy_port: None,
            network_proxy_half_close_idle_timeout: HALF_CLOSE_IDLE_TIMEOUT,
            device_mirror: DeviceMirrorConfig::default(),
            enable_conversation_sync: false,
            client_software: super::CLIENT_SOFTWARE_DESKTOP.to_string(),
        }
    }

    /// Configure the loopback SOCKS5 proxy port (`0` disables the proxy).
    #[must_use]
    pub const fn with_network_proxy_port(mut self, port: u16) -> Self {
        self.network_proxy_port = if port == 0 { None } else { Some(port) };
        self
    }

    /// Bind the loopback SOCKS5 proxy on an OS-assigned ephemeral port (for tests).
    #[must_use]
    pub const fn with_ephemeral_network_proxy(mut self) -> Self {
        self.network_proxy_port = Some(0);
        self
    }

    #[must_use]
    pub const fn with_device_mirror(mut self, device_mirror: DeviceMirrorConfig) -> Self {
        self.device_mirror = device_mirror;
        self
    }

    #[must_use]
    pub const fn with_allow_panel_file_fetch(mut self, enabled: bool) -> Self {
        self.allow_panel_file_fetch = enabled;
        self
    }

    #[must_use]
    pub fn with_client_software(mut self, software: impl Into<String>) -> Self {
        self.client_software = software.into();
        self
    }

    /// Read the model catalogs of the local coding agents and publish them to away devices.
    #[must_use]
    pub const fn with_agent_models(mut self, enabled: bool) -> Self {
        self.read_agent_models = enabled;
        self
    }

    /// Seed static agent model catalogs without spawning discovery shells (for deterministic tests).
    #[must_use]
    pub fn with_static_agent_models(mut self, catalogs: Vec<SyncAgentModelCatalog>) -> Self {
        self.static_agent_models = Some(catalogs);
        self
    }

    #[must_use]
    pub const fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    #[must_use]
    pub fn with_tailnet_ips(mut self, ips: Vec<IpAddr>) -> Self {
        self.tailnet_ips = Some(ips);
        self
    }

    #[must_use]
    pub fn with_tailscale_status_override(mut self, status: HomeTailscaleStatus) -> Self {
        self.tailscale_status_override = Some(status);
        self
    }

    #[must_use]
    pub fn with_tailnet_metadata(mut self, device_name: impl Into<String>, dns_name: Option<String>) -> Self {
        self.tailnet_device_name = Some(device_name.into());
        self.tailnet_dns_name = dns_name;
        self
    }

    /// # Errors
    /// Returns [`SyncError`] if `horizon_root`, `node_id`, listen addresses, or timing bounds are invalid.
    pub fn validate(&self) -> Result<(), SyncError> {
        let is_sym = std::fs::symlink_metadata(&self.horizon_root).is_ok_and(|m| m.file_type().is_symlink());
        if self.horizon_root.as_os_str().is_empty() || is_sym {
            return Err(SyncError::HomeConfig(
                "invalid or symlinked horizon_root for home service".into(),
            ));
        }
        validate_sync_id(&self.node_id, "node_id")?;
        let zero_timer = [
            self.ping_interval,
            self.hello_timeout,
            self.flush_interval,
            self.poll_interval,
            self.reconnect_min,
        ]
        .contains(&Duration::ZERO);
        if zero_timer || self.silence_timeout <= self.ping_interval || self.reconnect_max < self.reconnect_min {
            return Err(SyncError::InvalidTiming("invalid timer bounds"));
        }
        if let Some(ips) = &self.tailnet_ips {
            let _ = resolve_home_listen_addrs(self.port, ips)?;
        }
        self.device_mirror
            .validate()
            .map_err(|e| SyncError::HomeConfig(e.to_string()))?;
        Ok(())
    }
}

/// In-process Horizon Sync v2 Home service combining `horizon-hub` and a local `SyncPublisher`.
pub struct SyncHomeService {
    hub: Arc<HubHandle>,
    settings: std::sync::mpsc::Receiver<horizon_hub::HomeSettingsCall>,
    settings_key: Arc<crypto_box::SecretKey>,
    push_alerts: PushAlertRuntime,
    push_prompt_stamp: AtomicU64,
    agent_notice_stamp: AtomicU64,
    publisher: SyncPublisher,
    network_proxy: NetworkProxy,
    tailnet: HomeTailnetState,
    db_path: PathBuf,
    node_id: String,
    cached_online_away: AtomicUsize,
    stopped: bool,
}

impl SyncHomeService {
    /// Start the in-process hub on `<horizon_root>/sync-home.sqlite` and connect the local publisher.
    ///
    /// # Errors
    /// Returns [`SyncError`] if validation, private file initialization, socket binding, or thread spawn fails.
    pub fn start(cfg: SyncHomeConfig) -> Result<Self, SyncError> {
        cfg.validate()?;
        let clean_label = sanitize_label(&cfg.display_name, MAX_LABEL_CHARS);
        let display_name = if clean_label.is_empty() {
            cfg.node_id.clone()
        } else {
            clean_label
        };
        let db_path = cfg.horizon_root.join(HOME_DB_FILENAME);
        let (settings_tx, settings) = std::sync::mpsc::sync_channel(4);
        let (push_tx, push_rx) = std::sync::mpsc::sync_channel(64);
        let settings_key = Arc::new(crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng));
        let (hub, tailnet) = start_home_hub(&cfg, &db_path, &display_name, &settings_tx, &push_tx)?;
        drop(push_tx);
        let hub = Arc::new(hub);
        let push_alerts = PushAlertRuntime::start(&cfg.horizon_root, cfg.node_id.clone(), Arc::clone(&hub), push_rx)
            .map_err(|err| SyncError::HomeConfig(err.to_string()))?;
        let token = provision_local_publisher_token(&hub, &cfg.horizon_root, &cfg.node_id, &display_name)?;
        let loopback_url = format!("ws://{}/sync", hub.local_addr());
        let mut pub_cfg =
            SyncPublisherConfig::new(&loopback_url, &token, HOME_LOCAL_DEVICE_ID, &cfg.node_id, &display_name);
        pub_cfg.color_idx = cfg.color_idx;
        pub_cfg.ping_interval = cfg.ping_interval;
        pub_cfg.silence_timeout = cfg.silence_timeout;
        pub_cfg.hello_timeout = cfg.hello_timeout;
        pub_cfg.poll_interval = cfg.poll_interval;
        pub_cfg.reconnect_min = cfg.reconnect_min;
        pub_cfg.reconnect_max = cfg.reconnect_max;
        pub_cfg.stop_on_identity_mismatch = true;
        pub_cfg.allow_panel_file_fetch = cfg.allow_panel_file_fetch;
        pub_cfg.read_agent_models = cfg.read_agent_models;
        pub_cfg.static_agent_models.clone_from(&cfg.static_agent_models);
        pub_cfg.device_mirror = cfg.device_mirror;
        pub_cfg.horizon_root = Some(cfg.horizon_root.clone());
        pub_cfg.enable_conversation_sync = cfg.enable_conversation_sync;
        pub_cfg.client_software = cfg.client_software;
        let hub_lookup = Arc::clone(&hub);
        pub_cfg.panel_file_client_lookup = Some(Arc::new(move |relay_id| hub_lookup.panel_file_relay_client(relay_id)));
        let publisher = SyncPublisher::start(pub_cfg)?;
        let network_proxy = NetworkProxy::start_with_half_close_idle_timeout(
            cfg.network_proxy_port,
            Arc::clone(&hub),
            cfg.network_proxy_half_close_idle_timeout,
        );
        Ok(Self {
            hub,
            settings,
            settings_key,
            push_alerts,
            push_prompt_stamp: AtomicU64::new(u64::MAX),
            agent_notice_stamp: AtomicU64::new(0),
            publisher,
            network_proxy,
            tailnet,
            db_path,
            node_id: cfg.node_id,
            cached_online_away: AtomicUsize::new(0),
            stopped: false,
        })
    }

    /// Publishes open `NeedsYou` prompts to the push-alert worker when `stamp`
    /// changes, avoiding work on steady-state frames via a single atomic load.
    pub fn sync_push_prompts(&self, stamp: u64, prompts: impl FnOnce() -> Vec<PromptInput>) {
        if self.stopped || self.push_prompt_stamp.load(Ordering::Acquire) == stamp {
            return;
        }
        let next = prompts();
        if self.push_alerts.sync_prompts(next) {
            self.push_prompt_stamp.store(stamp, Ordering::Release);
        }
    }

    /// Publishes the newest messages of the agents to the push-alert worker when `stamp` changes. A stamp of `0`
    /// means that no agent has a message.
    pub fn sync_agent_notices(&self, stamp: u64, notices: impl FnOnce() -> Vec<AgentNoticeInput>) {
        if self.stopped || self.agent_notice_stamp.load(Ordering::Acquire) == stamp {
            return;
        }
        if self.push_alerts.sync_notices(notices()) {
            self.agent_notice_stamp.store(stamp, Ordering::Release);
        }
    }

    /// Whether a message that an agent sends now can become an alert on an away device.
    #[must_use]
    pub fn notice_reach(&self, now_unix_secs: u64) -> NoticeReach {
        if self.stopped {
            return NoticeReach::NoDevice;
        }
        self.push_alerts.notice_reach(now_unix_secs)
    }

    /// Records the latest local keyboard or pointer input timestamp (Unix seconds).
    pub fn record_local_input(&self, now_unix_secs: u64) {
        if !self.stopped {
            self.push_alerts.record_local_input(now_unix_secs);
        }
    }

    /// Take at most one call per pass. The settings worker performs all storage operations.
    #[must_use]
    pub fn take_settings_call(&self) -> Option<super::home_settings::HomeSettingsJob> {
        if self.stopped {
            return None;
        }
        let call = self.settings.try_recv().ok()?;
        Some(super::home_settings::HomeSettingsJob::new(
            call,
            Arc::clone(&self.settings_key),
        ))
    }

    pub fn set_catalog(&self, catalog: SyncNodeCatalog) {
        if !self.stopped {
            self.publisher.set_catalog(catalog);
        }
    }

    #[must_use]
    pub fn try_set_linked_pull_requests(
        &self,
        links: Arc<std::collections::HashMap<String, crate::agent_work::SessionLinkedPullRequests>>,
    ) -> bool {
        !self.stopped && self.publisher.try_set_linked_pull_requests(links)
    }

    #[must_use]
    pub fn linked_pull_requests_snapshot(
        &self,
    ) -> Arc<std::collections::HashMap<String, crate::agent_work::SessionLinkedPullRequests>> {
        if self.stopped {
            Arc::default()
        } else {
            self.publisher.linked_pull_requests_snapshot()
        }
    }

    pub fn notify_output(&self) {
        if !self.stopped {
            self.publisher.notify_output();
        }
    }

    #[must_use]
    pub fn agent_model_catalog(&self, kind: SyncPanelKind) -> Option<SyncAgentModelCatalog> {
        if self.stopped {
            None
        } else {
            self.publisher.agent_model_catalog(kind)
        }
    }

    /// Lock-isolated read handle to the home publisher's agent model cache.
    #[must_use]
    pub fn agent_model_reader(&self) -> Option<AgentModelReader> {
        if self.stopped {
            None
        } else {
            self.publisher.agent_model_reader()
        }
    }

    #[must_use]
    pub fn device_video_library_state(&self) -> DeviceVideoLibraryState {
        self.publisher.device_video_library_state()
    }

    #[must_use]
    pub fn browser_pictures(&self) -> Vec<HomeBrowserPicture> {
        if self.stopped {
            Vec::new()
        } else {
            self.publisher.browser_pictures()
        }
    }

    #[must_use]
    pub fn device_pictures(&self) -> Vec<HomeDevicePicture> {
        if self.stopped {
            Vec::new()
        } else {
            self.publisher.device_pictures()
        }
    }

    /// Latest sampled host resource health for this home workstation, or `None` before the first sample or after stop.
    #[must_use]
    pub fn home_health(&self) -> Option<HomeHealth> {
        if self.stopped {
            None
        } else {
            self.publisher.home_health()
        }
    }

    #[must_use]
    pub fn take_board_actions(&self) -> Vec<SyncInboundBoardAction> {
        if self.stopped {
            Vec::new()
        } else {
            self.publisher.take_board_actions()
        }
    }

    pub fn complete_board_action(&self, device_id: &str, input_seq: u64, outcome: SyncInputOutcome, detail: &str) {
        if !self.stopped {
            self.publisher
                .complete_board_action(device_id, input_seq, outcome, detail);
        }
    }

    /// The hold of [`SyncPublisher::hold_panel_input`], or `None` when the home stopped and no away device can type.
    #[must_use]
    pub fn hold_panel_input(&self, panel_id: &str) -> Option<super::PanelInputHold> {
        (!self.stopped).then(|| self.publisher.hold_panel_input(panel_id))
    }

    #[must_use]
    pub fn take_repo_clone_workspace_requests(&self) -> Vec<super::SyncRepoCloneWorkspaceRequest> {
        if self.stopped {
            Vec::new()
        } else {
            self.publisher.take_repo_clone_workspace_requests()
        }
    }

    pub fn complete_repo_clone_workspace(&self, request_id: u64, workspace_id: Option<&str>) {
        if !self.stopped {
            self.publisher.complete_repo_clone_workspace(request_id, workspace_id);
        }
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        !self.stopped && self.publisher.is_online()
    }

    /// Count distinct online away devices from the I/O-free hub snapshot without blocking the UI thread.
    #[must_use]
    pub fn online_away_device_count(&self) -> usize {
        if self.stopped {
            return 0;
        }
        if let Some(count) = self.hub.try_online_device_count_excluding(HOME_LOCAL_DEVICE_ID) {
            self.cached_online_away.store(count, Ordering::Relaxed);
            count
        } else {
            self.cached_online_away.load(Ordering::Relaxed)
        }
    }

    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.publisher.last_error()
    }

    #[must_use]
    pub const fn tailnet_state(&self) -> &HomeTailnetState {
        &self.tailnet
    }

    #[must_use]
    pub fn loopback_ws_url(&self) -> String {
        format!("ws://{}/sync", self.hub.local_addr())
    }

    #[must_use]
    pub fn tailnet_ws_url(&self) -> Option<String> {
        self.tailnet
            .listen_addrs
            .iter()
            .skip(1)
            .find(|addr| addr.is_ipv4())
            .or_else(|| self.tailnet.listen_addrs.get(1))
            .map(|addr| format!("ws://{addr}/sync"))
    }

    #[must_use]
    pub fn tailnet_reachable(&self) -> bool {
        !self.stopped && self.tailnet.tailscale_status.is_ready() && self.tailnet_ws_url().is_some()
    }

    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    #[must_use]
    pub fn store_id(&self) -> &str {
        self.hub.store_id()
    }

    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    #[must_use]
    pub fn allow_panel_file_fetch(&self) -> bool {
        !self.stopped && self.publisher.allow_panel_file_fetch()
    }

    pub fn set_allow_panel_file_fetch(&self, enabled: bool) {
        if !self.stopped {
            self.publisher.set_allow_panel_file_fetch(enabled);
        }
    }

    /// Create a fresh 10-minute single-use pairing code for `role`, cancelling any unredeemed code (`SYNC-45`).
    ///
    /// # Errors
    /// Returns [`SyncError`] if the service is stopped, `role` is invalid, or SQLite fails.
    pub fn create_code(&self, role: DeviceRole) -> Result<HomePairingCode, SyncError> {
        if self.stopped {
            return Err(SyncError::HomeConfig("home service is stopped".into()));
        }
        let issued = self.hub.create_pairing_code(role, "", DEFAULT_PAIRING_TTL_MS, true)?;
        Ok(HomePairingCode {
            code_id: issued.code_id,
            pairing_code: issued.pairing_code,
            role: issued.role,
            expires_at_ms: issued.expires_at_ms,
        })
    }

    /// List active paired away devices, excluding the internal loopback home publisher (`SYNC-46`).
    ///
    /// # Errors
    /// Returns [`SyncError`] on SQLite failure.
    pub fn devices(&self) -> Result<Vec<HomePairedDevice>, SyncError> {
        let mut out = Vec::new();
        for d in self.hub.devices()? {
            if d.device_id != HOME_LOCAL_DEVICE_ID {
                out.push(HomePairedDevice {
                    device_id: d.device_id,
                    display_name: d.display_name,
                    role: d.role,
                    online: d.online,
                    created_at_ms: d.created_at_ms,
                    last_seen_ms: d.last_seen_ms,
                });
            }
        }
        Ok(out)
    }

    /// Revoke a paired away device and disconnect its live session immediately (`SYNC-46`).
    ///
    /// # Errors
    /// Returns [`SyncError`] if `device_id` names the internal home publisher or SQLite fails.
    pub fn revoke(&self, device_id: &str) -> Result<bool, SyncError> {
        let trimmed = device_id.trim();
        if is_internal_home_publisher(trimmed) {
            return Err(SyncError::HomeConfig(
                "cannot revoke internal home publisher device".into(),
            ));
        }
        Ok(self.hub.revoke_device(trimmed)?)
    }

    /// Status of the home loopback SOCKS5 network-share proxy.
    #[must_use]
    pub fn network_proxy_status(&self) -> NetworkProxyStatus {
        if self.stopped {
            NetworkProxyStatus::Disabled
        } else {
            self.network_proxy.status()
        }
    }

    /// Snapshot of the currently active away-device network share, if any.
    #[must_use]
    pub fn network_share_status(&self) -> Option<NetworkShareStatus> {
        if self.stopped {
            None
        } else {
            self.hub.network_share_status()
        }
    }

    /// End the currently active away-device network share from the home.
    pub fn stop_network_share(&self) -> bool {
        if self.stopped {
            false
        } else {
            self.hub.stop_network_share()
        }
    }

    /// The first part of [`Self::stop`]: the hub reports this home as offline and stays up.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_publisher_for_test(&mut self, timeout: Duration) {
        let _ = self.publisher.shutdown(timeout);
    }

    pub fn stop(&mut self, timeout: Duration) {
        if !self.stopped {
            self.stopped = true;
            self.publisher.stop_agent_models();
            let started = Instant::now();
            self.network_proxy.stop();
            let _ = self.publisher.shutdown(timeout);
            let rem = timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(50));
            let _ = self.hub.stop_with_timeout(rem);
            let push_rem = timeout
                .saturating_sub(started.elapsed())
                .max(Duration::from_millis(150));
            self.push_alerts.stop(push_rem);
        }
    }
}

impl Drop for SyncHomeService {
    fn drop(&mut self) {
        self.stop(Duration::from_millis(200));
    }
}

fn build_hub_config(cfg: &SyncHomeConfig, db_path: &Path, home_name: &str, bind_addrs: Vec<SocketAddr>) -> HubConfig {
    let mut hub_cfg = HubConfig::with_bind_addrs(bind_addrs, db_path.to_path_buf()).with_home_name(home_name);
    hub_cfg.ping_interval = cfg.ping_interval;
    hub_cfg.silence_timeout = cfg.silence_timeout;
    hub_cfg.hello_timeout = cfg.hello_timeout;
    hub_cfg.flush_interval = cfg.flush_interval;
    hub_cfg.retention = cfg.retention;
    hub_cfg
}

fn start_home_hub(
    cfg: &SyncHomeConfig,
    db_path: &Path,
    home_name: &str,
    settings_tx: &std::sync::mpsc::SyncSender<horizon_hub::HomeSettingsCall>,
    push_tx: &std::sync::mpsc::SyncSender<horizon_hub::PushTargetCall>,
) -> Result<(HubHandle, HomeTailnetState), SyncError> {
    let start = |addrs| {
        let mut config = build_hub_config(cfg, db_path, home_name, addrs);
        config.home_settings = Some((cfg.node_id.clone(), settings_tx.clone()));
        config.push_target = Some((cfg.node_id.clone(), push_tx.clone()));
        start_hub(&config)
    };
    if let Some(explicit_ips) = &cfg.tailnet_ips {
        let req_addrs = resolve_home_listen_addrs(cfg.port, explicit_ips)?;
        let hub = start(req_addrs)?;
        let state = build_tailnet_state(cfg, home_name, None, None, None, hub.local_addrs());
        return Ok((hub, state));
    }
    let disc = discover_home_tailnet();
    let req_addrs = resolve_home_listen_addrs(cfg.port, &disc.tailnet_ips)?;
    let hub = match start(req_addrs) {
        Ok(h) => h,
        Err(HubError::Io(err)) if err.kind() == ErrorKind::AddrNotAvailable && !disc.tailnet_ips.is_empty() => {
            let bindable: Vec<IpAddr> = disc
                .tailnet_ips
                .iter()
                .copied()
                .filter(|&ip| TcpListener::bind(SocketAddr::new(ip, 0)).is_ok())
                .collect();
            start(resolve_home_listen_addrs(cfg.port, &bindable)?)?
        }
        Err(err) => return Err(err.into()),
    };
    let state = build_tailnet_state(
        cfg,
        home_name,
        Some(disc.tailscale_status),
        Some(disc.device_name.as_str()),
        disc.dns_name,
        hub.local_addrs(),
    );
    Ok((hub, state))
}

fn build_tailnet_state(
    cfg: &SyncHomeConfig,
    fallback_name: &str,
    disc_status: Option<HomeTailscaleStatus>,
    disc_name: Option<&str>,
    disc_dns: Option<String>,
    bound_addrs: &[SocketAddr],
) -> HomeTailnetState {
    let listen_addrs = bound_addrs.to_vec();
    let tailnet_ips: Vec<IpAddr> = listen_addrs.iter().skip(1).map(SocketAddr::ip).collect();
    let tailscale_status = if let Some(override_status) = &cfg.tailscale_status_override {
        override_status.clone()
    } else if let Some(status) = disc_status {
        if status.is_ready() && tailnet_ips.is_empty() {
            HomeTailscaleStatus::LoopbackOnly
        } else {
            status
        }
    } else if tailnet_ips.is_empty() {
        HomeTailscaleStatus::LoopbackOnly
    } else {
        HomeTailscaleStatus::Ready
    };
    let device_name = cfg
        .tailnet_device_name
        .as_deref()
        .and_then(non_empty_trimmed)
        .or_else(|| disc_name.and_then(non_empty_trimmed))
        .unwrap_or_else(|| fallback_name.to_string());
    let dns_name = cfg.tailnet_dns_name.as_deref().and_then(trim_dns_name).or(disc_dns);
    HomeTailnetState {
        tailscale_online: tailscale_status.is_ready() && !tailnet_ips.is_empty(),
        tailscale_status,
        device_name,
        dns_name,
        tailnet_ips,
        listen_addrs,
    }
}

fn provision_local_publisher_token(
    hub: &HubHandle,
    horizon_root: &Path,
    node_id: &str,
    display_name: &str,
) -> Result<Zeroizing<String>, SyncError> {
    let existing =
        Config::read_named_sync_token(horizon_root, HOME_LOCAL_TOKEN_FILENAME, None).map_err(map_core_token_err)?;
    let issued = hub.with_store(|store| {
        store.ensure_local_publisher_device(
            HOME_LOCAL_DEVICE_ID,
            display_name,
            node_id,
            existing.as_deref().map(String::as_str),
            unix_now_ms(),
        )
    })?;
    if let Some(fresh) = issued {
        Config::write_named_sync_token(horizon_root, HOME_LOCAL_TOKEN_FILENAME, &fresh.bearer_token)
            .map_err(map_core_token_err)?;
        return Ok(fresh.bearer_token);
    }
    existing.ok_or_else(|| SyncError::HomeConfig("missing local home publisher token after verification".into()))
}

fn map_core_token_err(err: CoreError) -> SyncError {
    match err {
        CoreError::Io(io) => SyncError::Io(io),
        other => SyncError::HomeConfig(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::PathBuf;
    use std::time::Duration;

    use horizon_sync_protocol::DeviceRole;
    use tempfile::tempdir;
    use zeroize::Zeroizing;

    use super::{HomePairingCode, HomeTailscaleStatus, SyncHomeConfig, SyncHomeService, build_tailnet_state};

    #[test]
    fn home_pairing_code_debug_redacts_secret() {
        let code = HomePairingCode {
            code_id: "pair-123".into(),
            pairing_code: Zeroizing::new("super_secret_pairing_code_value".into()),
            role: DeviceRole::Full,
            expires_at_ms: 42,
        };
        let dbg = format!("{code:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("super_secret_pairing_code_value"));
    }

    #[test]
    fn build_tailnet_state_respects_overrides_and_loopback_downgrade() {
        let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);
        let tailnet = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 106, 71, 89)), 8787);
        let base_cfg = SyncHomeConfig::new(PathBuf::from("/tmp/horizon-test"), "node-1", "Home");

        let explicit_ready = build_tailnet_state(&base_cfg, "Home", None, None, None, &[loopback, tailnet]);
        assert_eq!(explicit_ready.tailscale_status, HomeTailscaleStatus::Ready);
        assert!(explicit_ready.tailscale_online);

        let explicit_loopback = build_tailnet_state(&base_cfg, "Home", None, None, None, &[loopback]);
        assert_eq!(explicit_loopback.tailscale_status, HomeTailscaleStatus::LoopbackOnly);
        assert!(!explicit_loopback.tailscale_online);

        let override_cfg = base_cfg
            .clone()
            .with_tailscale_status_override(HomeTailscaleStatus::SignedOut {
                auth_url: Some("https://login.tailscale.com/a/test".into()),
            });
        let overridden = build_tailnet_state(&override_cfg, "Home", None, None, None, &[loopback, tailnet]);
        assert_eq!(
            overridden.tailscale_status,
            HomeTailscaleStatus::SignedOut {
                auth_url: Some("https://login.tailscale.com/a/test".into()),
            }
        );
        assert!(!overridden.tailscale_online);

        let downgraded = build_tailnet_state(
            &base_cfg,
            "Home",
            Some(HomeTailscaleStatus::Ready),
            Some("studio"),
            None,
            &[loopback],
        );
        assert_eq!(downgraded.tailscale_status, HomeTailscaleStatus::LoopbackOnly);
        assert!(!downgraded.tailscale_online);

        let preserved_missing = build_tailnet_state(
            &base_cfg,
            "Home",
            Some(HomeTailscaleStatus::Missing),
            None,
            None,
            &[loopback],
        );
        assert_eq!(preserved_missing.tailscale_status, HomeTailscaleStatus::Missing);
        assert!(!preserved_missing.tailscale_online);
    }

    #[test]
    fn home_service_tailnet_reachable_tracks_status_and_lifecycle() {
        let dir = tempdir().expect("tempdir");
        let cfg = SyncHomeConfig::new(dir.path().to_path_buf(), "node-loop", "Loop Home")
            .with_port(0)
            .with_tailnet_ips(Vec::new());
        let mut svc = SyncHomeService::start(cfg).expect("start loopback home");
        assert_eq!(svc.tailnet_state().tailscale_status, HomeTailscaleStatus::LoopbackOnly);
        assert!(!svc.tailnet_reachable());
        svc.stop(Duration::from_millis(200));

        #[cfg(target_os = "linux")]
        {
            let dir_ready = tempdir().expect("tempdir ready");
            let ready_cfg = SyncHomeConfig::new(dir_ready.path().to_path_buf(), "node-ready", "Ready Home")
                .with_port(0)
                .with_tailnet_ips(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))]);
            let mut ready_svc = SyncHomeService::start(ready_cfg).expect("start ready home");
            assert_eq!(ready_svc.tailnet_state().tailscale_status, HomeTailscaleStatus::Ready);
            assert!(ready_svc.tailnet_reachable());
            ready_svc.stop(Duration::from_millis(200));
            assert!(!ready_svc.tailnet_reachable());
        }
    }

    #[test]
    fn home_service_agent_model_reader_reads_while_mutex_is_held_and_clears_on_stop() {
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::Instant;

        use horizon_sync_protocol::{AgentModelCatalog, AgentModelOption, PanelKind};

        let claude = AgentModelCatalog {
            node_id: String::new(),
            kind: PanelKind::Claude as i32,
            models: vec![AgentModelOption {
                id: "sonnet".into(),
                label: "Sonnet".into(),
                efforts: vec!["medium".into()],
                default_effort: "medium".into(),
                ..AgentModelOption::default()
            }],
            fetched_at_ms: 1,
        };
        let dir = tempdir().expect("tempdir");
        let cfg = SyncHomeConfig::new(dir.path().to_path_buf(), "node-models", "Models Home")
            .with_port(0)
            .with_tailnet_ips(Vec::new())
            .with_static_agent_models(vec![claude.clone()]);
        let svc = SyncHomeService::start(cfg).expect("start home service");
        let reader = svc.agent_model_reader().expect("model reader");
        let home = Arc::new(Mutex::new(svc));

        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let holder_home = Arc::clone(&home);
        let holder = std::thread::spawn(move || {
            let _guard = holder_home.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = acquired_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
        });

        acquired_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("holder acquired home lock");
        let started = Instant::now();
        let contended = home.try_lock().is_err();
        let got_claude = reader.catalog(PanelKind::Claude);
        let got_codex = reader.catalog(PanelKind::Codex);
        let elapsed = started.elapsed();

        let _ = release_tx.send(());
        holder.join().expect("holder thread joined");

        assert!(contended, "home service mutex must be contended during read");
        assert!(
            elapsed < Duration::from_secs(2),
            "reading through AgentModelReader must not block on home lock ({elapsed:?})"
        );
        assert_eq!(got_claude, Some(claude));
        assert_eq!(got_codex, None);

        home.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop(Duration::from_millis(200));
        assert_eq!(reader.catalog(PanelKind::Claude), None);
    }
}
