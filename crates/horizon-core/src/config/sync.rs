use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use horizon_sync_protocol::{
    Attention as SyncAttention, BoardSummary as SyncBoardSummary, DeviceRole, InputOutcome as SyncInputOutcome,
    MAX_ID_BYTES, MAX_LABEL_CHARS, PanelKind as SyncPanelKind, PanelRef as SyncPanelRef, sanitize_label,
    validate_sync_id, validate_token_format,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;
use zeroize::Zeroizing;

use super::Config;
use crate::agent_work::BlockedCause;
use crate::attention::Attention;
use crate::error::{Error, Result};
use crate::panel::PanelKind;
use crate::sync::{SyncActivePrompt, SyncInputRecord};

pub const SYNC_PROMPT_LABEL_PERMISSION: &str = "Approve agent action?";
pub const SYNC_PROMPT_LABEL_QUESTION: &str = "Agent is waiting for your reply";
pub const SYNC_PROMPT_LABEL_INPUT: &str = "Agent needs your input";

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

    #[must_use]
    pub fn identity_env_overrides() -> (bool, bool) {
        (
            env_trimmed("HORIZON_SYNC_NODE_ID").is_some(),
            env_trimmed("HORIZON_SYNC_DEVICE_ID").is_some(),
        )
    }

    pub fn warm_machine_id_cache() {
        let _ = CACHED_MACHINE_ID.get_or_init(read_machine_id);
    }

    pub fn warm_machine_id_cache_async() {
        static WARM_STARTED: std::sync::Once = std::sync::Once::new();
        WARM_STARTED.call_once(|| {
            if CACHED_MACHINE_ID.get().is_some() {
                return;
            }
            let _ = std::thread::Builder::new()
                .name("host-identity".into())
                .spawn(Self::warm_machine_id_cache);
        });
    }

    #[must_use]
    pub fn effective_identity(&self) -> (String, String, String) {
        let os_host = resolve_system_hostname();
        self.effective_identity_from_cache(os_host.as_deref(), &CACHED_MACHINE_ID)
    }

    /// Pre-v14 default `(node_id, device_id)` derived only from `HOSTNAME` or `"workstation"`.
    /// Used when upgrading an already-paired workstation whose saved config left identity blank.
    #[must_use]
    pub fn legacy_default_identity(&self) -> (String, String) {
        let host = env_trimmed("HOSTNAME").map(|s| slug_id(&s)).filter(|s| !s.is_empty());
        let raw_node = env_trimmed("HORIZON_SYNC_NODE_ID")
            .or_else(|| non_empty(&self.node_id))
            .or(host);
        let node_id = valid_or_slug(raw_node.as_deref().unwrap_or("workstation"), "workstation");
        let dev_fb = slug_id(&format!("dev-{node_id}"));
        let raw_dev = env_trimmed("HORIZON_SYNC_DEVICE_ID").or_else(|| non_empty(&self.device_id));
        let device_id = valid_or_slug(raw_dev.as_deref().unwrap_or(&dev_fb), &dev_fb);
        (node_id, device_id)
    }

    fn effective_identity_from_cache(
        &self,
        os_host: Option<&str>,
        cache: &OnceLock<Option<Vec<u8>>>,
    ) -> (String, String, String) {
        let machine_id = cache.get().and_then(Option::as_deref);
        self.effective_identity_with(os_host, machine_id)
    }

    fn effective_identity_with(&self, os_host: Option<&str>, machine_id: Option<&[u8]>) -> (String, String, String) {
        let host = os_host.map(slug_id).filter(|s| !s.is_empty());
        let env_n = env_trimmed("HORIZON_SYNC_NODE_ID");
        let raw_node = env_n.or_else(|| non_empty(&self.node_id)).or(host);
        let node_id = valid_or_slug(raw_node.as_deref().unwrap_or("workstation"), "workstation");
        let dev_fb = default_device_id(&node_id, machine_id);
        let raw_dev = env_trimmed("HORIZON_SYNC_DEVICE_ID").or_else(|| non_empty(&self.device_id));
        let device_id = valid_or_slug(raw_dev.as_deref().unwrap_or(&dev_fb), &dev_fb);
        let raw_nm = env_trimmed("HORIZON_SYNC_DISPLAY_NAME").or_else(|| non_empty(&self.display_name));
        let clean = sanitize_label(raw_nm.as_deref().unwrap_or(&node_id), MAX_LABEL_CHARS);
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

impl Config {
    /// # Errors
    /// Returns [`Error::State`] if the token file is a symlink, has unsafe permissions, or fails validation.
    pub fn read_sync_token(root: &Path, is_pub: bool) -> Result<Option<Zeroizing<String>>> {
        let (env_var, fname) = token_spec(is_pub);
        Self::read_named_sync_token(root, fname, Some(env_var))
    }

    pub(crate) fn read_named_sync_token(
        root: &Path,
        fname: &str,
        env_var: Option<&str>,
    ) -> Result<Option<Zeroizing<String>>> {
        let path = checked_token_path(root, fname)?;
        if let Some(var) = env_var
            && let Ok(raw_env) = std::env::var(var)
        {
            let env_z = Zeroizing::new(raw_env);
            let trimmed = env_z.trim();
            if !trimmed.is_empty() {
                validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid {var}: {e}")))?;
                return Ok(Some(Zeroizing::new(trimmed.to_string())));
            }
        }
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
    pub fn write_sync_token(root: &Path, is_pub: bool, token: &str) -> Result<()> {
        Self::write_named_sync_token(root, token_spec(is_pub).1, token)
    }

    pub(crate) fn write_named_sync_token(root: &Path, fname: &str, token: &str) -> Result<()> {
        let clean = token.trim();
        validate_token_format(clean).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
        let path = checked_token_path(root, fname)?;
        if !root.exists() {
            std::fs::create_dir_all(root)?;
            #[cfg(unix)]
            std::fs::set_permissions(root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink() || m.is_dir()) {
            return Err(Error::State(format!("unsafe sync token target '{}'", path.display())));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let (pid, ns) = (std::process::id(), now.map_or(0, |d| d.as_nanos()));
        let tmp = root.join(format!(".{fname}.tmp.{pid}.{ns}"));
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
    /// Returns [`Error::State`] or [`Error::Io`] if `root` is unsafe or removal fails.
    pub fn delete_sync_token(root: &Path, is_pub: bool) -> Result<()> {
        match std::fs::remove_file(checked_token_path(root, token_spec(is_pub).1)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io(e)),
        }
    }

    #[must_use]
    pub fn sync_node_rows(sum: Option<&SyncBoardSummary>, local: &str) -> Vec<(String, bool, usize, bool)> {
        let Some(s) = sum else { return Vec::new() };
        s.nodes
            .iter()
            .map(|n| {
                let c = n.display_name.trim();
                let nm = if c.is_empty() { n.node_id.clone() } else { c.into() };
                let cnt = s.panels.iter().filter(|p| p.node_id == n.node_id).count();
                (nm, n.online, cnt, n.node_id == local)
            })
            .collect()
    }

    #[must_use]
    pub fn sync_origin_chip_label(dev: &str, online: bool) -> String {
        let (c, sfx) = (
            if dev.trim().is_empty() { "peer" } else { dev.trim() },
            if online { "" } else { " · Offline" },
        );
        format!("On {c}{sfx}")
    }

    #[must_use]
    pub fn compute_visible_sync_panels(entries: &[((String, String), bool, bool)]) -> Vec<SyncPanelRef> {
        let mut keys: Vec<_> = entries.iter().filter(|e| e.1 || e.2).map(|e| e.0.clone()).collect();
        keys.sort();
        keys.dedup();
        keys.into_iter()
            .map(|(node_id, panel_id)| SyncPanelRef { node_id, panel_id })
            .collect()
    }

    #[must_use]
    pub fn should_request_scrollback_page(
        (sb, hist): (usize, usize),
        cur: (u64, u64),
        last: Option<(u64, u64)>,
    ) -> Option<(u64, u64)> {
        (cur.0 > 0 && cur.1 > 0 && last != Some(cur) && sb > 0 && sb.saturating_add(16) >= hist).then_some(cur)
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
                let why = if r.detail.trim().is_empty() {
                    match oc {
                        SyncInputOutcome::Expired => "expired before node reconnected",
                        SyncInputOutcome::PromptStale => "prompt already resolved",
                        SyncInputOutcome::RoleDenied => "device role is view & approve",
                        SyncInputOutcome::TargetMissing => "remote panel closed",
                        SyncInputOutcome::Unspecified | SyncInputOutcome::Delivered => "rejected",
                    }
                } else {
                    r.detail.trim()
                };
                out = Some(format!("Sync input to {} was not delivered ({why})", r.target_node_id));
            }
        }
        out
    }

    #[must_use]
    pub fn to_sync_panel_kind(kind: PanelKind) -> SyncPanelKind {
        let hit = KINDS.iter().find(|(k, _)| *k == kind);
        hit.map_or(SyncPanelKind::Shell, |(_, sk)| *sk)
    }

    #[must_use]
    pub fn from_sync_panel_kind(raw: i32) -> PanelKind {
        let sk = SyncPanelKind::try_from(raw).unwrap_or(SyncPanelKind::Unspecified);
        let hit = KINDS.iter().find(|(_, c)| *c == sk);
        hit.map_or(PanelKind::Shell, |(k, _)| *k)
    }

    #[must_use]
    pub fn sync_panel_supports_terminal_mirror(raw: i32) -> bool {
        matches!(
            SyncPanelKind::try_from(raw),
            Ok(SyncPanelKind::Shell
                | SyncPanelKind::Ssh
                | SyncPanelKind::Codex
                | SyncPanelKind::Claude
                | SyncPanelKind::OpenCode
                | SyncPanelKind::Agy
                | SyncPanelKind::KiloCode
                | SyncPanelKind::Pi
                | SyncPanelKind::Grok
                | SyncPanelKind::Command)
        )
    }

    #[must_use]
    pub fn sync_placeholder_kind_label(raw: i32) -> &'static str {
        match SyncPanelKind::try_from(raw) {
            Ok(SyncPanelKind::Device) => PanelKind::Device.display_name(),
            Ok(SyncPanelKind::Browser) => PanelKind::Browser.display_name(),
            Ok(SyncPanelKind::Unspecified) | Err(_) => "Unknown",
            Ok(_) => Self::from_sync_panel_kind(raw).display_name(),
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

    #[must_use]
    pub fn from_sync_attention(raw: i32) -> (Attention, bool) {
        match SyncAttention::try_from(raw).unwrap_or(SyncAttention::Idle) {
            SyncAttention::Working => (Attention::Working, false),
            SyncAttention::Background => (Attention::Background, false),
            SyncAttention::Done => (Attention::Done, false),
            SyncAttention::NeedsYou => (Attention::NeedsYou, false),
            SyncAttention::Exited => (Attention::Idle, true),
            SyncAttention::Unspecified | SyncAttention::Idle => (Attention::Idle, false),
        }
    }

    #[must_use]
    pub fn sync_active_prompt_for_attention(
        panel_local_id: &str,
        since_millis: u64,
        cause: Option<BlockedCause>,
    ) -> SyncActivePrompt {
        let mut slug = slug_id(panel_local_id);
        if slug.is_empty() {
            slug.push_str("panel");
        }
        // Leave room for "prompt:" (7), ":" (1), and up to 20 digits of `since_millis` within MAX_ID_BYTES.
        slug.truncate(MAX_ID_BYTES.saturating_sub(32));
        let prompt_id = format!("prompt:{slug}:{since_millis}");
        let (label, approve_bytes, reject_bytes) = match cause {
            Some(BlockedCause::Permission) => (SYNC_PROMPT_LABEL_PERMISSION, b"y\r".to_vec(), b"n\r".to_vec()),
            Some(BlockedCause::Question) => (SYNC_PROMPT_LABEL_QUESTION, Vec::new(), Vec::new()),
            None => (SYNC_PROMPT_LABEL_INPUT, Vec::new(), Vec::new()),
        };
        SyncActivePrompt {
            prompt_id,
            label: label.to_string(),
            approve_bytes,
            reject_bytes,
        }
    }
}

const fn token_spec(is_pub: bool) -> (&'static str, &'static str) {
    [
        ("HORIZON_SYNC_TOKEN", "sync-bearer-token"),
        ("HORIZON_SYNC_NODE_TOKEN", "sync-node-token"),
    ][is_pub as usize]
}

fn checked_token_path(root: &Path, fname: &str) -> Result<PathBuf> {
    let sym = std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink());
    if root.as_os_str().is_empty() || sym || fname.is_empty() || fname.contains(['/', '\\']) {
        return Err(Error::State("invalid or symlinked sync horizon_root".into()));
    }
    Ok(root.join(fname))
}

fn env_bool(name: &str) -> Option<bool> {
    match env_trimmed(name).as_deref() {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v == "0" || v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| non_empty(&v))
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn valid_or_slug(raw: &str, fb: &str) -> String {
    if validate_sync_id(raw, "id").is_ok() {
        return raw.to_string();
    }
    let s = slug_id(raw);
    if s.is_empty() { fb.to_string() } else { s }
}

#[cfg(unix)]
static CACHED_UNAME_HOSTNAME: OnceLock<Option<String>> = OnceLock::new();
static CACHED_MACHINE_ID: OnceLock<Option<Vec<u8>>> = OnceLock::new();

fn resolve_system_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let cached =
            CACHED_UNAME_HOSTNAME.get_or_init(|| rustix::system::uname().nodename().to_str().ok().and_then(non_empty));
        if let Some(name) = cached {
            return Some(name.clone());
        }
    }
    if let Some(name) = env_trimmed("HOSTNAME") {
        return Some(name);
    }
    #[cfg(not(unix))]
    if let Some(name) = env_trimmed("COMPUTERNAME") {
        return Some(name);
    }
    None
}

fn read_machine_id() -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    const CANDIDATES: &[&str] = &[
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/Library/Preferences/SystemConfiguration/preferences.plist",
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    const CANDIDATES: &[&str] = &["/etc/machine-id", "/var/lib/dbus/machine-id"];
    #[cfg(not(unix))]
    const CANDIDATES: &[&str] = &[];

    for path in CANDIDATES {
        if let Some(bytes) = read_bounded_id_bytes(Path::new(path)) {
            return Some(bytes);
        }
    }
    None
}

fn read_bounded_id_bytes(path: &Path) -> Option<Vec<u8>> {
    const MAX_MACHINE_ID_BYTES: u64 = 65_536;
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_MACHINE_ID_BYTES).read_to_end(&mut buf).ok()?;
    let trimmed = buf.trim_ascii();
    (!trimmed.is_empty()).then(|| trimmed.to_vec())
}

fn default_device_id(node_id: &str, machine_id: Option<&[u8]>) -> String {
    let base = slug_id(&format!("dev-{node_id}"));
    let Some(mid) = machine_id.map(<[u8]>::trim_ascii).filter(|b| !b.is_empty()) else {
        return base;
    };
    let digest = Sha256::digest(mid);
    let suffix = format!("{:02x}{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3]);
    let max_base = MAX_ID_BYTES.saturating_sub(suffix.len() + 1);
    let trimmed_base = base[..base.len().min(max_base)].trim_end_matches('-');
    if trimmed_base.is_empty() {
        format!("dev-{suffix}")
    } else {
        format!("{trimmed_base}-{suffix}")
    }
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
    use crate::board::Board;
    use crate::config::WindowConfig;
    use crate::panel::{Panel, PanelContent, PanelId};
    use crate::runtime_state::{DetachedWorkspaceState, RuntimeState};
    use crate::terminal::Terminal;
    use crate::view::CanvasViewState;

    #[test]
    fn sync_config_and_view_helpers_round_trip_deterministically() {
        let def = Config::default();
        assert!(def.sync.enabled && def.sync.publish_local && def.sync.subscribe_remote && def.sync.hub_url.is_empty());
        assert!(!def.to_yaml().expect("yaml").contains("\nsync:"));
        let off = Config::from_yaml("version: 14\nsync:\n  enabled: false\n").expect("off");
        assert!(!off.sync.enabled && Config::from_yaml(&off.to_yaml().expect("y")).expect("rt").sync == off.sync);
        let yaml = "version: 14\nsync:\n  hub_url: ws://127.0.0.1:8787/sync\n  node_id: studio-box\n  role: view_and_approve\n  publish_local: false\n";
        let parsed = Config::from_yaml(yaml).expect("parse");
        let rt = Config::from_yaml(&parsed.to_yaml().expect("yaml")).expect("rt");
        assert!(
            parsed.sync.enabled && parsed.sync.device_role() == DeviceRole::ViewAndApprove && rt.sync == parsed.sync
        );
        assert!(Config::from_yaml("version: 14\nsync:\n  hub_url: https://bad.example/sync\n").is_err());
        assert!(Config::from_yaml("version: 14\nsync:\n  node_id: 'bad space'\n").is_err());

        let [k_b, k_a, k_c] = [("b", "2"), ("a", "1"), ("c", "3")].map(|(n, p)| (n.into(), p.into()));
        let vis = Config::compute_visible_sync_panels(&[(k_b, true, false), (k_a, false, true), (k_c, false, false)]);
        assert!(vis.len() == 2 && vis[0].node_id == "a" && vis[1].node_id == "b");
        assert_eq!(Config::sync_origin_chip_label("studio", true), "On studio");
        assert_eq!(Config::sync_origin_chip_label("studio", false), "On studio · Offline");
        assert!(Config::should_request_scrollback_page((0, 40), (1, 20), None).is_none());
        assert_eq!(
            Config::should_request_scrollback_page((30, 40), (1, 20), None),
            Some((1, 20))
        );
        assert!(Config::should_request_scrollback_page((30, 40), (1, 20), Some((1, 20))).is_none());

        let (mut prev, mut seen) = (None, HashSet::new());
        assert!(Config::collect_input_failure_notice(Some("full"), &mut prev, &[], &mut seen).is_some());
        assert!(Config::collect_input_failure_notice(Some("full"), &mut prev, &[], &mut seen).is_none());
        let mut rec = SyncInputRecord::default();
        (rec.input_seq, rec.target_node_id, rec.outcome) = (4, "s".into(), Some(SyncInputOutcome::RoleDenied));
        let msg = Config::collect_input_failure_notice(None, &mut prev, std::slice::from_ref(&rec), &mut seen);
        assert!(msg.is_some_and(|m| m.contains("view & approve")));
        assert!(Config::collect_input_failure_notice(None, &mut prev, &[rec], &mut seen).is_none());

        let mut sum = SyncBoardSummary::default();
        let mut n = horizon_sync_protocol::NodeSummary::default();
        let mut p = horizon_sync_protocol::PanelSummary::default();
        (n.node_id, n.display_name, n.online) = ("s".into(), "Studio".into(), true);
        (p.node_id, p.panel_id) = ("s".into(), "p1".into());
        sum.nodes.push(n);
        sum.panels.push(p);
        let rows = Config::sync_node_rows(Some(&sum), "local");
        assert!(rows.len() == 1 && rows[0].1 && !rows[0].3 && rows[0].2 == 1);

        assert_eq!(
            Config::from_sync_attention(SyncAttention::Idle as i32),
            (Attention::Idle, false)
        );
        assert_eq!(
            Config::from_sync_attention(SyncAttention::Working as i32),
            (Attention::Working, false)
        );
        assert_eq!(
            Config::from_sync_attention(SyncAttention::Background as i32),
            (Attention::Background, false)
        );
        assert_eq!(
            Config::from_sync_attention(SyncAttention::Done as i32),
            (Attention::Done, false)
        );
        assert_eq!(
            Config::from_sync_attention(SyncAttention::NeedsYou as i32),
            (Attention::NeedsYou, false)
        );
        assert_eq!(
            Config::from_sync_attention(SyncAttention::Exited as i32),
            (Attention::Idle, true)
        );

        let perm = Config::sync_active_prompt_for_attention("panel-1", 1_700_000_000, Some(BlockedCause::Permission));
        assert_eq!(perm.prompt_id, "prompt:panel-1:1700000000");
        assert!(validate_sync_id(&perm.prompt_id, "prompt_id").is_ok());
        assert_eq!(perm.label, SYNC_PROMPT_LABEL_PERMISSION);
        assert_eq!(perm.approve_bytes, b"y\r");
        assert_eq!(perm.reject_bytes, b"n\r");

        let long_id = "x".repeat(200);
        let q = Config::sync_active_prompt_for_attention(&long_id, 42, Some(BlockedCause::Question));
        assert!(validate_sync_id(&q.prompt_id, "prompt_id").is_ok());
        assert_eq!(q.label, SYNC_PROMPT_LABEL_QUESTION);
        assert!(q.approve_bytes.is_empty());
        assert!(q.reject_bytes.is_empty());

        let generic = Config::sync_active_prompt_for_attention("panel-2", 99, None);
        assert!(validate_sync_id(&generic.prompt_id, "prompt_id").is_ok());
        assert_eq!(generic.label, SYNC_PROMPT_LABEL_INPUT);
        assert!(generic.approve_bytes.is_empty());
        assert!(generic.reject_bytes.is_empty());
    }

    #[test]
    fn runtime_state_excludes_transient_only_mirror_workspaces_and_keeps_user_workspaces() {
        let mut b = Board::new();
        let (empty_ws, empty_remote_ws, mirror_ws, mixed_ws) = (
            b.create_workspace("empty"),
            b.create_workspace("empty-remote"),
            b.create_workspace("mirror"),
            b.create_workspace("work"),
        );
        b.workspace_mut(empty_remote_ws).expect("empty remote").transient = true;
        let workspace_local_id = b.workspace(mirror_ws).expect("ws").local_id.clone();
        for (id, ws, transient) in [(101, mirror_ws, true), (102, mixed_ws, false), (103, mixed_ws, true)] {
            let (term, _) = Terminal::spawn_synced_mirror(24, 80, 1_000);
            let mut p = Panel::from_content(PanelId(id), ws, PanelKind::Shell, PanelContent::Terminal(term));
            p.transient = transient;
            b.panels.push(p);
            b.workspace_mut(ws).expect("ws").add_panel(PanelId(id));
        }
        (b.active_workspace, b.focused) = (Some(mirror_ws), Some(PanelId(101)));
        let det = vec![DetachedWorkspaceState {
            workspace_local_id,
            window: WindowConfig::default(),
        }];
        let (win, view) = (WindowConfig::default(), CanvasViewState::default());
        let st = RuntimeState::from_board_with_detached_workspaces(&b, win, view, det);
        let names: Vec<_> = st
            .workspaces
            .iter()
            .map(|w| (w.name.as_str(), w.panels.len()))
            .collect();
        assert!(empty_ws.0 > 0 && names == [("empty", 0), ("work", 1)]);
        let clean_refs = st.active_workspace_local_id.is_none() && st.focused_panel_local_id.is_none();
        assert!(clean_refs && st.detached_workspaces.is_empty());

        assert_eq!(
            Config::from_sync_panel_kind(SyncPanelKind::Device as i32),
            PanelKind::Device
        );
        assert!(Config::sync_panel_supports_terminal_mirror(SyncPanelKind::Shell as i32));
        assert!(Config::sync_panel_supports_terminal_mirror(
            SyncPanelKind::Command as i32
        ));
        assert!(!Config::sync_panel_supports_terminal_mirror(
            SyncPanelKind::Browser as i32
        ));
        assert!(!Config::sync_panel_supports_terminal_mirror(
            SyncPanelKind::Device as i32
        ));
        assert!(!Config::sync_panel_supports_terminal_mirror(
            SyncPanelKind::Unspecified as i32
        ));
        assert!(!Config::sync_panel_supports_terminal_mirror(999));
        assert_eq!(
            Config::sync_placeholder_kind_label(SyncPanelKind::Device as i32),
            "Device"
        );
        assert_eq!(Config::sync_placeholder_kind_label(999), "Unknown");
    }

    #[cfg(unix)]
    #[test]
    fn private_token_store_enforces_0600_and_rejects_widened_modes_or_symlinks() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join(".horizon");
        let secret = "tok_0123456789abcdef0123456789abcdef";
        Config::write_sync_token(&root, false, secret).expect("write");
        let path = root.join("sync-bearer-token");
        assert_eq!(std::fs::metadata(&path).expect("meta").mode() & 0o777, 0o600);
        let loaded = Config::read_sync_token(&root, false).expect("read");
        assert_eq!(loaded.as_deref().map(String::as_str), Some(secret));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("widen");
        assert!(Config::read_sync_token(&root, false).is_err());
        Config::delete_sync_token(&root, false).expect("delete");
        let decoy = tmp.path().join("decoy");
        std::fs::write(&decoy, secret).expect("decoy");
        symlink(&decoy, &path).expect("symlink");
        assert!(Config::read_sync_token(&root, false).is_err());
        assert!(Config::write_sync_token(&root, false, secret).is_err());
    }

    #[test]
    fn default_identity_uses_hostname_and_unique_machine_suffix() {
        let cfg = SyncConfig::default();
        let (n1, d1, l1) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-alpha\n"));
        let (n2, d2, l2) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-beta\n"));
        let (_, d1_same, _) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-alpha"));
        assert_eq!(n1, "studio-box.local");
        assert_eq!(n2, "studio-box.local");
        assert_eq!(l1, "studio-box.local");
        assert_eq!(l2, "studio-box.local");
        assert_eq!(d1, d1_same);
        assert_ne!(d1, d2);
        assert!(d1.starts_with("dev-studio-box.local-"));
        assert!(validate_sync_id(&d1, "device_id").is_ok());
        assert!(validate_sync_id(&d2, "device_id").is_ok());

        let (fallback_node_a, fallback_dev_a, _) = cfg.effective_identity_with(None, Some(b"host-1"));
        let (fallback_node_b, fallback_dev_b, _) = cfg.effective_identity_with(None, Some(b"host-2"));
        assert_eq!(
            (fallback_node_a.as_str(), fallback_node_b.as_str()),
            ("workstation", "workstation")
        );
        assert_ne!(fallback_dev_a, fallback_dev_b);

        let long_host = "a".repeat(MAX_ID_BYTES + 20);
        let (_, long_d1, _) = cfg.effective_identity_with(Some(&long_host), Some(b"host-1"));
        let (_, long_d2, _) = cfg.effective_identity_with(Some(&long_host), Some(b"host-2"));
        assert!(long_d1.len() <= MAX_ID_BYTES && long_d2.len() <= MAX_ID_BYTES);
        assert_ne!(long_d1, long_d2);
        assert!(validate_sync_id(&long_d1, "device_id").is_ok());

        let explicit = SyncConfig {
            node_id: "custom-node".into(),
            device_id: "custom-dev".into(),
            ..SyncConfig::default()
        };
        let (en, ed, _) = explicit.effective_identity_with(Some("other-host"), Some(b"machine-id-alpha"));
        assert_eq!((en.as_str(), ed.as_str()), ("custom-node", "custom-dev"));

        #[cfg(unix)]
        assert!(resolve_system_hostname().is_some());
    }

    #[test]
    fn effective_identity_avoids_disk_reads_until_machine_id_cache_is_warmed() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cfg = SyncConfig::default();
        let cache: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        let reads = AtomicUsize::new(0);

        let (n0, d0, _) = cfg.effective_identity_from_cache(Some("my-host"), &cache);
        assert_eq!((n0.as_str(), d0.as_str()), ("my-host", "dev-my-host"));
        assert!(cache.get().is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        let _ = cache.get_or_init(|| {
            reads.fetch_add(1, Ordering::SeqCst);
            Some(b"machine-xyz\n".to_vec())
        });
        let (n1, d1, _) = cfg.effective_identity_from_cache(Some("my-host"), &cache);
        let (_, expected_d, _) = cfg.effective_identity_with(Some("my-host"), Some(b"machine-xyz"));
        assert_eq!((n1.as_str(), d1.as_str()), ("my-host", expected_d.as_str()));
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        SyncConfig::warm_machine_id_cache();
        let (live_n, live_d, _) = cfg.effective_identity();
        assert!(validate_sync_id(&live_n, "node_id").is_ok());
        assert!(validate_sync_id(&live_d, "device_id").is_ok());
    }
}
