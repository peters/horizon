//! Durable `0600` persistence for push target config, home signing key,
//! scheduler snapshot, pending retry deliveries, and command idempotency IDs.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use super::relay::{PushTarget, RelayError, home_key_id_b64u, signing_public_key_b64u};
use super::watch::WatchedPullRequest;
use super::{MAX_UNHANDLED, PushAlertSnapshot};

pub const MAX_PENDING_DELIVERIES: usize = 256;
pub const MAX_SEEN_COMMANDS: usize = 256;
pub const MAX_SEEN_NOTICES: usize = 256;

static SAVE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One serialized push body retained durably while awaiting retry delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDelivery {
    pub push_id: [u8; 16],
    pub body: Vec<u8>,
    pub next_attempt_at: u64,
    pub attempts: u32,
}

/// Complete durable state persisted on the home for away-device push alerts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedPushState {
    pub signing_seed: [u8; 32],
    pub home_key_id: [u8; 16],
    pub target: Option<PushTarget>,
    pub scheduler: PushAlertSnapshot,
    #[serde(default)]
    pub pending_deliveries: Vec<PendingDelivery>,
    #[serde(default)]
    pub handled_open_prompt_ids: Vec<(String, String)>,
    #[serde(default)]
    pub seen_command_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watched_pull_requests: Vec<WatchedPullRequest>,
    /// The call IDs of the agent messages that the home accepted. The text is never stored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_notice_ids: Vec<String>,
}

impl PersistedPushState {
    /// Generates a fresh Ed25519 home signing seed and 16-byte key identifier.
    ///
    /// # Errors
    ///
    /// Returns [`PushStoreError::Random`] if the OS RNG fails.
    pub fn generate() -> Result<Self, PushStoreError> {
        let rng = SystemRandom::new();
        let mut signing_seed = [0u8; 32];
        let mut home_key_id = [0u8; 16];
        rng.fill(&mut signing_seed).map_err(|_| PushStoreError::Random)?;
        rng.fill(&mut home_key_id).map_err(|_| PushStoreError::Random)?;
        Ok(Self {
            signing_seed,
            home_key_id,
            target: None,
            scheduler: PushAlertSnapshot::default(),
            pending_deliveries: Vec::new(),
            handled_open_prompt_ids: Vec::new(),
            seen_command_ids: Vec::new(),
            watched_pull_requests: Vec::new(),
            seen_notice_ids: Vec::new(),
        })
    }

    /// Returns the home's 16-byte key identifier in base64url for allow-list registration.
    #[must_use]
    pub fn home_key_id_b64u(&self) -> String {
        home_key_id_b64u(&self.home_key_id)
    }

    /// Returns the home's Ed25519 public key in base64url for allow-list registration.
    ///
    /// # Errors
    ///
    /// Returns [`RelayError::InvalidSigningKey`] if `signing_seed` is unusable.
    pub fn signing_public_key_b64u(&self) -> Result<String, RelayError> {
        signing_public_key_b64u(&self.signing_seed)
    }

    /// Records a `PushAlertCommand` request ID; returns `false` if already processed.
    pub fn record_command_id(&mut self, request_id: &str) -> bool {
        if self.seen_command_ids.iter().any(|id| id == request_id) {
            return false;
        }
        if self.seen_command_ids.len() >= MAX_SEEN_COMMANDS {
            self.seen_command_ids.remove(0);
        }
        self.seen_command_ids.push(request_id.to_owned());
        true
    }

    /// Records the call ID of an agent message; returns `false` if the home already accepted it.
    pub fn record_notice_id(&mut self, call_id: &str) -> bool {
        if self.seen_notice_ids.iter().any(|id| id == call_id) {
            return false;
        }
        if self.seen_notice_ids.len() >= MAX_SEEN_NOTICES {
            self.seen_notice_ids.remove(0);
        }
        self.seen_notice_ids.push(call_id.to_owned());
        true
    }

    /// Enqueues a serialized outbound push body unless already queued or at capacity.
    pub fn enqueue_delivery(&mut self, delivery: PendingDelivery) -> bool {
        if self.pending_deliveries.iter().any(|d| d.push_id == delivery.push_id) {
            return false;
        }
        if self.pending_deliveries.len() >= MAX_PENDING_DELIVERIES {
            return false;
        }
        self.pending_deliveries.push(delivery);
        true
    }

    /// Tracks an explicitly handled prompt that remains open on its panel.
    pub fn record_handled_open(&mut self, prompt_id: &str, panel_id: &str) {
        if self.handled_open_prompt_ids.iter().any(|(pid, _)| pid == prompt_id) {
            return;
        }
        if self.handled_open_prompt_ids.len() >= MAX_UNHANDLED {
            self.handled_open_prompt_ids.remove(0);
        }
        self.handled_open_prompt_ids
            .push((prompt_id.to_owned(), panel_id.to_owned()));
    }

