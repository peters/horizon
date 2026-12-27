use std::io;
use std::path::Path;

use horizon_core::agent_work::{HOOK_COMMAND, HOOK_SHELL, PI_EXTENSION_FILE, SESSION_END_ARGUMENT};
use serde_json::json;

const PI_EXTENSION: &str = include_str!(concat!(env!("OUT_DIR"), "/assets/plugins/pi/horizon-work.ts"));

/// The notifications that can be the only sign of an open prompt.
const WAIT_NOTIFICATIONS: &str = "permission_prompt|agent_needs_input";

/// This plugin is attached only to opted-in panels. Its command uses a quoted
/// environment expansion so paths remain data and every hook runs the same
/// executable as its owning Horizon process.
pub(super) fn install(directory: &Path) -> io::Result<()> {
    super::sync_file_if_changed(
        &directory.join(".claude-plugin/plugin.json"),
        &json!({"name": "horizon-work-resume", "version": "0.1.0", "description": "Record opted-in panel work across restarts"}).to_string(),
    )?;
    let mut hooks = serde_json::Map::new();
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "Stop",
        "StopFailure",
        "SessionEnd",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Elicitation",
        "ElicitationResult",
        "Notification",
    ] {
        let mut entry = json!({"hooks": [{
            "type": "command", "command": HOOK_COMMAND, "shell": HOOK_SHELL, "timeout": 3
        }]});
        if event == "Notification" {
            entry["matcher"] = WAIT_NOTIFICATIONS.into();
        }
        if event == "SessionEnd" {
            entry["hooks"][0]["command"] = format!("{HOOK_COMMAND} {SESSION_END_ARGUMENT}").into();
        }
        hooks.insert(event.into(), json!([entry]));
    }
    super::sync_file_if_changed(
        &directory.join("hooks/hooks.json"),
        &json!({"hooks": hooks}).to_string(),
    )?;
    super::sync_file_if_changed(&directory.join(PI_EXTENSION_FILE), PI_EXTENSION)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedicated_plugin_preserves_hook_identity_without_embedded_host_paths() {
        let directory = tempfile::tempdir().expect("plugin");
        install(directory.path()).expect("install");
        let text = std::fs::read_to_string(directory.path().join("hooks/hooks.json")).expect("hooks");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["hooks"].as_object().expect("events").len(), 12);
        assert_eq!(
            value["hooks"]["Notification"][0]["matcher"],
            "permission_prompt|agent_needs_input"
        );
        assert!(value["hooks"]["PermissionRequest"][0].get("matcher").is_none());
        assert!(value["hooks"].get("PostToolUseFailure").is_some());
        assert_eq!(value["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 3);
        for (event, entries) in value["hooks"].as_object().expect("events") {
            let command = entries[0]["hooks"][0]["command"].as_str().expect("command");
            let argument = if event == "SessionEnd" { " session-end" } else { "" };
            assert_eq!(
                command,
                format!("\"${{HORIZON_WORK_EXECUTABLE}}\" --agent-work-hook{argument}")
            );
        }
        assert!(!text.contains(directory.path().to_str().expect("path")));
        let extension = std::fs::read_to_string(directory.path().join(PI_EXTENSION_FILE)).expect("pi extension");
        assert!(extension.contains("--agent-work-hook"));
        assert!(extension.contains("HORIZON_WORK_EXECUTABLE"));
        install(directory.path()).expect("idempotent install");
        assert_eq!(
            text,
            std::fs::read_to_string(directory.path().join("hooks/hooks.json")).expect("hooks")
        );
    }
}
