//! The Horizon hooks file of Grok, `hooks/horizon.json` in the Grok home.
//!
//! Grok has no flag that loads hooks for one launch, and it reads each JSON
//! file of its hooks folder. Horizon writes its own file while a Horizon of
//! this user runs. The hooks send the turn events of a Grok panel to
//! `horizon --agent-work-hook`, and do nothing outside a Horizon Grok panel.
//! The last Horizon that exits removes the file, unless a holder keeps its
//! panels. A file with this name that Horizon did not write stays unchanged.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::config_file::ConfigFile;
use super::hook_lease::HookLease;

const LIVE_DIR: &str = "grok-hooks";
/// Each file with hooks of Horizon has this text in its command.
const OWN_MARK: &str = "HORIZON_WORK_EXECUTABLE";
/// Grok stops a hook after this time and goes on. It waits for the hooks of a prompt, a tool call and a turn end.
const HOOK_TIMEOUT_SECONDS: u64 = 5;

/// Runs the hook command of the panel. In a Grok session that Horizon did not start it reads all of stdin and gives no
/// answer, which changes nothing in Grok.
const HOOK_COMMAND: &str = "[ \"${HORIZON_WORK_KIND:-}\" = grok ] && [ -x \"${HORIZON_WORK_EXECUTABLE:-}\" ] && exec \"$HORIZON_WORK_EXECUTABLE\" --agent-work-hook; cat >/dev/null";

const EVENTS: [&str; 10] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "StopCancelled",
    "SessionEnd",
];

/// This Horizon's claim on the hooks file.
pub(super) struct GrokHooksLease(HookLease);

/// Writes the hooks file and takes the lease of this Horizon on it.
pub(super) fn bind(grok_home: &Path, host_id: &OsStr) -> io::Result<GrokHooksLease> {
    HookLease::take(grok_home, LIVE_DIR, host_id, write).map(GrokHooksLease)
}

impl GrokHooksLease {
    /// Gives up the lease. The last Horizon removes the hooks file, unless a
    /// holder keeps agent programs of this Horizon running.
    pub(super) fn release(self, kept_by_a_holder: bool) {
        self.0.release(kept_by_a_holder, remove);
    }
}

fn hooks_file(grok_home: &Path) -> PathBuf {
    grok_home.join("hooks").join("horizon.json")
}

fn hooks_text() -> String {
    let events: Map<String, Value> = EVENTS
        .iter()
        .map(|event| {
            let handler = json!({"type": "command", "command": HOOK_COMMAND, "timeout": HOOK_TIMEOUT_SECONDS});
            let mut group = json!({"hooks": [handler]});
            if *event == "Notification" {
                group["matcher"] = json!("permission_prompt|idle_prompt");
            }
            ((*event).to_owned(), json!([group]))
        })
        .collect();
    format!("{:#}\n", json!({"hooks": events}))
}

fn read(grok_home: &Path) -> io::Result<ConfigFile> {
    let file = ConfigFile::read(hooks_file(grok_home), "Grok hooks file")?;
    if file.text().is_some_and(|text| !text.contains(OWN_MARK)) {
        return Err(io::Error::other(
            "hooks/horizon.json is not a file of Horizon; hooks left unchanged",
        ));
    }
    Ok(file)
}

fn write(grok_home: &Path) -> io::Result<()> {
    std::fs::create_dir_all(grok_home.join("hooks"))?;
    let file = read(grok_home)?;
    let hooks = hooks_text();
    if file.text() == Some(hooks.as_str()) {
        return Ok(());
    }
    file.replace(Some(&hooks))
}

fn remove(grok_home: &Path) -> io::Result<()> {
    let file = read(grok_home)?;
    if file.text().is_none() {
        return Ok(());
    }
    file.replace(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hooks(grok_home: &Path) -> Option<String> {
        std::fs::read_to_string(hooks_file(grok_home)).ok()
    }

    #[test]
    fn the_last_horizon_removes_the_grok_hooks_and_a_holder_keeps_them() {
        let temp = tempfile::tempdir().expect("fixture");
        let home = temp.path();
        std::fs::create_dir(home.join("hooks")).expect("hooks folder");
        std::fs::write(home.join("hooks/mine.json"), "{}").expect("a file of the person");

        let first = bind(home, OsStr::new("host-a")).expect("first host");
        let second = bind(home, OsStr::new("host-b")).expect("second host");
        let parsed: Value = serde_json::from_str(&hooks(home).expect("hooks file")).expect("valid JSON");
        for event in EVENTS {
            assert_eq!(
                parsed["hooks"][event][0]["hooks"][0]["command"], HOOK_COMMAND,
                "{event}"
            );
        }
        first.release(false);
        assert!(hooks(home).is_some(), "another host runs");
        second.release(true);
        assert!(hooks(home).is_some(), "a holder runs");
        bind(home, OsStr::new("host-a")).expect("bind").release(false);
        assert_eq!(hooks(home), None);
        assert!(home.join("hooks/mine.json").is_file());
    }

    #[test]
    fn an_older_file_of_horizon_is_replaced_and_the_file_of_a_person_stays() {
        let temp = tempfile::tempdir().expect("fixture");
        let home = temp.path();
        std::fs::create_dir(home.join("hooks")).expect("hooks folder");
        std::fs::write(hooks_file(home), format!("{{\"hooks\":{{\"Stop\":\"{OWN_MARK}\"}}}}")).expect("older file");
        let lease = bind(home, OsStr::new("host-a")).expect("bind");
        assert_eq!(hooks(home), Some(hooks_text()));
        lease.release(false);

        for text in ["{\"hooks\":{}}", "{ not json"] {
            std::fs::write(hooks_file(home), text).expect("the file of a person");
            assert!(bind(home, OsStr::new("host-a")).is_err());
            assert_eq!(hooks(home).as_deref(), Some(text));
        }
    }

    #[test]
    fn the_hook_command_is_inert_outside_a_horizon_grok_panel() {
        let run = |kind: Option<&str>| {
            let mut command = std::process::Command::new("sh");
            command.arg("-c").arg(HOOK_COMMAND).stdin(std::process::Stdio::null());
            match kind {
                Some(kind) => command
                    .env("HORIZON_WORK_KIND", kind)
                    .env("HORIZON_WORK_EXECUTABLE", "/bin/echo"),
                None => command
                    .env_remove("HORIZON_WORK_KIND")
                    .env_remove("HORIZON_WORK_EXECUTABLE"),
            };
            let output = command.output().expect("sh");
            (
                output.status.success(),
                String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            )
        };
        assert_eq!(run(Some("grok")), (true, "--agent-work-hook".to_owned()));
        assert_eq!(run(Some("claude")), (true, String::new()));
        assert_eq!(run(None), (true, String::new()));
    }
}