    /// Clears a prompt from the handled-while-open list once the panel resolves.
    pub fn clear_handled_open(&mut self, prompt_id: &str) {
        self.handled_open_prompt_ids.retain(|(pid, _)| pid != prompt_id);
    }

    /// Loads state from `path`, returning `Ok(None)` when the file does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`PushStoreError`] if reading or parsing fails.
    pub fn load(path: &Path) -> Result<Option<Self>, PushStoreError> {
        match fs::read(path) {
            Ok(bytes) => {
                let state = serde_json::from_slice(&bytes).map_err(|_| PushStoreError::Corrupt)?;
                Ok(Some(state))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(PushStoreError::Io(err.to_string())),
        }
    }

    /// Writes state atomically with `0600` permissions on Unix.
    ///
    /// # Errors
    ///
    /// Returns [`PushStoreError`] if serialization, file creation, or rename fails.
    pub fn save_atomic(&self, path: &Path) -> Result<(), PushStoreError> {
        let Some(parent) = path.parent() else {
            return Err(PushStoreError::Io("missing parent directory".into()));
        };
        fs::create_dir_all(parent).map_err(|e| PushStoreError::Io(e.to_string()))?;
        let bytes = serde_json::to_vec(self).map_err(|_| PushStoreError::Corrupt)?;
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("push-alerts");
        let pid = std::process::id();
        let seq = SAVE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut rand_bytes = [0u8; 8];
        SystemRandom::new()
            .fill(&mut rand_bytes)
            .map_err(|_| PushStoreError::Random)?;
        let suffix = u64::from_le_bytes(rand_bytes);
        let tmp = parent.join(format!(".{file_name}.tmp.{pid}.{seq}.{suffix:016x}"));

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp).map_err(|e| PushStoreError::Io(e.to_string()))?;
        let write_result = (|| -> Result<(), PushStoreError> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perm = fs::Permissions::from_mode(0o600);
                file.set_permissions(perm)
                    .map_err(|e| PushStoreError::Io(e.to_string()))?;
            }
            file.write_all(&bytes).map_err(|e| PushStoreError::Io(e.to_string()))?;
            file.sync_all().map_err(|e| PushStoreError::Io(e.to_string()))?;
            drop(file);
            fs::rename(&tmp, path).map_err(|e| PushStoreError::Io(e.to_string()))?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        write_result
    }
}

/// Errors loading or persisting push state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PushStoreError {
    #[error("OS random generator failed")]
    Random,
    #[error("persisted push state is corrupt")]
    Corrupt,
    #[error("push state I/O failed: {0}")]
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_with_0600_permissions_and_bounds_idempotency_rings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("push-alerts.json");
        assert_eq!(PersistedPushState::load(&path).expect("missing"), None);

        let mut state = PersistedPushState::generate().expect("gen");
        assert_eq!(state.home_key_id_b64u().len(), 22);
        assert_eq!(state.signing_public_key_b64u().expect("pub").len(), 43);
        assert!(state.record_command_id("cmd-1"));
        assert!(!state.record_command_id("cmd-1"));
        for idx in 2..(MAX_SEEN_COMMANDS + 10) {
            assert!(state.record_command_id(&format!("cmd-{idx}")));
        }
        assert_eq!(state.seen_command_ids.len(), MAX_SEEN_COMMANDS);
        assert!(state.record_command_id("cmd-1"));

        state.record_handled_open("p1", "panel-1");
        state.record_handled_open("p1", "panel-1");
        assert_eq!(state.handled_open_prompt_ids.len(), 1);
        state.clear_handled_open("p1");
        assert!(state.handled_open_prompt_ids.is_empty());

        for idx in 0..(MAX_PENDING_DELIVERIES + 5) {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(idx as u64).to_le_bytes());
            let accepted = state.enqueue_delivery(PendingDelivery {
                push_id: id,
                body: b"{}".to_vec(),
                next_attempt_at: 100,
                attempts: 0,
            });
            assert_eq!(accepted, idx < MAX_PENDING_DELIVERIES);
        }
        assert_eq!(state.pending_deliveries.len(), MAX_PENDING_DELIVERIES);

        state.save_atomic(&path).expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let reloaded = PersistedPushState::load(&path).expect("load").expect("present");
        assert_eq!(reloaded, state);

        // No temp files remain after success or after a rename failure.
        let dir_target = dir.path().join("target-is-dir");
        fs::create_dir(&dir_target).expect("mkdir");
        assert!(state.save_atomic(&dir_target).is_err());
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("readdir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }
}
