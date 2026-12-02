mod identity;
mod tokens;
mod view;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub use self::view::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION};
use horizon_sync_protocol::{DeviceRole, MAX_LABEL_CHARS, validate_sync_id};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    #[default]
    Full,
    ViewAndApprove,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct SyncConfig {
    pub enabled: bool,
    pub hub_url: String,
    pub node_id: String,
    pub device_id: String,
    pub display_name: String,
    pub role: SyncRole,
    pub publish_local: bool,
    pub subscribe_remote: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        let (hub_url, node_id, device_id, display_name) = Default::default();
        let (enabled, role, publish_local, subscribe_remote) = (true, SyncRole::Full, true, true);
        Self {
            enabled,
            hub_url,
            node_id,
            device_id,
            display_name,
            role,
            publish_local,
            subscribe_remote,
        }
    }
}

impl SyncConfig {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub const fn device_role(&self) -> DeviceRole {
        [DeviceRole::Full, DeviceRole::ViewAndApprove][matches!(self.role, SyncRole::ViewAndApprove) as usize]
    }

    pub const fn set_device_role(&mut self, role: DeviceRole) {
        self.role = [SyncRole::Full, SyncRole::ViewAndApprove][matches!(role, DeviceRole::ViewAndApprove) as usize];
    }

    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (self, self.effective_enabled(), self.effective_hub_url()).hash(&mut h);
        h.finish()
    }

    #[must_use]
    pub fn effective_enabled(&self) -> bool {
        env_bool("HORIZON_SYNC_V2")
            .or_else(|| env_bool("HORIZON_SYNC_ENABLED"))
            .unwrap_or(self.enabled)
    }

    #[must_use]
    pub fn effective_hub_url(&self) -> String {
        env_trimmed("HORIZON_SYNC_HUB_URL").unwrap_or_else(|| self.hub_url.trim().into())
    }

    /// # Errors
    /// Returns [`Error::Config`] when configured sync URLs, identifiers, or labels are invalid.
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
        Ok(())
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
