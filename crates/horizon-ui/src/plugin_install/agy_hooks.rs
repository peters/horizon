//! The `horizon` hooks in the Agy user hooks file `~/.gemini/config/hooks.json`.
//!
//! Agy has no per-launch hook flag, so Horizon writes its own named hook set
//! into the user hooks file while a Horizon of this user runs. The set sends
//! the model calls and stops of an Agy panel to `horizon --agent-work-hook` and
//! returns the restart notice of the home. Its command does nothing outside a
//! Horizon Agy panel. Horizon changes only the `horizon` member of the file,
//! keeps every other byte, writes atomically under the Agy configuration lock
//! of the MCP registration, and removes the member when the last Horizon of
//! this user exits while no holder keeps its panels.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::config_file::ConfigFile;
use super::{agy_mcp, json_member, open_lock_file, user_skills};

const HOOKS_FILE: &str = "hooks.json";
const HOOK_SET: &str = "horizon";
const LEASES_DIR: &str = ".horizon-leases";
const LIVE_DIR: &str = "agy-hooks";
const HOOK_TIMEOUT_SECONDS: u64 = 10;

/// Runs the hook command of the panel and reads all of stdin before it gives
/// Agy an empty answer in an Agy session that Horizon did not start.
const HOOK_COMMAND: &str = "[ \"${HORIZON_WORK_KIND:-}\" = agy ] && [ -x \"${HORIZON_WORK_EXECUTABLE:-}\" ] && exec \"$HORIZON_WORK_EXECUTABLE\" --agent-work-hook; cat >/dev/null; echo '{}'";

/// This Horizon's claim on the `horizon` hook set.
pub(super) struct AgyHooksLease {
    config_dir: PathBuf,
    live_path: PathBuf,
    live_lock: Option<File>,
}

/// Writes the `horizon` hook set and takes the lease of this Horizon on it.
pub(super) fn bind(config_dir: &Path, host_id: &OsStr) -> io::Result<AgyHooksLease> {
    agy_mcp::ensure_real_directory(config_dir, "Agy configuration directory")?;
    let leases_dir = config_dir.join(LEASES_DIR);
    let live_dir = leases_dir.join(LIVE_DIR);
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
                "Agy hooks are already leased",
            ));
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let lease = AgyHooksLease {
        config_dir: config_dir.to_path_buf(),
        live_path,
        live_lock: Some(live_lock),
    };
    write(config_dir)?;
    drop(coord);
    Ok(lease)
}

