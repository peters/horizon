//! The `[hooks.state]` trust entries of the Horizon hooks in the Codex user
//! configuration `config.toml`.
//!
//! Codex runs a hook from a user hooks file only when `config.toml` holds a
//! `trusted_hash` for it under the key `<hooks file>:<event>:<group>:<handler>`.
//! The hash is the SHA-256 of the compact JSON of the event label and the
//! handler, with sorted keys and the timeout and `async` that Codex fills in.
//! Horizon adds and removes only entries whose hash is the hash of its own
//! handler, and `toml_edit` keeps every other byte of the file.

use std::io;

use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, Table};

/// The trust hash of a command handler without a matcher.
pub(super) fn handler_hash(event_label: &str, command: &str, timeout_seconds: u64) -> String {
    let normalized = serde_json::json!({
        "event_name": event_label,
        "hooks": [{
            "async": false,
            "command": command,
            "timeout": timeout_seconds,
            "type": "command",
        }],
    });
    // `serde_json` without `preserve_order` writes object keys in sorted order.
    let digest = Sha256::digest(normalized.to_string().as_bytes());
    format!("sha256:{}", hex(&digest))
}

/// One trust entry that Horizon wants: the hooks file, the event label, the
/// index of the Horizon group and the hash of its handler.
pub(super) struct Trust<'a> {
    pub(super) hooks_file: &'a str,
    pub(super) event_label: &'a str,
    pub(super) group: Option<usize>,
    pub(super) hash: &'a str,
}

impl Trust<'_> {
    fn prefix(&self) -> String {
        format!("{}:{}:", self.hooks_file, self.event_label)
    }

    fn key(&self, group: usize) -> String {
        format!("{}{group}:0", self.prefix())
    }

    /// Whether `key` is a handler 0 entry of this event with any group index.
    fn matches(&self, key: &str) -> bool {
        key.strip_prefix(&self.prefix())
            .and_then(|rest| rest.strip_suffix(":0"))
            .is_some_and(|group| !group.is_empty() && group.bytes().all(|byte| byte.is_ascii_digit()))
    }
}

/// Makes `config.toml` trust exactly the wanted Horizon groups: it adds the
/// entry for each group that is `Some`, and removes every other entry of the
/// same event that holds the Horizon hash. Returns `None` when nothing changes.
pub(super) fn apply(text: Option<&str>, wanted: &[Trust<'_>]) -> io::Result<Option<String>> {
    let original = text.unwrap_or_default();
    let mut document: DocumentMut = original
        .parse()
        .map_err(|_| invalid("the Codex configuration is not valid TOML"))?;
    let mut changed = false;
    let needs_state = wanted.iter().any(|trust| trust.group.is_some());
    let Some(state) = state_table(&mut document, needs_state)? else {
        return Ok(None);
    };
    for trust in wanted {
        let outdated: Vec<String> = state
            .iter()
            .filter(|(key, item)| {
                trust.matches(key)
                    && trust.group.is_none_or(|group| *key != trust.key(group))
                    && holds_only_hash(item, trust.hash)
            })
            .map(|(key, _)| key.to_owned())
            .collect();
        for key in outdated {
            state.remove(&key);
            changed = true;
        }
        let Some(group) = trust.group else {
            continue;
        };
        let key = trust.key(group);
        let current = state
            .get(&key)
            .and_then(|item| item.get("trusted_hash"))
            .and_then(Item::as_str);
        if current == Some(trust.hash) {
            continue;
        }
        let entry = state.entry(&key).or_insert_with(|| Item::Table(Table::new()));
        let entry = entry
            .as_table_mut()
            .ok_or_else(|| invalid("a Codex hook trust entry is not a table"))?;
        entry.insert("trusted_hash", toml_edit::value(trust.hash));
        changed = true;
    }
    Ok(changed.then(|| document.to_string()))
}

/// The `[hooks.state]` table, created as implicit tables when `create` holds.
fn state_table(document: &mut DocumentMut, create: bool) -> io::Result<Option<&mut Table>> {
    let mut table = document.as_table_mut();
    for name in ["hooks", "state"] {
        if !table.contains_key(name) {
            if !create {
                return Ok(None);
            }
            let mut implicit = Table::new();
            implicit.set_implicit(true);
            table.insert(name, Item::Table(implicit));
        }
        table = table
            .get_mut(name)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| invalid("the Codex hooks configuration is not a table"))?;
    }
    Ok(Some(table))
}

