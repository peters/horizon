//! The Horizon hooks in the Codex user hooks file `<codex home>/hooks.json`.
//!
//! Codex has no per-launch hook flag and trusts a user hook only through a
//! `[hooks.state]` entry in its `config.toml`. While a Horizon of this user
//! runs, Horizon adds one group with its own handler to each event that it
//! reads, and a trust entry for each of those groups. The handler sends the
//! events of a Codex panel to `horizon --agent-work-hook` and does nothing
//! outside a Horizon Codex panel. Horizon changes only its own groups and
//! trust entries, keeps every other byte of both files, and writes them
//! atomically under its own lock. The last Horizon of this user removes its
//! groups and trust entries when it exits, unless a holder keeps its panels.
//! A Horizon group that another group follows stays, because its removal would
//! move the trust keys of the groups after it.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::codex_trust::{self, Trust};
use super::config_file::ConfigFile;
use super::hook_lease::HookLease;
use super::{agy_mcp, json_member, mcp_skills};

const HOOKS_FILE: &str = "hooks.json";
const CONFIG_FILE: &str = "config.toml";
const LOCK_FILE: &str = ".horizon-hooks.lock";
const LIVE_DIR: &str = "codex-hooks";
const HOOK_TIMEOUT_SECONDS: u64 = 10;
/// Codex clamps the timeout of its `Interrupt` and `SessionEnd` hooks to this.
const SHORT_HOOK_TIMEOUT_SECONDS: u64 = 3;

/// One Codex event that Horizon reads: its name in the hooks file, its label
/// in a trust key and the timeout of the Horizon handler.
struct Event {
    name: &'static str,
    label: &'static str,
    timeout: u64,
}

/// `PreToolUse` lets the ledger tie a `PermissionRequest` to its tool call.
const EVENTS: [Event; 8] = [
    Event::new("SessionStart", "session_start", HOOK_TIMEOUT_SECONDS),
    Event::new("UserPromptSubmit", "user_prompt_submit", HOOK_TIMEOUT_SECONDS),
    Event::new("PreToolUse", "pre_tool_use", HOOK_TIMEOUT_SECONDS),
    Event::new("PermissionRequest", "permission_request", HOOK_TIMEOUT_SECONDS),
    Event::new("PostToolUse", "post_tool_use", HOOK_TIMEOUT_SECONDS),
    Event::new("Stop", "stop", HOOK_TIMEOUT_SECONDS),
    Event::new("Interrupt", "interrupt", SHORT_HOOK_TIMEOUT_SECONDS),
    Event::new("SessionEnd", "session_end", SHORT_HOOK_TIMEOUT_SECONDS),
];

impl Event {
    const fn new(name: &'static str, label: &'static str, timeout: u64) -> Self {
        Self { name, label, timeout }
    }

    fn group(&self) -> Value {
        serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": HOOK_COMMAND,
                "timeout": self.timeout,
            }],
        })
    }

    fn hash(&self) -> String {
        codex_trust::handler_hash(self.label, HOOK_COMMAND, self.timeout)
    }
}

/// Runs the hook command of the panel, and only reads its input in a Codex
/// session that Horizon did not start.
const HOOK_COMMAND: &str = "[ \"${HORIZON_WORK_KIND:-}\" = codex ] && [ -x \"${HORIZON_WORK_EXECUTABLE:-}\" ] && exec \"$HORIZON_WORK_EXECUTABLE\" --agent-work-hook; cat >/dev/null";

/// This Horizon's claim on the Horizon hooks of a Codex home.
pub(super) struct CodexHooksLease(HookLease);

/// Writes the Horizon hooks and their trust, and takes the lease of this
/// Horizon on them.
pub(super) fn bind(codex_home: &Path, host_id: &OsStr) -> io::Result<CodexHooksLease> {
    agy_mcp::ensure_real_directory(codex_home, "Codex home")?;
    HookLease::take(codex_home, LIVE_DIR, host_id, write).map(CodexHooksLease)
}

impl CodexHooksLease {
    /// Gives up the lease. The last Horizon removes the Horizon hooks, unless a
    /// holder keeps agent programs of this Horizon running.
    pub(super) fn release(self, kept_by_a_holder: bool) {
        self.0.release(kept_by_a_holder, remove);
    }
}

fn lock(codex_home: &Path) -> io::Result<File> {
    let lock = agy_mcp::open_private_lock_file(&codex_home.join(LOCK_FILE), "Codex hooks lock")?;
    mcp_skills::lock_config_file(&lock, "Codex hooks are busy; registration deferred")?;
    Ok(lock)
}

/// The hooks file as Codex names it in a trust key: through the real path of
/// the Codex home, such as `/private/var/...` for `/var/...` on macOS.
fn hooks_file_key(codex_home: &Path) -> io::Result<String> {
    std::fs::canonicalize(codex_home)?
        .join(HOOKS_FILE)
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Codex home is not valid UTF-8"))
}

fn trust<'a>(key: &'a str, hashes: &'a [String], groups: &[Option<usize>]) -> Vec<Trust<'a>> {
    EVENTS
        .iter()
        .zip(hashes)
        .zip(groups)
        .map(|((event, hash), group)| Trust {
            hooks_file: key,
            event_label: event.label,
            group: *group,
            hash,
        })
        .collect()
}