impl AgyHooksLease {
    /// Gives up the lease. The last Horizon removes the hook set, unless a
    /// holder keeps agent programs of this Horizon running.
    pub(super) fn release(mut self, kept_by_a_holder: bool) {
        let leases_dir = self.config_dir.join(LEASES_DIR);
        let coord = match user_skills::lock_coord(&leases_dir) {
            Ok(coord) => coord,
            Err(error) => {
                tracing::warn!(path = %leases_dir.display(), %error, "failed to lock Agy hooks cleanup");
                return;
            }
        };
        drop(self.live_lock.take());
        let _ = std::fs::remove_file(&self.live_path);
        let live_dir = leases_dir.join(LIVE_DIR);
        match user_skills::another_live_host(&live_dir, &self.live_path) {
            Ok(false) if !kept_by_a_holder => {
                if let Err(error) = remove(&self.config_dir) {
                    tracing::warn!(%error, "Agy hooks left in place");
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(path = %live_dir.display(), %error, "failed to inspect Agy hooks leases"),
        }
        drop(coord);
    }
}

impl Drop for AgyHooksLease {
    fn drop(&mut self) {
        if self.live_lock.take().is_some() {
            let _ = std::fs::remove_file(&self.live_path);
        }
    }
}

fn hook_set() -> Value {
    let handler = serde_json::json!([{
        "type": "command",
        "command": HOOK_COMMAND,
        "timeout": HOOK_TIMEOUT_SECONDS,
    }]);
    serde_json::json!({
        "SessionStart": handler,
        "PreInvocation": handler,
        "Stop": handler,
    })
}

fn write(config_dir: &Path) -> io::Result<bool> {
    let _config_lock = agy_mcp::lock_mcp_config(config_dir)?;
    let file = ConfigFile::read(config_dir.join(HOOKS_FILE), "Agy hooks file")?;
    let Some(updated) = json_member::set(file.text(), &[], HOOK_SET, &hook_set())? else {
        return Ok(false);
    };
    file.replace(Some(&updated))?;
    Ok(true)
}

fn remove(config_dir: &Path) -> io::Result<bool> {
    let _config_lock = agy_mcp::lock_mcp_config(config_dir)?;
    let file = ConfigFile::read(config_dir.join(HOOKS_FILE), "Agy hooks file")?;
    let Some(text) = file.text() else {
        return Ok(false);
    };
    let updated = match json_member::remove(text, &[], HOOK_SET)? {
        json_member::Removal::Absent => return Ok(false),
        json_member::Removal::Left(updated) => Some(updated),
        json_member::Removal::Empty => None,
    };
    file.replace(updated.as_deref())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KOMLA: &str = "{\n  \"komla\": {\n    \"Stop\": [\n      { \"type\": \"command\", \"command\": \"komla stop\" }\n    ]\n  }\n}\n";

    fn hooks(config_dir: &Path) -> Option<String> {
        std::fs::read_to_string(config_dir.join(HOOKS_FILE)).ok()
    }

    #[test]
    fn the_last_horizon_removes_its_hook_set_and_keeps_the_other_bytes() {
        let temp = tempfile::tempdir().expect("fixture");
        let config_dir = temp.path();
        std::fs::write(config_dir.join(HOOKS_FILE), KOMLA).expect("komla hooks");

        let first = bind(config_dir, OsStr::new("host-a")).expect("first host");
        let second = bind(config_dir, OsStr::new("host-b")).expect("second host");
        let written = hooks(config_dir).expect("hooks file");
        let parsed: Value = serde_json::from_str(&written).expect("valid JSON");
        assert_eq!(parsed["horizon"], hook_set());
        assert_eq!(parsed["komla"]["Stop"][0]["command"], "komla stop");
        assert!(written.starts_with(&KOMLA[..KOMLA.len() - 3]), "{written}");

        first.release(false);
        assert_eq!(
            hooks(config_dir).as_deref(),
            Some(written.as_str()),
            "another host runs"
        );
        second.release(false);
        assert_eq!(hooks(config_dir).as_deref(), Some(KOMLA), "the original bytes");
    }

    #[test]
    fn a_held_horizon_keeps_the_hook_set_and_a_created_file_goes_away() {
        let temp = tempfile::tempdir().expect("fixture");
        let config_dir = temp.path();
        bind(config_dir, OsStr::new("host-a")).expect("bind").release(true);
        assert!(
            hooks(config_dir).is_some_and(|text| text.contains(HOOK_SET)),
            "a holder runs"
        );
        bind(config_dir, OsStr::new("host-a")).expect("bind").release(false);
        assert_eq!(hooks(config_dir), None, "the file held only the Horizon set");
    }

    #[test]
    fn a_file_that_horizon_cannot_read_stays_unchanged() {
        let temp = tempfile::tempdir().expect("fixture");
        let config_dir = temp.path();
        std::fs::write(config_dir.join(HOOKS_FILE), "{ not json").expect("broken hooks");
        assert!(bind(config_dir, OsStr::new("host-a")).is_err());
        assert_eq!(hooks(config_dir).as_deref(), Some("{ not json"));
        #[cfg(unix)]
        {
            let link_dir = tempfile::tempdir().expect("fixture");
            std::fs::write(link_dir.path().join("target.json"), KOMLA).expect("target");
            std::os::unix::fs::symlink(link_dir.path().join("target.json"), link_dir.path().join(HOOKS_FILE))
                .expect("symlink");
            assert!(bind(link_dir.path(), OsStr::new("host-a")).is_err());
            assert_eq!(
                std::fs::read_to_string(link_dir.path().join("target.json")).expect("target"),
                KOMLA
            );
        }
    }

    #[test]
    fn the_hook_command_is_inert_outside_a_horizon_agy_panel() {
        let run = |kind: &str| {
            let output = std::process::Command::new("sh")
                .arg("-c")
                .arg(HOOK_COMMAND)
                .env("HORIZON_WORK_KIND", kind)
                .env("HORIZON_WORK_EXECUTABLE", "/bin/echo")
                .stdin(std::process::Stdio::null())
                .output()
                .expect("sh");
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        assert_eq!(run("claude"), "{}");
        assert_eq!(run("agy"), "--agent-work-hook");
        let unset = std::process::Command::new("sh")
            .arg("-c")
            .arg(HOOK_COMMAND)
            .env_remove("HORIZON_WORK_KIND")
            .env_remove("HORIZON_WORK_EXECUTABLE")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("sh");
        assert_eq!(String::from_utf8_lossy(&unset.stdout).trim(), "{}");
    }
}
