use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use horizon_sync_protocol::{
    Attention as SyncAttention, BoardSummary as SyncBoardSummary, DeviceRole, InputOutcome as SyncInputOutcome,
    MAX_ID_BYTES, MAX_LABEL_CHARS, PanelKind as SyncPanelKind, PanelRef as SyncPanelRef, sanitize_label,
    validate_sync_id, validate_token_format,
};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

use crate::attention::Attention;
use crate::error::{Error, Result};
use crate::panel::PanelKind;
use crate::sync::SyncInputRecord;

const fn default_true() -> bool {
    true
}

const KINDS: [(PanelKind, SyncPanelKind); 12] = [
    (PanelKind::Shell, SyncPanelKind::Shell),
    (PanelKind::Ssh, SyncPanelKind::Ssh),
    (PanelKind::Codex, SyncPanelKind::Codex),
    (PanelKind::Claude, SyncPanelKind::Claude),
    (PanelKind::OpenCode, SyncPanelKind::OpenCode),
    (PanelKind::Agy, SyncPanelKind::Agy),
    (PanelKind::KiloCode, SyncPanelKind::KiloCode),
    (PanelKind::Pi, SyncPanelKind::Pi),
    (PanelKind::Grok, SyncPanelKind::Grok),
    (PanelKind::Command, SyncPanelKind::Command),
    (PanelKind::Browser, SyncPanelKind::Browser),
    (PanelKind::Device, SyncPanelKind::Device),
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    #[default]
    Full,
    ViewAndApprove,
}

impl SyncRole {
    #[must_use]
    pub const fn to_device_role(self) -> DeviceRole {
        match self {
            Self::Full => DeviceRole::Full,
            Self::ViewAndApprove => DeviceRole::ViewAndApprove,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "Full access",
            Self::ViewAndApprove => "View & approve",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct SyncConfig {
    pub enabled: bool,
    pub hub_url: String,
    pub node_id: String,
    pub device_id: String,
    pub display_name: String,
    pub role: SyncRole,
    #[serde(default = "default_true")]
    pub publish_local: bool,
    #[serde(default = "default_true")]
    pub subscribe_remote: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hub_url: String::new(),
            node_id: String::new(),
            device_id: String::new(),
            display_name: String::new(),
            role: SyncRole::Full,
            publish_local: true,
            subscribe_remote: true,
        }
    }
}

impl SyncConfig {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub fn effective_enabled(&self) -> bool {
        match env_trimmed("HORIZON_SYNC_ENABLED").as_deref() {
            Some(v) if v == "1" || v.eq_ignore_ascii_case("true") => true,
            Some(v) if v == "0" || v.eq_ignore_ascii_case("false") => false,
            _ => self.enabled,
        }
    }

    #[must_use]
    pub fn effective_hub_url(&self) -> String {
        env_trimmed("HORIZON_SYNC_HUB_URL").unwrap_or_else(|| self.hub_url.trim().to_string())
    }