fn holds_only_hash(item: &Item, hash: &str) -> bool {
    item.as_table()
        .is_some_and(|table| table.len() == 1 && table.get("trusted_hash").and_then(Item::as_str) == Some(hash))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "model = \"gpt-5\"\n\n[hooks.state]\n\n[hooks.state.\"/h/.codex/hooks.json:stop:0:0\"]\ntrusted_hash = \"sha256:other\"\n\n[mcp_servers.x]\ncommand = \"x\"\n";

    fn trust(group: Option<usize>) -> Trust<'static> {
        Trust {
            hooks_file: "/h/.codex/hooks.json",
            event_label: "stop",
            group,
            hash: "sha256:horizon",
        }
    }

    #[test]
    fn the_hash_matches_the_codex_rule() {
        let hash = handler_hash("stop", "echo", 10);
        assert!(hash.starts_with("sha256:") && hash.len() == "sha256:".len() + 64);
        assert_ne!(hash, handler_hash("post_tool_use", "echo", 10));
        assert_eq!(
            handler_hash("stop", "true", 600),
            "sha256:2ba34c7a02841fada06b868a093d041fd3d9de81883c789a321916b0aa118851"
        );
    }

    #[test]
    fn horizon_entries_come_and_go_and_keep_the_other_bytes() {
        let added = apply(Some(CONFIG), &[trust(Some(1))]).expect("apply").expect("changed");
        let mut lines = added.lines();
        assert!(
            CONFIG.lines().all(|line| lines.any(|other| other == line)),
            "the other lines stay in order: {added}"
        );
        assert!(added.contains("[hooks.state.\"/h/.codex/hooks.json:stop:1:0\"]\ntrusted_hash = \"sha256:horizon\""));
        assert_eq!(apply(Some(&added), &[trust(Some(1))]).expect("apply"), None);

        let moved = apply(Some(&added), &[trust(Some(2))]).expect("apply").expect("changed");
        assert!(!moved.contains(":stop:1:0"), "the old index goes: {moved}");
        assert!(moved.contains(":stop:2:0"));
        assert!(moved.contains("sha256:other"), "another tool keeps its entry");

        let removed = apply(Some(&moved), &[trust(None)]).expect("apply").expect("changed");
        assert_eq!(removed, CONFIG);
        assert_eq!(apply(Some(CONFIG), &[trust(None)]).expect("apply"), None);
    }

    #[test]
    fn a_new_configuration_gets_implicit_tables() {
        let added = apply(None, &[trust(Some(0))]).expect("apply").expect("changed");
        assert_eq!(
            added,
            "[hooks.state.\"/h/.codex/hooks.json:stop:0:0\"]\ntrusted_hash = \"sha256:horizon\"\n"
        );
        assert_eq!(apply(Some(&added), &[trust(None)]).expect("apply"), Some(String::new()));
        assert_eq!(apply(None, &[trust(None)]).expect("apply"), None);
    }

    #[test]
    fn foreign_or_changed_entries_and_invalid_files_stay() {
        let edited =
            "[hooks.state.\"/h/.codex/hooks.json:stop:1:0\"]\ntrusted_hash = \"sha256:horizon\"\nenabled = false\n";
        assert_eq!(
            apply(Some(edited), &[trust(None)]).expect("apply"),
            None,
            "a person changed it"
        );
        assert!(apply(Some("hooks = 1"), &[trust(Some(0))]).is_err());
        assert!(apply(Some("hooks = { state = {} }"), &[trust(Some(0))]).is_err());
        assert!(apply(Some("[hooks"), &[trust(Some(0))]).is_err());
    }
}