/// The index of the Horizon group of each event after the change, and the
/// hooks text with a Horizon group in each event.
fn add_groups(text: Option<&str>) -> io::Result<(Option<String>, [usize; EVENTS.len()])> {
    let mut current = text.map(str::to_owned);
    let mut changed = false;
    let mut indexes = [0; EVENTS.len()];
    if current.as_deref().is_none_or(|text| !has_member(text, &[], "hooks")) {
        let updated = json_member::set(current.as_deref(), &[], "hooks", &serde_json::json!({}))?;
        current = updated.or(current);
        changed = true;
    }
    let mut text = current.unwrap_or_default();
    for (index, event) in indexes.iter_mut().zip(&EVENTS) {
        let group = event.group();
        let Some(groups) = json_member::elements(&text, &["hooks", event.name])? else {
            *index = 0;
            if let Some(updated) = json_member::set(Some(&text), &["hooks"], event.name, &serde_json::json!([group]))? {
                text = updated;
                changed = true;
            }
            continue;
        };
        if let Some(found) = groups.iter().position(|existing| *existing == group) {
            *index = found;
        } else {
            *index = groups.len();
            text = json_member::push(&text, &["hooks", event.name], &group)?;
            changed = true;
        }
    }
    Ok((changed.then_some(text), indexes))
}

fn has_member(text: &str, path: &[&str], key: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|value| {
        path.iter()
            .try_fold(&value, |value, key| value.get(key))
            .is_some_and(|object| object.get(key).is_some())
    })
}

fn write(codex_home: &Path) -> io::Result<()> {
    let _lock = lock(codex_home)?;
    let hooks = ConfigFile::read(codex_home.join(HOOKS_FILE), "Codex hooks file")?;
    let config = ConfigFile::read(codex_home.join(CONFIG_FILE), "Codex configuration")?;
    let (updated_hooks, indexes) = add_groups(hooks.text())?;
    let key = hooks_file_key(codex_home)?;
    let hashes = EVENTS.map(|event| event.hash());
    let wanted = trust(&key, &hashes, &indexes.map(Some));
    // Trust first: Codex reports a hook without trust to the person.
    if let Some(updated) = codex_trust::apply(config.text(), &wanted)? {
        config.replace(Some(&updated))?;
    }
    if let Some(updated) = updated_hooks {
        hooks.replace(Some(&updated))?;
    }
    Ok(())
}

/// Removes each Horizon group that is the last group of its event, then the
/// trust of every Horizon group that is gone.
fn remove(codex_home: &Path) -> io::Result<()> {
    let _lock = lock(codex_home)?;
    let hooks = ConfigFile::read(codex_home.join(HOOKS_FILE), "Codex hooks file")?;
    let config = ConfigFile::read(codex_home.join(CONFIG_FILE), "Codex configuration")?;
    let mut kept = [None; EVENTS.len()];
    let mut text = hooks.text().map(str::to_owned);
    for (kept, event) in kept.iter_mut().zip(&EVENTS) {
        let group = event.group();
        let event = event.name;
        let Some(current) = text.as_deref() else {
            break;
        };
        let Some(groups) = json_member::elements(current, &["hooks", event])? else {
            continue;
        };
        if groups.last() == Some(&group) {
            text = Some(match json_member::pop(current, &["hooks", event])? {
                json_member::Removal::Left(updated) if groups.len() == 1 => {
                    match json_member::remove(&updated, &["hooks"], event)? {
                        json_member::Removal::Left(without) => without,
                        json_member::Removal::Empty | json_member::Removal::Absent => updated,
                    }
                }
                json_member::Removal::Left(updated) => updated,
                json_member::Removal::Empty | json_member::Removal::Absent => current.to_owned(),
            });
        }
        let groups = text
            .as_deref()
            .map(|current| json_member::elements(current, &["hooks", event]))
            .transpose()?
            .flatten()
            .unwrap_or_default();
        *kept = groups.iter().position(|existing| *existing == group);
    }
    let text = text.map(|current| match empty_hooks(&current) {
        Ok(true) => json_member::remove(&current, &[], "hooks").map(|removal| match removal {
            json_member::Removal::Left(without) => Some(without),
            json_member::Removal::Empty => None,
            json_member::Removal::Absent => Some(current.clone()),
        }),
        Ok(false) => Ok(Some(current)),
        Err(error) => Err(error),
    });
    let text = text.transpose()?.flatten();
    if text.as_deref() != hooks.text() {
        hooks.replace(text.as_deref())?;
    }
    let key = hooks_file_key(codex_home)?;
    let hashes = EVENTS.map(|event| event.hash());
    let wanted = trust(&key, &hashes, &kept);
    if let Some(updated) = codex_trust::apply(config.text(), &wanted)? {
        let updated = (!updated.trim().is_empty()).then_some(updated);
        config.replace(updated.as_deref())?;
    }
    Ok(())
}

fn empty_hooks(text: &str) -> io::Result<bool> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the file is not valid JSON"))?;
    Ok(value
        .get("hooks")
        .and_then(Value::as_object)
        .is_some_and(serde_json::Map::is_empty))
}

#[cfg(test)]
mod tests;