    #[must_use]
    pub fn effective_identity(&self) -> (String, String, String) {
        let host = env_trimmed("HOSTNAME").map(|s| slug_id(&s)).filter(|s| !s.is_empty());
        let raw_node = env_trimmed("HORIZON_SYNC_NODE_ID")
            .or_else(|| non_empty(&self.node_id))
            .or(host);
        let node_id = valid_or_slug(raw_node.as_deref().unwrap_or("workstation"), "workstation");
        let dev_fb = slug_id(&format!("dev-{node_id}"));
        let raw_dev = env_trimmed("HORIZON_SYNC_DEVICE_ID").or_else(|| non_empty(&self.device_id));
        let device_id = valid_or_slug(raw_dev.as_deref().unwrap_or(&dev_fb), &dev_fb);
        let raw_name = env_trimmed("HORIZON_SYNC_DISPLAY_NAME").or_else(|| non_empty(&self.display_name));
        let clean = sanitize_label(raw_name.as_deref().unwrap_or(&node_id), MAX_LABEL_CHARS);
        let label = if clean.is_empty() { node_id.clone() } else { clean };
        (node_id, device_id, label)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncTokenKind {
    Subscriber,
    NodePublisher,
}

impl SyncTokenKind {
    const fn spec(self) -> (&'static str, &'static str) {
        match self {
            Self::Subscriber => ("HORIZON_SYNC_TOKEN", "sync-bearer-token"),
            Self::NodePublisher => ("HORIZON_SYNC_NODE_TOKEN", "sync-node-token"),
        }
    }
}

/// # Errors
/// Returns [`Error::State`] if the token file is a symlink, has unsafe permissions, or fails validation.
pub fn read_sync_token(horizon_root: &Path, kind: SyncTokenKind) -> Result<Option<Zeroizing<String>>> {
    let (env_var, _) = kind.spec();
    if let Ok(raw_env) = std::env::var(env_var) {
        let env_z = Zeroizing::new(raw_env);
        let trimmed = env_z.trim();
        if !trimmed.is_empty() {
            validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid {env_var}: {e}")))?;
            return Ok(Some(Zeroizing::new(trimmed.to_string())));
        }
    }
    let path = token_file_path(horizon_root, kind)?;
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Io(e)),
    };
    let regular = !meta.file_type().is_symlink() && meta.file_type().is_file();
    #[cfg(unix)]
    let mode_ok = std::os::unix::fs::MetadataExt::mode(&meta).trailing_zeros() >= 6;
    #[cfg(not(unix))]
    let mode_ok = true;
    if !regular || !mode_ok {
        return Err(Error::State(format!("unsafe sync token file '{}'", path.display())));
    }
    let raw = Zeroizing::new(std::fs::read_to_string(&path)?);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
    Ok(Some(Zeroizing::new(trimmed.to_string())))
}

/// # Errors
/// Returns [`Error::State`] or [`Error::Io`] if validation, permissions, or atomic replacement fails.
pub fn write_sync_token(horizon_root: &Path, kind: SyncTokenKind, token: &str) -> Result<()> {
    let clean = token.trim();
    validate_token_format(clean).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
    let path = token_file_path(horizon_root, kind)?;
    if !horizon_root.exists() {
        std::fs::create_dir_all(horizon_root)?;
        #[cfg(unix)]
        std::fs::set_permissions(horizon_root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink() || m.is_dir()) {
        return Err(Error::State(format!("unsafe sync token target '{}'", path.display())));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = horizon_root.join(format!(".{}.tmp.{}.{stamp}", kind.spec().1, std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(&tmp)?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(clean.as_bytes())?;
        file.sync_all()?;
        #[cfg(unix)]
        std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        std::fs::rename(&tmp, &path)
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io(err));
    }
    Ok(())
}

/// # Errors
/// Returns [`Error::State`] or [`Error::Io`] if `horizon_root` is unsafe or removal fails.
pub fn delete_sync_token(horizon_root: &Path, kind: SyncTokenKind) -> Result<()> {
    match std::fs::remove_file(token_file_path(horizon_root, kind)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncNodeStatusRow {
    pub display_name: String,
    pub online: bool,
    pub panel_count: usize,
    pub is_local: bool,
}

#[must_use]
pub fn node_status_rows(summary: Option<&SyncBoardSummary>, local_node_id: &str) -> Vec<SyncNodeStatusRow> {
    let Some(sum) = summary else { return Vec::new() };
    sum.nodes
        .iter()
        .map(|n| {
            let clean = n.display_name.trim();
            let display_name = if clean.is_empty() {
                n.node_id.clone()
            } else {
                clean.to_string()
            };
            let panel_count = sum.panels.iter().filter(|p| p.node_id == n.node_id).count();
            SyncNodeStatusRow {
                display_name,
                online: n.online,
                panel_count,
                is_local: n.node_id == local_node_id,
            }
        })
        .collect()
}

#[must_use]
pub fn origin_chip_label(dev: &str, online: bool) -> String {
    let c = if dev.trim().is_empty() { "peer" } else { dev.trim() };
    if online {
        format!("On {c}")
    } else {
        format!("On {c} · Offline")
    }
}

#[must_use]
pub fn compute_visible_sync_panels(entries: &[((String, String), bool, bool)]) -> Vec<SyncPanelRef> {
    let mut keys = Vec::new();
    for (k, drawn, fresh) in entries {
        if *drawn || *fresh {
            keys.push(k.clone());
        }
    }
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|(node_id, panel_id)| SyncPanelRef { node_id, panel_id })
        .collect()
}

#[must_use]
pub fn should_request_scrollback_page(
    (sb, hist): (usize, usize),
    (ep, base): (u64, u64),
    last: Option<(u64, u64)>,
) -> Option<(u64, u64)> {
    (ep > 0 && base > 0 && last != Some((ep, base)) && sb > 0 && sb.saturating_add(16) >= hist).then_some((ep, base))
}

pub fn collect_input_failure_notice<S: std::hash::BuildHasher>(
    err: Option<&str>,
    prev: &mut Option<String>,
    recs: &[SyncInputRecord],
    seen: &mut HashSet<u64, S>,
) -> Option<String> {
    let mut out = None;
    if err != prev.as_deref() {
        *prev = err.map(ToOwned::to_owned);
        out = err.map(|e| format!("Sync input rejected: {e}"));
    }
    for r in recs {
        if let Some(oc) = r.outcome
            && seen.insert(r.input_seq)
            && oc != SyncInputOutcome::Delivered
        {
            let why = match oc {
                SyncInputOutcome::Expired => "expired before node reconnected",
                SyncInputOutcome::PromptStale => "prompt already resolved",
                SyncInputOutcome::RoleDenied => "device role is view & approve",
                SyncInputOutcome::TargetMissing => "remote panel closed",
                SyncInputOutcome::Unspecified | SyncInputOutcome::Delivered => "rejected",
            };
            out = Some(format!("Sync input to {} was not delivered ({why})", r.target_node_id));
        }
    }
    out
}

#[must_use]
pub fn to_sync_panel_kind(kind: PanelKind) -> SyncPanelKind {
    KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or(SyncPanelKind::Shell, |(_, sk)| *sk)
}

#[must_use]
pub fn from_sync_panel_kind(raw: i32) -> PanelKind {
    match SyncPanelKind::try_from(raw).unwrap_or(SyncPanelKind::Shell) {
        SyncPanelKind::Browser | SyncPanelKind::Device => PanelKind::Command,
        sk => KINDS
            .iter()
            .find(|(_, c)| *c == sk)
            .map_or(PanelKind::Shell, |(k, _)| *k),
    }
}

#[must_use]
pub const fn to_sync_attention(exited: bool, att: Attention) -> SyncAttention {
    match (exited, att) {
        (true, _) => SyncAttention::Exited,
        (false, Attention::Idle) => SyncAttention::Idle,
        (false, Attention::Working) => SyncAttention::Working,
        (false, Attention::Background) => SyncAttention::Background,
        (false, Attention::Done) => SyncAttention::Done,
        (false, Attention::NeedsYou) => SyncAttention::NeedsYou,
    }
}

fn token_file_path(horizon_root: &Path, kind: SyncTokenKind) -> Result<PathBuf> {
    let sym = std::fs::symlink_metadata(horizon_root).is_ok_and(|m| m.file_type().is_symlink());
    if horizon_root.as_os_str().is_empty() || sym {
        return Err(Error::State("invalid or symlinked sync horizon_root".into()));
    }
    Ok(horizon_root.join(kind.spec().1))
}

fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| non_empty(&v))
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn valid_or_slug(raw: &str, fallback: &str) -> String {
    if validate_sync_id(raw, "id").is_ok() {
        return raw.to_string();
    }
    let s = slug_id(raw);
    if s.is_empty() { fallback.to_string() } else { s }
}

fn slug_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ID_BYTES));
    for b in raw.bytes() {
        if out.len() >= MAX_ID_BYTES {
            break;
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(char::from(b.to_ascii_lowercase()));
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn sync_config_and_view_helpers_round_trip_deterministically() {
        let def = Config::default();
        assert!(!def.sync.enabled && def.sync.publish_local && def.sync.subscribe_remote);
        assert!(!def.to_yaml().expect("yaml").contains("\nsync:"));
        let yaml = "version: 13\nsync:\n  enabled: true\n  hub_url: ws://127.0.0.1:8787/sync\n  node_id: studio-box\n  role: view_and_approve\n  publish_local: false\n";
        let parsed = Config::from_yaml(yaml).expect("parse");
        assert_eq!(parsed.sync.role, SyncRole::ViewAndApprove);
        assert_eq!(
            Config::from_yaml(&parsed.to_yaml().expect("yaml")).expect("rt").sync,
            parsed.sync
        );
        assert!(Config::from_yaml("version: 13\nsync:\n  hub_url: https://bad.example/sync\n").is_err());
        assert!(Config::from_yaml("version: 13\nsync:\n  node_id: 'bad space'\n").is_err());

        let mut raw_vis = Vec::new();
        raw_vis.extend([
            (("b".into(), "2".into()), true, false),
            (("a".into(), "1".into()), false, true),
            (("c".into(), "3".into()), false, false),
        ]);
        let vis = compute_visible_sync_panels(&raw_vis);
        assert_eq!(
            (vis.len(), vis[0].node_id.as_str(), vis[1].node_id.as_str()),
            (2, "a", "b")
        );
        assert_eq!(origin_chip_label("studio-box", true), "On studio-box");
        assert_eq!(origin_chip_label("studio-box", false), "On studio-box · Offline");
        assert_eq!(should_request_scrollback_page((0, 40), (1, 20), None), None);
        assert_eq!(should_request_scrollback_page((30, 40), (1, 20), None), Some((1, 20)));
        assert_eq!(should_request_scrollback_page((30, 40), (1, 20), Some((1, 20))), None);

        let (mut prev, mut seen) = (None, HashSet::new());
        assert!(collect_input_failure_notice(Some("outbox full"), &mut prev, &[], &mut seen).is_some());
        assert!(collect_input_failure_notice(Some("outbox full"), &mut prev, &[], &mut seen).is_none());
        let mut rec = SyncInputRecord::default();
        (rec.input_seq, rec.target_node_id, rec.outcome) = (4, "studio".into(), Some(SyncInputOutcome::RoleDenied));
        let r_msg = collect_input_failure_notice(None, &mut prev, std::slice::from_ref(&rec), &mut seen);
        assert!(r_msg.is_some_and(|m| m.contains("view & approve")));
        assert!(collect_input_failure_notice(None, &mut prev, &[rec], &mut seen).is_none());

        let (mut sum, mut n, mut p) = (
            SyncBoardSummary::default(),
            horizon_sync_protocol::NodeSummary::default(),
            horizon_sync_protocol::PanelSummary::default(),
        );
        (n.node_id, n.display_name, n.online) = ("studio".into(), "Studio".into(), true);
        (p.node_id, p.panel_id) = ("studio".into(), "p1".into());
        sum.nodes.push(n);
        sum.panels.push(p);
        let rows = node_status_rows(Some(&sum), "local");
        assert!(rows.len() == 1 && rows[0].online && !rows[0].is_local && rows[0].panel_count == 1);
    }

    #[cfg(unix)]
    #[test]
    fn private_token_store_enforces_0600_and_rejects_widened_modes_or_symlinks() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join(".horizon");
        let secret = "tok_0123456789abcdef0123456789abcdef";
        write_sync_token(&root, SyncTokenKind::Subscriber, secret).expect("write");
        let path = root.join("sync-bearer-token");
        assert_eq!(std::fs::metadata(&path).expect("meta").mode() & 0o777, 0o600);
        let loaded = read_sync_token(&root, SyncTokenKind::Subscriber).expect("read");
        assert_eq!(loaded.as_deref().map(String::as_str), Some(secret));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("widen");
        assert!(read_sync_token(&root, SyncTokenKind::Subscriber).is_err());
        delete_sync_token(&root, SyncTokenKind::Subscriber).expect("delete");
        let decoy = tmp.path().join("decoy");
        std::fs::write(&decoy, secret).expect("decoy");
        symlink(&decoy, &path).expect("symlink");
        assert!(read_sync_token(&root, SyncTokenKind::Subscriber).is_err());
        assert!(write_sync_token(&root, SyncTokenKind::Subscriber, secret).is_err());
    }
}
