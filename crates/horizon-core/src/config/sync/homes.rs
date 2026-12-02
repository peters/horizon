use std::collections::HashSet;

use horizon_sync_protocol::{
    DeviceRole, MAX_ID_BYTES, MAX_LABEL_CHARS, ProtocolValidationError, sanitize_label, validate_sync_id,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{SyncConfig, SyncRole, env_trimmed};
use crate::error::{Error, Result};
use crate::sync::pairing_link::{
    has_forbidden_controls_or_spaces, has_non_whitespace_controls, is_bidi_control, parse_home_endpoint,
};
use crate::sync::{DEFAULT_HUB_PORT, SyncError};

pub const MAX_SAVED_HOMES: usize = 32;
const MAX_HOME_ADDRESS_LEN: usize = 512;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    Off,
    Home,
    Away,
}

impl SyncMode {
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct SavedHome {
    #[serde(alias = "home_id")]
    pub id: String,
    #[serde(alias = "display_name")]
    pub name: String,
    #[serde(alias = "ws_url")]
    pub address: String,
    #[serde(default)]
    pub role: SyncRole,
    #[serde(default)]
    pub paired_at_ms: u64,
    #[serde(default)]
    pub last_used_ms: u64,
}

impl SavedHome {
    /// Derive a deterministic, filesystem-safe sync ID for a home endpoint.
    ///
    /// # Errors
    /// Returns [`SyncError`] if `address` is not a valid home endpoint.
    pub fn id_for_address(address: &str) -> std::result::Result<String, SyncError> {
        let ws_url = normalize_home_ws_url(address)?;
        let d = Sha256::digest(ws_url.as_bytes());
        let suffix = format!("{:02x}{:02x}{:02x}{:02x}", d[0], d[1], d[2], d[3]);
        let slug = endpoint_host_slug(&ws_url, MAX_ID_BYTES.saturating_sub(suffix.len() + 6));
        Ok(if slug.is_empty() {
            format!("home-{suffix}")
        } else {
            format!("home-{slug}-{suffix}")
        })
    }

    /// Normalize this saved home's `address` to a canonical `ws://` or `wss://` hub URL.
    ///
    /// # Errors
    /// Returns [`SyncError`] if `address` is malformed.
    pub fn normalized_ws_url(&self) -> std::result::Result<String, SyncError> {
        normalize_home_ws_url(&self.address)
    }
}

/// Normalize a bare host, `host:port`, `[ipv6]`, `[ipv6]:port`, or `ws://`/`wss://` URL
/// into a canonical `<ws|wss>://<host>:<port><path>` sync hub endpoint.
///
/// # Errors
/// Returns [`SyncError::InvalidUrl`] when `address` is empty, oversized, uses an unsupported
/// scheme, carries userinfo credentials, queries, fragments, whitespace, or control characters,
/// or fails host/port validation.
pub fn normalize_home_ws_url(address: &str) -> std::result::Result<String, SyncError> {
    let has_ctrl = has_non_whitespace_controls(address)
        || address
            .chars()
            .any(|c| matches!(c, '\r' | '\n' | '\t') || is_bidi_control(c));
    if has_ctrl {
        return Err(invalid_url("home address must not contain control characters"));
    }
    let trimmed = address.trim_matches(' ');
    if trimmed.is_empty() {
        return Err(invalid_url("home address must not be empty"));
    }
    if trimmed.len() > MAX_HOME_ADDRESS_LEN {
        return Err(invalid_url("home address exceeds maximum length"));
    }
    if has_forbidden_controls_or_spaces(trimmed) {
        return Err(invalid_url("home address must not contain whitespace or control chars"));
    }
    for (needle, msg) in [
        ('@', "home address must not include userinfo credentials"),
        ('#', "home address must not include a URL fragment"),
        ('?', "home address must not include a query string"),
        ('\\', "home address must not contain backslashes"),
    ] {
        if trimmed.contains(needle) {
            return Err(invalid_url(msg));
        }
    }

    if let Some((scheme_raw, rest)) = trimmed.split_once("://") {
        let scheme = if scheme_raw.eq_ignore_ascii_case("ws") {
            "ws"
        } else if scheme_raw.eq_ignore_ascii_case("wss") {
            "wss"
        } else {
            return Err(SyncError::InvalidUrl(format!(
                "unsupported scheme '{scheme_raw}'; expected ws:// or wss://"
            )));
        };
        let (authority, raw_path) = rest.find('/').map_or((rest, ""), |idx| (&rest[..idx], &rest[idx..]));
        let (host, port_opt) = parse_home_endpoint(authority).map_err(|e| SyncError::InvalidUrl(e.to_string()))?;
        let path = normalize_ws_path(raw_path)?;
        return Ok(format!(
            "{scheme}://{host}:{}{path}",
            port_opt.unwrap_or(DEFAULT_HUB_PORT)
        ));
    }

    let (host, port_opt) = parse_home_endpoint(trimmed).map_err(|e| SyncError::InvalidUrl(e.to_string()))?;
    Ok(format!("ws://{host}:{}/sync", port_opt.unwrap_or(DEFAULT_HUB_PORT)))
}

fn invalid_url(msg: &str) -> SyncError {
    SyncError::InvalidUrl(msg.into())
}

pub(super) fn validate_home_id(home_id: &str) -> std::result::Result<(), ProtocolValidationError> {
    validate_sync_id(home_id, "home_id")?;
    if home_id == "." || home_id.contains("..") || home_id.contains(['/', '\\', '\0', ':']) {
        return Err(ProtocolValidationError::InvalidId("home_id"));
    }
    Ok(())
}

fn normalize_ws_path(raw_path: &str) -> std::result::Result<&str, SyncError> {
    let trimmed = raw_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok("/sync");
    }
    let valid_segments = trimmed.starts_with('/')
        && trimmed[1..]
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && seg.as_bytes().iter().all(u8::is_ascii_graphic));
    valid_segments
        .then_some(trimmed)
        .ok_or_else(|| invalid_url("invalid WebSocket path"))
}

