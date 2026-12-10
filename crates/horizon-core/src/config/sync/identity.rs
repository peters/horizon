use std::io::Read as _;
use std::path::Path;
use std::sync::OnceLock;

use horizon_sync_protocol::{MAX_ID_BYTES, MAX_LABEL_CHARS, sanitize_label, validate_sync_id};
use sha2::{Digest as _, Sha256};

use super::{SyncConfig, env_trimmed, non_empty};

#[cfg(unix)]
static CACHED_UNAME_HOSTNAME: OnceLock<Option<String>> = OnceLock::new();
static CACHED_MACHINE_ID: OnceLock<Option<Vec<u8>>> = OnceLock::new();

impl SyncConfig {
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

    /// Resolve the effective local `node_id` using the exact same precedence as
    /// [`Self::effective_identity`] without hashing `machine_id` or allocating
    /// `device_id` and `display_name`.
    #[must_use]
    pub fn effective_node_id(&self) -> String {
        let os_host = resolve_system_hostname();
        self.effective_node_id_with(os_host.as_deref())
    }

    fn effective_node_id_with(&self, os_host: Option<&str>) -> String {
        let host = os_host.map(slug_id).filter(|s| !s.is_empty());
        let env_n = env_trimmed("HORIZON_SYNC_NODE_ID");
        let raw_node = env_n.or_else(|| non_empty(&self.node_id)).or(host);
        valid_or_slug(raw_node.as_deref().unwrap_or("workstation"), "workstation")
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

    pub(super) fn effective_identity_from_cache(
        &self,
        os_host: Option<&str>,
        cache: &OnceLock<Option<Vec<u8>>>,
    ) -> (String, String, String) {
        let machine_id = cache.get().and_then(Option::as_deref);
        self.effective_identity_with(os_host, machine_id)
    }

    pub(super) fn effective_identity_with(
        &self,
        os_host: Option<&str>,
        machine_id: Option<&[u8]>,
    ) -> (String, String, String) {
        let node_id = self.effective_node_id_with(os_host);
        let dev_fb = default_device_id(&node_id, machine_id);
        let raw_dev = env_trimmed("HORIZON_SYNC_DEVICE_ID").or_else(|| non_empty(&self.device_id));
        let device_id = valid_or_slug(raw_dev.as_deref().unwrap_or(&dev_fb), &dev_fb);
        let raw_nm = env_trimmed("HORIZON_SYNC_DISPLAY_NAME").or_else(|| non_empty(&self.display_name));
        let clean = sanitize_label(raw_nm.as_deref().unwrap_or(&node_id), MAX_LABEL_CHARS);
        let label = if clean.is_empty() { node_id.clone() } else { clean };
        (node_id, device_id, label)
    }
}

pub(super) fn resolve_system_hostname() -> Option<String> {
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

fn valid_or_slug(raw: &str, fb: &str) -> String {
    if validate_sync_id(raw, "id").is_ok() {
        return raw.to_string();
    }
    let s = slug_id(raw);
    if s.is_empty() { fb.to_string() } else { s }
}

pub(super) fn slug_id(raw: &str) -> String {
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
