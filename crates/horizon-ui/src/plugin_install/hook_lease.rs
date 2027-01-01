//! The lease of one Horizon on the hooks that Horizon writes into the user
//! configuration of an agent.
//!
//! Each Horizon of the user holds a locked `<root>/.horizon-leases/<kind>/<host>.live`
//! file while it runs. The coordination lock `<root>/.horizon-leases/.lock`
//! orders a write against the release of another Horizon, so the last Horizon
//! that exits removes the hooks and no Horizon removes them while another one
//! still runs.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use super::{agy_hooks, codex_hooks, grok_hooks, open_lock_file, user_skills};

const LEASES_DIR: &str = ".horizon-leases";

/// The hooks that this Horizon wrote into the user configuration of agents.
#[derive(Default)]
pub(super) struct AgentHooks {
    codex: Option<codex_hooks::CodexHooksLease>,
    agy: Option<agy_hooks::AgyHooksLease>,
    grok: Option<grok_hooks::GrokHooksLease>,
}

/// The name of this Horizon among the leases, from its folder. The hooks are commands of a Unix shell.
fn hook_host(host_dir: &Path) -> Option<&OsStr> {
    host_dir.file_name().filter(|_| cfg!(unix))
}

impl AgentHooks {
    pub(super) fn bind_codex(&mut self, codex_home: &Path, host_dir: &Path) {
        let Some(host_id) = hook_host(host_dir) else { return };
        match codex_hooks::bind(codex_home, host_id) {
            Ok(hooks) => self.codex = Some(hooks),
            Err(error) => tracing::warn!(%error, "Codex work hooks unavailable; preserving existing hooks"),
        }
    }

    pub(super) fn bind_agy(&mut self, config_dir: &Path, host_id: &OsStr) {
        match agy_hooks::bind(config_dir, host_id) {
            Ok(hooks) => self.agy = Some(hooks),
            Err(error) => tracing::warn!(%error, "Agy work hooks unavailable; preserving existing hooks"),
        }
    }

    pub(super) fn bind_grok(&mut self, grok_home: &Path, host_dir: &Path) {
        let Some(host_id) = hook_host(host_dir) else { return };
        match grok_hooks::bind(grok_home, host_id) {
            Ok(hooks) => self.grok = Some(hooks),
            Err(error) => tracing::warn!(%error, "Grok work hooks unavailable; preserving existing hooks"),
        }
    }

    /// Gives up every lease; see [`HookLease::release`].
    pub(super) fn release(&mut self, kept_by_a_holder: bool) {
        if let Some(hooks) = self.codex.take() {
            hooks.release(kept_by_a_holder);
        }
        if let Some(hooks) = self.agy.take() {
            hooks.release(kept_by_a_holder);
        }
        if let Some(hooks) = self.grok.take() {
            hooks.release(kept_by_a_holder);
        }
    }
}

/// The claim of this Horizon on the hooks of one agent configuration.
pub(super) struct HookLease {
    root: PathBuf,
    kind: &'static str,
    live_path: PathBuf,
    live_lock: Option<File>,
}

impl HookLease {
    /// Takes the lease of this Horizon under `root` and runs `write` while the
    /// coordination lock is held.
    pub(super) fn take(
        root: &Path,
        kind: &'static str,
        host_id: &OsStr,
        write: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let leases_dir = root.join(LEASES_DIR);
        let live_dir = leases_dir.join(kind);
        std::fs::create_dir_all(&live_dir)?;
        let coord = user_skills::lock_coord(&leases_dir)?;
        let mut name = host_id.to_os_string();
        name.push(".live");
        let live_path = live_dir.join(name);
        let live_lock = open_lock_file(&live_path)?;
        match live_lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("{kind} are already leased"),
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let lease = Self {
            root: root.to_path_buf(),
            kind,
            live_path,
            live_lock: Some(live_lock),
        };
        write(root)?;
        drop(coord);
        Ok(lease)
    }

    /// Gives up the lease. The last Horizon runs `remove`, unless a holder
    /// keeps agent programs of this Horizon running.
    pub(super) fn release(mut self, kept_by_a_holder: bool, remove: impl FnOnce(&Path) -> io::Result<()>) {
        let leases_dir = self.root.join(LEASES_DIR);
        let coord = match user_skills::lock_coord(&leases_dir) {
            Ok(coord) => coord,
            Err(error) => {
                tracing::warn!(kind = self.kind, path = %leases_dir.display(), %error, "failed to lock hook cleanup");
                return;
            }
        };
        drop(self.live_lock.take());
        let _ = std::fs::remove_file(&self.live_path);
        let live_dir = leases_dir.join(self.kind);
        match user_skills::another_live_host(&live_dir, &self.live_path) {
            Ok(false) if !kept_by_a_holder => {
                if let Err(error) = remove(&self.root) {
                    tracing::warn!(kind = self.kind, %error, "hooks left in place");
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(kind = self.kind, path = %live_dir.display(), %error, "failed to inspect hook leases");
            }
        }
        drop(coord);
    }
}

impl Drop for HookLease {
    fn drop(&mut self) {
        if self.live_lock.take().is_some() {
            let _ = std::fs::remove_file(&self.live_path);
        }
    }
}
