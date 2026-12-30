mod homes;
mod identity;
mod tokens;
mod view;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub use self::homes::{MAX_SAVED_HOMES, SavedHome, SyncMode, normalize_home_ws_url};
pub use self::view::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION};
use horizon_sync_protocol::{
    DeviceRole, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_H264_FPS, MAX_LABEL_CHARS, MIN_DEVICE_FPS,
    MIN_DEVICE_FRAMEBUFFER_HEIGHT, validate_sync_id,
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{Error, Result};
use crate::sync::DEFAULT_NETWORK_PROXY_PORT;

const fn default_network_proxy_port() -> u16 {
    DEFAULT_NETWORK_PROXY_PORT
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_default_network_proxy_port(port: &u16) -> bool {
    *port == DEFAULT_NETWORK_PROXY_PORT
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    #[default]
    Full,
    ViewAndApprove,
}

impl SyncRole {
    #[must_use]
    pub const fn to_device_role(self) -> DeviceRole {
        [DeviceRole::Full, DeviceRole::ViewAndApprove][matches!(self, Self::ViewAndApprove) as usize]
    }

    #[must_use]
    pub const fn from_device_role(role: DeviceRole) -> Self {
        [Self::Full, Self::ViewAndApprove][matches!(role, DeviceRole::ViewAndApprove) as usize]
    }
}

/// Default target frame rate cap for mirrored device panels on a home (H.264; JPEG stays capped at 15).
pub const DEFAULT_DEVICE_MIRROR_MAX_FPS: u32 = 30;
/// Minimum allowed `sync.device_mirror.max_fps`.
pub const MIN_DEVICE_MIRROR_MAX_FPS: u32 = MIN_DEVICE_FPS;
/// Maximum allowed `sync.device_mirror.max_fps`.
pub const MAX_DEVICE_MIRROR_MAX_FPS: u32 = MAX_DEVICE_H264_FPS;
/// Default maximum encoded height for mirrored device panels on a home.
pub const DEFAULT_DEVICE_MIRROR_MAX_HEIGHT: u32 = 1_080;
/// Minimum allowed `sync.device_mirror.max_height`.
pub const MIN_DEVICE_MIRROR_MAX_HEIGHT: u32 = MIN_DEVICE_FRAMEBUFFER_HEIGHT;
/// Maximum allowed `sync.device_mirror.max_height`.
pub const MAX_DEVICE_MIRROR_MAX_HEIGHT: u32 = MAX_DEVICE_FRAMEBUFFER_HEIGHT;
/// Default share of one CPU core (percent) for all device encoders of this home together.
pub const DEFAULT_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT: u32 = 50;
/// Minimum allowed `sync.device_mirror.encode_budget_percent`.
pub const MIN_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT: u32 = 25;
/// Maximum allowed `sync.device_mirror.encode_budget_percent`.
pub const MAX_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT: u32 = 400;

/// Codec policy for home-side VNC device panel mirroring (`sync.device_mirror.video_codec`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DeviceMirrorVideoCodec {
    #[default]
    Auto,
    Jpeg,
}

impl DeviceMirrorVideoCodec {
    #[must_use]
    pub const fn allows_h264(self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// Home-side VNC device mirroring limits and codec selection (`sync.device_mirror`).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct DeviceMirrorConfig {
    pub video_codec: DeviceMirrorVideoCodec,
    pub max_fps: u32,
    pub max_height: u32,
    pub encode_budget_percent: u32,
}

impl Default for DeviceMirrorConfig {
    fn default() -> Self {
        Self {
            video_codec: DeviceMirrorVideoCodec::Auto,
            max_fps: DEFAULT_DEVICE_MIRROR_MAX_FPS,
            max_height: DEFAULT_DEVICE_MIRROR_MAX_HEIGHT,
            encode_budget_percent: DEFAULT_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT,
        }
    }
}

impl DeviceMirrorConfig {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// # Errors
    /// Returns [`Error::Config`] when any device mirror bound is outside its allowed range.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_DEVICE_MIRROR_MAX_FPS..=MAX_DEVICE_MIRROR_MAX_FPS).contains(&self.max_fps) {
            return Err(Error::Config(format!(
                "sync.device_mirror.max_fps must be between {MIN_DEVICE_MIRROR_MAX_FPS} and {MAX_DEVICE_MIRROR_MAX_FPS}"
            )));
        }
        if !(MIN_DEVICE_MIRROR_MAX_HEIGHT..=MAX_DEVICE_MIRROR_MAX_HEIGHT).contains(&self.max_height) {
            return Err(Error::Config(format!(
                "sync.device_mirror.max_height must be between {MIN_DEVICE_MIRROR_MAX_HEIGHT} and {MAX_DEVICE_MIRROR_MAX_HEIGHT}"
            )));
        }
        if !(MIN_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT..=MAX_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT)
            .contains(&self.encode_budget_percent)
        {
            return Err(Error::Config(format!(
                "sync.device_mirror.encode_budget_percent must be between {MIN_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT} and {MAX_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT}"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct SyncConfig {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Clone::clone")]
    pub guided_setup: bool,
    #[serde(default, skip_serializing_if = "SyncMode::is_off")]
    pub mode: SyncMode,
    pub hub_url: String,
    pub node_id: String,
    pub device_id: String,
    #[serde(alias = "device_name")]
    pub display_name: String,
    pub role: SyncRole,
    pub publish_local: bool,
    #[serde(alias = "mirror_remote")]
    pub subscribe_remote: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub homes: Vec<SavedHome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_home_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_panel_file_fetch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub predictive_echo: bool,
    #[serde(
        default = "default_network_proxy_port",
        skip_serializing_if = "is_default_network_proxy_port"
    )]
    pub network_proxy_port: u16,
    #[serde(default, skip_serializing_if = "DeviceMirrorConfig::is_default")]
    pub device_mirror: DeviceMirrorConfig,
}

impl Default for SyncConfig {
    fn default() -> Self {
        let (hub_url, node_id, device_id, display_name) = Default::default();
        let (enabled, role, publish_local, subscribe_remote) = (true, SyncRole::Full, true, true);
        Self {
            enabled,
            guided_setup: true,
            mode: SyncMode::Off,
            hub_url,
            node_id,
            device_id,
            display_name,
            role,
            publish_local,
            subscribe_remote,
            homes: Vec::new(),
            active_home_id: None,
            allow_panel_file_fetch: false,
            predictive_echo: false,
            network_proxy_port: DEFAULT_NETWORK_PROXY_PORT,
            device_mirror: DeviceMirrorConfig::default(),
        }
    }
}

impl super::Config {
    /// Changes when a running sync client or home must start again to use the settings.
    /// A connection declares its conversation support one time, in its first message.
    #[must_use]
    pub fn sync_runtime_fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (self.sync.fingerprint(), self.features.conversation_view).hash(&mut h);
        h.finish()
    }
}

impl SyncConfig {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub const fn device_role(&self) -> DeviceRole {
        self.role.to_device_role()
    }

    pub const fn set_device_role(&mut self, role: DeviceRole) {
        self.role = SyncRole::from_device_role(role);
    }

    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        let active = self.active_home().map(|home| (&home.id, &home.address, home.role));
        (
            self,
            self.effective_enabled(),
            self.effective_guided_setup(),
            self.is_configured(),
            self.resolved_hub_url(),
            self.effective_role(),
            active,
        )
            .hash(&mut h);
        h.finish()
    }

    #[must_use]
    pub fn effective_enabled(&self) -> bool {
        env_bool("HORIZON_SYNC_V2")
            .or_else(|| env_bool("HORIZON_SYNC_ENABLED"))
            .unwrap_or(self.enabled)
    }

    #[must_use]
    pub fn effective_guided_setup(&self) -> bool {
        env_bool("HORIZON_SYNC_GUIDED_SETUP").unwrap_or(self.guided_setup)
    }

    #[must_use]
    pub fn effective_hub_url(&self) -> String {
        if self.mode == SyncMode::Off {
            self.resolved_hub_url().unwrap_or_default()
        } else {
            String::new()
        }
    }

    /// # Errors
    /// Returns [`Error::Config`] when configured sync URLs, identifiers, labels, or saved homes are invalid.
    pub fn validate(&self) -> Result<()> {
        let url = self.hub_url.trim();
        if !url.is_empty() {
            let parsed = Url::parse(url).map_err(|e| Error::Config(format!("sync.hub_url: {e}")))?;
            if parsed.scheme() != "ws" || parsed.host_str().is_none_or(str::is_empty) {
                return Err(Error::Config("sync.hub_url must be a ws:// URL with a host".into()));
            }
        }
        if let Some(nid) = non_empty(&self.node_id) {
            validate_sync_id(&nid, "sync.node_id").map_err(|e| Error::Config(format!("sync.node_id: {e}")))?;
        }
        if let Some(did) = non_empty(&self.device_id) {
            validate_sync_id(&did, "sync.device_id").map_err(|e| Error::Config(format!("sync.device_id: {e}")))?;
        }
        if self.display_name.chars().count() > MAX_LABEL_CHARS {
            return Err(Error::Config(format!("sync.display_name exceeds {MAX_LABEL_CHARS}")));
        }
        self.device_mirror.validate()?;
        self.validate_homes()
    }
}

fn env_bool(name: &str) -> Option<bool> {
    match env_trimmed(name).as_deref() {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v == "0" || v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

pub(super) fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| non_empty(&v))
}

pub(super) fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests;
