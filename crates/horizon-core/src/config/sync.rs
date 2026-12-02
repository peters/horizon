use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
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

use super::Config;
use crate::attention::Attention;
use crate::error::{Error, Result};
use crate::panel::PanelKind;
use crate::sync::SyncInputRecord;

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
    pub fn effective_identity(&self) -> (String, String, String) {
        let host = env_trimmed("HOSTNAME").map(|s| slug_id(&s)).filter(|s| !s.is_empty());
        let env_n = env_trimmed("HORIZON_SYNC_NODE_ID");
        let raw_node = env_n.or_else(|| non_empty(&self.node_id)).or(host);
        let node_id = valid_or_slug(raw_node.as_deref().unwrap_or("workstation"), "workstation");
        let dev_fb = slug_id(&format!("dev-{node_id}"));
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
        let (env_var, path) = token_target(root, is_pub)?;
        if let Ok(raw_env) = std::env::var(env_var) {
            let env_z = Zeroizing::new(raw_env);
            let trimmed = env_z.trim();
            if !trimmed.is_empty() {
                validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid {env_var}: {e}")))?;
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
        let clean = token.trim();
        validate_token_format(clean).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
        let (_, path) = token_target(root, is_pub)?;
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
        let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("sync-token");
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
        match std::fs::remove_file(token_target(root, is_pub)?.1) {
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
        let hit = KINDS.iter().find(|(k, _)| *k == kind);
        hit.map_or(SyncPanelKind::Shell, |(_, sk)| *sk)
    }

    #[must_use]
    pub fn from_sync_panel_kind(raw: i32) -> PanelKind {
        match SyncPanelKind::try_from(raw).unwrap_or(SyncPanelKind::Shell) {
            SyncPanelKind::Browser | SyncPanelKind::Device => PanelKind::Command,
            sk => {
                let hit = KINDS.iter().find(|(_, c)| *c == sk);
                hit.map_or(PanelKind::Shell, |(k, _)| *k)
            }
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
}

fn token_target(root: &Path, is_pub: bool) -> Result<(&'static str, PathBuf)> {
    let sym = std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink());
    if root.as_os_str().is_empty() || sym {
        return Err(Error::State("invalid or symlinked sync horizon_root".into()));
    }
    let spec = [
        ("HORIZON_SYNC_TOKEN", "sync-bearer-token"),
        ("HORIZON_SYNC_NODE_TOKEN", "sync-node-token"),
    ][usize::from(is_pub)];
    Ok((spec.0, root.join(spec.1)))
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
    }

    #[test]
    fn runtime_state_excludes_transient_only_mirror_workspaces_and_keeps_user_workspaces() {
        let mut b = Board::new();
        let (empty_ws, mirror_ws, mixed_ws) = (
            b.create_workspace("empty"),
            b.create_workspace("mirror"),
            b.create_workspace("work"),
        );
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
}