fn endpoint_host_slug(ws_url: &str, max_len: usize) -> String {
    let after_scheme = ws_url.split_once("://").map_or(ws_url, |(_, rest)| rest);
    let authority = after_scheme.split('/').next().unwrap_or("");
    let raw_host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or(""),
        |s| s.split(']').next().unwrap_or(""),
    );
    let mut out = String::with_capacity(raw_host.len().min(max_len));
    for b in raw_host.bytes() {
        if out.len() >= max_len {
            break;
        }
        if b.is_ascii_alphanumeric() {
            out.push(char::from(b.to_ascii_lowercase()));
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

impl SyncConfig {
    #[must_use]
    pub fn active_home(&self) -> Option<&SavedHome> {
        let id = self.active_home_id.as_deref()?.trim();
        (!id.is_empty()).then(|| self.find_home(id)).flatten()
    }

    pub fn active_home_mut(&mut self) -> Option<&mut SavedHome> {
        let id = self.active_home_id.as_deref()?.trim().to_string();
        (!id.is_empty())
            .then(|| self.homes.iter_mut().find(|home| home.id == id))
            .flatten()
    }

    #[must_use]
    pub fn find_home(&self, id: &str) -> Option<&SavedHome> {
        let target = id.trim();
        self.homes.iter().find(|home| home.id == target)
    }

    #[must_use]
    pub fn find_home_by_address(&self, address: &str) -> Option<&SavedHome> {
        let target_ws = normalize_home_ws_url(address).ok()?;
        self.homes
            .iter()
            .find(|home| normalize_home_ws_url(&home.address).ok().as_deref() == Some(target_ws.as_str()))
    }

    /// Insert or update a [`SavedHome`], deduplicating by `id` or normalized WebSocket URL
    /// and enforcing [`MAX_SAVED_HOMES`].
    ///
    /// # Errors
    /// Returns [`Error::Config`] if `home.id` or `home.address` is invalid or the list is full.
    pub fn upsert_home(&mut self, mut home: SavedHome) -> Result<()> {
        if home.id.len() != home.id.trim().len() {
            home.id = home.id.trim().to_string();
        }
        validate_home_id(&home.id).map_err(|e| Error::Config(format!("sync.homes.id: {e}")))?;
        home.address =
            normalize_home_ws_url(&home.address).map_err(|e| Error::Config(format!("sync.homes.address: {e}")))?;
        let cleaned_name = sanitize_label(&home.name, MAX_LABEL_CHARS);
        home.name = if cleaned_name.is_empty() {
            home.id.clone()
        } else {
            cleaned_name
        };
        let target_id = home.id.clone();
        let target_addr = home.address.clone();
        let matches_target = |entry: &SavedHome| {
            entry.id == target_id || normalize_home_ws_url(&entry.address).ok().as_deref() == Some(target_addr.as_str())
        };

        if let Some(first_idx) = self.homes.iter().position(matches_target) {
            let active_matched = self.active_home_id.as_deref().is_some_and(|active_id| {
                self.homes
                    .iter()
                    .any(|entry| matches_target(entry) && entry.id == active_id)
            });
            let prev = &self.homes[first_idx];
            if home.paired_at_ms == 0 {
                home.paired_at_ms = prev.paired_at_ms;
            }
            if home.last_used_ms == 0 {
                home.last_used_ms = prev.last_used_ms;
            }
            self.homes[first_idx] = home;
            let mut idx = 0usize;
            self.homes.retain(|entry| {
                let keep = idx == first_idx || !matches_target(entry);
                idx += 1;
                keep
            });
            if active_matched {
                self.active_home_id = Some(target_id);
            }
            return Ok(());
        }

        if self.homes.len() >= MAX_SAVED_HOMES {
            return Err(Error::Config(format!(
                "sync.homes exceeds maximum of {MAX_SAVED_HOMES}"
            )));
        }
        self.homes.push(home);
        Ok(())
    }

    pub fn select_active_home(&mut self, id: &str, now_ms: u64) -> bool {
        let target = id.trim();
        let Some(home) = self.homes.iter_mut().find(|entry| entry.id == target) else {
            return false;
        };
        if now_ms > 0 {
            home.last_used_ms = now_ms;
        }
        self.active_home_id = Some(home.id.clone());
        self.mode = SyncMode::Away;
        true
    }

    pub fn remove_home(&mut self, id: &str) -> Option<SavedHome> {
        let idx = self.homes.iter().position(|entry| entry.id == id.trim())?;
        let removed = self.homes.remove(idx);
        if self.active_home_id.as_deref() == Some(removed.id.as_str()) {
            if let Some(next) = self.homes.iter().max_by_key(|h| (h.last_used_ms, h.paired_at_ms)) {
                self.active_home_id = Some(next.id.clone());
            } else {
                self.active_home_id = None;
                if self.mode == SyncMode::Away {
                    self.mode = SyncMode::Off;
                }
            }
        }
        Some(removed)
    }

    #[must_use]
    pub fn is_advanced_hub_configured(&self) -> bool {
        let has_hub_url = env_trimmed("HORIZON_SYNC_HUB_URL").is_some() || !self.hub_url.trim().is_empty();
        self.mode == SyncMode::Off && has_hub_url && (self.publish_local || self.subscribe_remote)
    }

    #[must_use]
    pub fn is_configured(&self) -> bool {
        match self.mode {
            SyncMode::Home => true,
            SyncMode::Away => self.active_home().is_some(),
            SyncMode::Off => self.is_advanced_hub_configured(),
        }
    }

    #[must_use]
    pub fn resolved_hub_url(&self) -> Option<String> {
        match self.mode {
            SyncMode::Home => None,
            SyncMode::Away => normalize_home_ws_url(&self.active_home()?.address).ok(),
            SyncMode::Off => self
                .is_advanced_hub_configured()
                .then(|| env_trimmed("HORIZON_SYNC_HUB_URL").unwrap_or_else(|| self.hub_url.trim().to_string())),
        }
    }

    #[must_use]
    pub fn effective_role(&self) -> SyncRole {
        match self.mode {
            SyncMode::Home => SyncRole::Full,
            SyncMode::Away => self.active_home().map_or(self.role, |home| home.role),
            SyncMode::Off => self.role,
        }
    }

    #[must_use]
    pub fn effective_device_role(&self) -> DeviceRole {
        self.effective_role().to_device_role()
    }

    pub(super) fn validate_homes(&self) -> Result<()> {
        if self.homes.len() > MAX_SAVED_HOMES {
            return Err(Error::Config(format!(
                "sync.homes exceeds maximum of {MAX_SAVED_HOMES}"
            )));
        }
        let mut seen_ids = HashSet::with_capacity(self.homes.len());
        let mut seen_urls = HashSet::with_capacity(self.homes.len());
        for home in &self.homes {
            if home.id != home.id.trim() {
                return Err(Error::Config(
                    "sync.homes.id must not have surrounding whitespace".into(),
                ));
            }
            validate_home_id(&home.id).map_err(|e| Error::Config(format!("sync.homes.id: {e}")))?;
            if !seen_ids.insert(home.id.as_str()) {
                return Err(Error::Config(format!("duplicate sync.homes.id '{}'", home.id)));
            }
            if home.name.trim().is_empty()
                || home.name.chars().count() > MAX_LABEL_CHARS
                || home.name.chars().any(char::is_control)
            {
                return Err(Error::Config(format!("invalid sync.homes.name for '{}'", home.id)));
            }
            let ws_url =
                normalize_home_ws_url(&home.address).map_err(|e| Error::Config(format!("sync.homes.address: {e}")))?;
            if !seen_urls.insert(ws_url) {
                return Err(Error::Config(format!("duplicate sync.homes.address for '{}'", home.id)));
            }
        }
        if let Some(active_id) = &self.active_home_id {
            if active_id != active_id.trim() {
                return Err(Error::Config("sync.active_home_id must not have whitespace".into()));
            }
            validate_home_id(active_id).map_err(|e| Error::Config(format!("sync.active_home_id: {e}")))?;
            if !seen_ids.contains(active_id.as_str()) {
                return Err(Error::Config(format!("sync.active_home_id '{active_id}' not found")));
            }
        }
        Ok(())
    }
}
