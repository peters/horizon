//! Horizon Sync runtime: authenticated WebSocket host/client workers, terminal
//! ANSI scrollback mirroring, attention mirroring, and browser session bridging.
//!
//! Trust boundary rules live in `docs/review/trust-boundaries/sync-relay.md`.

pub mod browser_bridge;
pub mod client;
pub mod host;
mod transport;

use std::fmt;
use std::io::Read as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use horizon_sync_protocol::{
    MAX_LABEL_CHARS, SyncAttention, SyncPanelKind, sanitize_label, validate_sync_id, validate_token_format,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroize as _;

pub use client::SyncClient;
pub use host::SyncHost;

use crate::Attention;
use crate::agents::AgentStatus;
use crate::board::Board;
use crate::horizon_home::HorizonHome;
use crate::panel::{Panel, PanelId, PanelKind};

const MAX_SYNC_CONFIG_FILE_BYTES: u64 = 16_384;
const MAX_TOKEN_FILE_BYTES: u64 = 1_024;

/// Event-driven wake callback invoked from background sync worker threads when
/// inbound state, snapshots, events, or commands arrive.
pub type SyncWake = Arc<dyn Fn() + Send + Sync>;

#[must_use]
pub fn noop_sync_wake() -> SyncWake {
    Arc::new(|| {})
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SyncConfigError {
    #[error("invalid sync relay URL: {0}")]
    InvalidUrl(String),
    #[error("sync relay URL must use ws:// or wss:// scheme")]
    UnsupportedScheme,
    #[error("non-loopback plaintext ws:// connection requires an explicitly configured token")]
    NonLoopbackRequiresExplicitToken,
    #[error("invalid sync token: {0}")]
    InvalidToken(String),
    #[error("invalid sync device_id: {0}")]
    InvalidDeviceId(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    Host,
    Client,
}

#[derive(Clone)]
pub struct SyncConfig {
    pub role: SyncRole,
    pub url: String,
    pub token: String,
    pub token_is_explicit: bool,
    pub device_id: String,
    pub device_name: String,
    pub cache_path: PathBuf,
}

impl SyncConfig {
    /// Validate relay URL scheme, host, token format, non-loopback token policy, and device ID.
    ///
    /// Note: `ws://` over untrusted networks is unencrypted at the transport layer and
    /// must only be used over a private encrypted tunnel (such as Tailscale or SSH port
    /// forwarding); untrusted networks require `wss://` TLS termination.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] when URL, token, or identifier checks fail.
    pub fn validate(&self) -> Result<(), SyncConfigError> {
        let parsed = Url::parse(&self.url).map_err(|err| SyncConfigError::InvalidUrl(err.to_string()))?;
        match parsed.scheme() {
            "ws" | "wss" => {}
            _ => return Err(SyncConfigError::UnsupportedScheme),
        }
        let Some(host_str) = parsed.host_str() else {
            return Err(SyncConfigError::InvalidUrl("missing host".to_string()));
        };
        validate_token_format(&self.token).map_err(|err| SyncConfigError::InvalidToken(err.to_string()))?;
        validate_sync_id(&self.device_id, "device_id")
            .map_err(|err| SyncConfigError::InvalidDeviceId(err.to_string()))?;

        if parsed.scheme() == "ws" && !is_loopback_host(host_str) && !self.token_is_explicit {
            return Err(SyncConfigError::NonLoopbackRequiresExplicitToken);
        }
        Ok(())
    }

    #[must_use]
    pub fn is_plaintext_non_loopback(&self) -> bool {
        let Ok(parsed) = Url::parse(&self.url) else {
            return false;
        };
        parsed.scheme() == "ws" && parsed.host_str().is_some_and(|h| !is_loopback_host(h))
    }
}

impl fmt::Debug for SyncConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncConfig")
            .field("role", &self.role)
            .field("url", &self.url)
            .field("token", &"[REDACTED]")
            .field("token_is_explicit", &self.token_is_explicit)
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("cache_path", &self.cache_path)
            .finish()
    }
}

impl Drop for SyncConfig {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncFileConfig {
    role: Option<SyncRole>,
    url: Option<String>,
    token: Option<String>,
    token_file: Option<PathBuf>,
    device_name: Option<String>,
}

#[derive(Default)]
pub struct SyncTickOutcome {
    pub changed_panels: Vec<PanelId>,
    pub layout_changed: bool,
    pub attention_changed: bool,
    pub fit_workspace: Option<crate::workspace::WorkspaceId>,
    /// Coalesced follow-up delay when bursty host output was throttled; `None` when idle.
    pub next_repaint_after: Option<Duration>,
}

pub enum SyncRuntime {
    Host(SyncHost),
    Client(SyncClient),
}

impl SyncRuntime {
    /// Load sync configuration from `HORIZON_SYNC_*` environment variables or
    /// `<horizon_home>/sync.json` and start the background worker if enabled and valid.
    #[must_use]
    pub fn from_home(home: &HorizonHome, wake: SyncWake) -> Option<Self> {
        let cfg = SyncConfig::load(home.root())?;
        Self::try_start(cfg, wake).ok()
    }

    /// Validate `config` and start the background sync worker with `wake`.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start(config: SyncConfig, wake: SyncWake) -> Result<Self, SyncConfigError> {
        config.validate()?;
        if config.is_plaintext_non_loopback() {
            tracing::warn!(
                url = %config.url,
                "Horizon Sync uses plaintext ws:// to a non-loopback host; route traffic through a private encrypted tunnel (Tailscale/SSH) or switch to wss://"
            );
        }
        Ok(match config.role {
            SyncRole::Host => Self::Host(SyncHost::start_validated(config, wake)),
            SyncRole::Client => Self::Client(SyncClient::start_validated(config, wake)),
        })
    }

    /// Validate `config` and start the background sync worker without a UI wake callback.
    ///
    /// # Errors
    /// Returns [`SyncConfigError`] if `config` fails URL, token, or identifier validation.
    pub fn try_start_headless(config: SyncConfig) -> Result<Self, SyncConfigError> {
        Self::try_start(config, noop_sync_wake())
    }

    #[must_use]
    pub const fn is_client_mode(&self) -> bool {
        matches!(self, Self::Client(_))
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        match self {
            Self::Host(h) => h.is_online(),
            Self::Client(c) => c.is_online(),
        }
    }

    #[must_use]
    pub fn status_label(&self) -> String {
        match self {
            Self::Host(h) => h.status_label(),
            Self::Client(c) => c.status_label(),
        }
    }

    #[must_use]
    pub fn synced_panel_attention(&self, panel_local_id: &str) -> Option<Attention> {
        match self {
            Self::Host(_) => None,
            Self::Client(c) => c.panel_attention(panel_local_id),
        }
    }

    pub fn tick(&mut self, board: &mut Board) -> SyncTickOutcome {
        self.tick_with_attention(board, |_| Attention::Idle)
    }

    pub fn tick_with_attention(
        &mut self,
        board: &mut Board,
        panel_attention: impl Fn(&Panel) -> Attention,
    ) -> SyncTickOutcome {
        match self {
            Self::Host(h) => h.tick_with_attention(board, panel_attention),
            Self::Client(c) => c.tick(board),
        }
    }

    #[must_use]
    pub fn request_remote_panel(
        &self,
        workspace_local_id: &str,
        kind: PanelKind,
        command: Option<String>,
        name: Option<String>,
    ) -> bool {
        match self {
            Self::Host(_) => false,
            Self::Client(c) => c.request_create_panel(workspace_local_id, to_sync_panel_kind(kind), command, name),
        }
    }

    #[must_use]
    pub fn request_remote_workspace(&self, name: &str) -> bool {
        match self {
            Self::Host(_) => false,
            Self::Client(c) => c.request_create_workspace(name),
        }
    }
}

impl SyncConfig {
    /// Check whether the current process is configured as a valid Sync Client mirror.
    #[must_use]
    pub fn is_client_configured(home_root: &Path) -> bool {
        Self::load(home_root).is_some_and(|c| c.role == SyncRole::Client)
    }

    #[must_use]
    pub fn load(home_root: &Path) -> Option<Self> {
        let file_cfg: SyncFileConfig = read_regular_bounded(&home_root.join("sync.json"), MAX_SYNC_CONFIG_FILE_BYTES)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let role = std::env::var("HORIZON_SYNC_ROLE")
            .ok()
            .and_then(|raw| match raw.trim().to_ascii_lowercase().as_str() {
                "host" => Some(SyncRole::Host),
                "client" => Some(SyncRole::Client),
                _ => None,
            })
            .or(file_cfg.role)?;

        let url = std::env::var("HORIZON_SYNC_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| file_cfg.url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))?;

        let env_token = std::env::var("HORIZON_SYNC_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let file_inline_token = file_cfg.token.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let explicit_token_file = file_cfg.token_file.is_some();
        let token_path = file_cfg.token_file.unwrap_or_else(|| home_root.join("relay.token"));

        let (token, token_is_explicit) = if let Some(tok) = env_token {
            (tok, true)
        } else if let Some(tok) = file_inline_token {
            (tok, true)
        } else {
            let tok = read_regular_bounded(&token_path, MAX_TOKEN_FILE_BYTES)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())?;
            (tok, explicit_token_file || has_private_mode(&token_path))
        };

        let raw_name = std::env::var("HORIZON_SYNC_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or(file_cfg.device_name)
            .unwrap_or_else(default_hostname);
        let clean_name = sanitize_label(&raw_name, MAX_LABEL_CHARS);
        let device_name = if clean_name.is_empty() {
            "horizon-device".to_string()
        } else {
            clean_name
        };

        let id_path = home_root.join("sync-device-id");
        let device_id = read_regular_bounded(&id_path, 256)
            .map(|s| s.trim().to_string())
            .filter(|s| validate_sync_id(s, "device_id").is_ok())
            .unwrap_or_else(|| {
                let generated = Uuid::new_v4().to_string();
                write_private_small_file(&id_path, format!("{generated}\n").as_bytes());
                generated
            });

        let cfg = Self {
            role,
            url,
            token,
            token_is_explicit,
            device_id,
            device_name,
            cache_path: home_root.join("sync-client-cache.json"),
        };
        if let Err(error) = cfg.validate() {
            tracing::warn!("ignoring invalid Horizon Sync configuration: {error}");
            return None;
        }
        Some(cfg)
    }
}

pub(crate) fn read_regular_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut out = String::new();
    file.by_ref().take(max_bytes).read_to_string(&mut out).ok()?;
    Some(out)
}

fn has_private_mode(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::symlink_metadata(path)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.mode().trailing_zeros() >= 6)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

fn write_private_small_file(path: &Path, contents: &[u8]) {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(path) {
        use std::io::Write as _;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        let _ = file.write_all(contents);
    }
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn default_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "horizon-device".to_string())
}

#[must_use]
pub const fn to_sync_panel_kind(kind: PanelKind) -> SyncPanelKind {
    match kind {
        PanelKind::Shell => SyncPanelKind::Shell,
        PanelKind::Ssh => SyncPanelKind::Ssh,
        PanelKind::Codex => SyncPanelKind::Codex,
        PanelKind::Claude => SyncPanelKind::Claude,
        PanelKind::OpenCode => SyncPanelKind::OpenCode,
        PanelKind::Agy => SyncPanelKind::Agy,
        PanelKind::KiloCode => SyncPanelKind::KiloCode,
        PanelKind::Pi => SyncPanelKind::Pi,
        PanelKind::Grok => SyncPanelKind::Grok,
        PanelKind::Command => SyncPanelKind::Command,
        PanelKind::Browser => SyncPanelKind::Browser,
        PanelKind::Device => SyncPanelKind::Device,
    }
}

#[must_use]
pub const fn from_sync_panel_kind(kind: SyncPanelKind) -> PanelKind {
    match kind {
        SyncPanelKind::Shell => PanelKind::Shell,
        SyncPanelKind::Ssh => PanelKind::Ssh,
        SyncPanelKind::Codex => PanelKind::Codex,
        SyncPanelKind::Claude => PanelKind::Claude,
        SyncPanelKind::OpenCode => PanelKind::OpenCode,
        SyncPanelKind::Agy => PanelKind::Agy,
        SyncPanelKind::KiloCode => PanelKind::KiloCode,
        SyncPanelKind::Pi => PanelKind::Pi,
        SyncPanelKind::Grok => PanelKind::Grok,
        SyncPanelKind::Command => PanelKind::Command,
        SyncPanelKind::Browser => PanelKind::Browser,
        SyncPanelKind::Device => PanelKind::Device,
    }
}

#[must_use]
pub const fn to_sync_attention(attention: Attention) -> SyncAttention {
    match attention {
        Attention::Working => SyncAttention::Working,
        Attention::Background => SyncAttention::Background,
        Attention::Done => SyncAttention::Done,
        Attention::NeedsYou => SyncAttention::NeedsYou,
        Attention::Idle => SyncAttention::Idle,
    }
}

#[must_use]
pub const fn from_sync_attention(attention: SyncAttention) -> Attention {
    match attention {
        SyncAttention::Working => Attention::Working,
        SyncAttention::Background => Attention::Background,
        SyncAttention::Done => Attention::Done,
        SyncAttention::NeedsYou => Attention::NeedsYou,
        SyncAttention::Idle | SyncAttention::Exited => Attention::Idle,
    }
}

#[must_use]
pub fn derive_panel_attention(panel: &Panel, observed: Attention) -> SyncAttention {
    if panel.child_exited() {
        return SyncAttention::Exited;
    }
    if observed != Attention::Idle {
        return to_sync_attention(observed);
    }
    if let Some(browser) = panel.browser()
        && browser.handoff_reason.is_some()
    {
        return SyncAttention::NeedsYou;
    }
    if panel
        .terminal()
        .and_then(crate::terminal::Terminal::pending_work_resume)
        .is_some()
    {
        return SyncAttention::NeedsYou;
    }
    match panel.agent_status() {
        AgentStatus::Working => SyncAttention::Working,
        AgentStatus::Idle => {
            if let Some(term) = panel.terminal()
                && let Some(raw_tail) = term.try_last_lines_text(3)
                && let Some(last_line) = raw_tail.lines().rev().map(str::trim).find(|line| !line.is_empty())
            {
                let lower = last_line.to_ascii_lowercase();
                if lower.ends_with("[y/n]")
                    || lower.ends_with("[y/n]:")
                    || lower.ends_with("(y/n)")
                    || lower.ends_with("(y/n):")
                    || lower.ends_with("allow?")
                    || lower.contains("do you want to")
                {
                    return SyncAttention::NeedsYou;
                }
            }
            SyncAttention::Idle
        }
    }
}

#[cfg(test)]
mod tests;
