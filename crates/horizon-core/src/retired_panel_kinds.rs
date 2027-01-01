//! Panel kinds that a later release removed.
//!
//! A config, a preset or a saved board can still name one of them. The typed form no longer
//! has the variant, so a plain parse refuses the whole file. The loaders rewrite these entries
//! first, and the person keeps the other workspaces, panels, presets and settings.

use std::borrow::Cow;

use serde_yaml::{Mapping, Value};

/// Panel kinds that a later release removed, as they appear in YAML or JSON. Each entry goes.
const RETIRED: [&str; 6] = ["upkeep", "setup_board", "editor", "git_changes", "usage", "gemini"];

/// Coding agents that a later release removed. A preset goes. A panel stays in its place as a plain
/// shell, because its name, folder and size belong to the person.
const RETIRED_AGENTS: [&str; 2] = ["open_code", "kilo_code"];

/// What a panel of a retired agent and its template keep. The program, the arguments, the session
/// and the work of the agent do not come back.
const KEPT_PANEL_FIELDS: [&str; 12] = [
    "local_id",
    "name",
    "name_is_custom",
    "cwd",
    "rows",
    "cols",
    "position",
    "size",
    "template",
    "workspace_index",
    "workspace_name",
    "panel_index",
];

const KIND: &str = "kind";

/// The key of the panels of a saved board. The runtime index keeps each of them as a row.
pub(crate) const PANELS: &str = "panels";

/// The YAML document `content` without the panel kinds that are gone.
///
/// `content` that this walk does not understand comes back unchanged, so the typed parse
/// reports the problem in its own terms.
pub(crate) fn without_retired(content: &str) -> Cow<'_, str> {
    yaml_without_retired("", content)
}

/// As [`without_retired`], for a value that stands under `key` in a saved file.
pub(crate) fn yaml_without_retired<'a>(key: &str, content: &'a str) -> Cow<'a, str> {
    let Ok(mut value) = serde_yaml::from_str::<Value>(content) else {
        return Cow::Borrowed(content);
    };
    if !retire(key, &mut value) {
        return Cow::Borrowed(content);
    }
    serde_yaml::to_string(&value).map_or(Cow::Borrowed(content), Cow::Owned)
}

/// As [`yaml_without_retired`], for a value that a SQLite store keeps as JSON.
pub(crate) fn json_without_retired<'a>(key: &str, content: &'a str) -> Cow<'a, str> {
    let Ok(mut value) = serde_json::from_str::<Value>(content) else {
        return Cow::Borrowed(content);
    };
    if !retire(key, &mut value) {
        return Cow::Borrowed(content);
    }
    serde_json::to_string(&value).map_or(Cow::Borrowed(content), Cow::Owned)
}

/// Rewrite the retired kinds in `value`, which stands under `key`. Returns whether it changed.
fn retire(key: &str, value: &mut Value) -> bool {
    let mut changed = false;
    if names_one_of(value, &RETIRED_AGENTS) {
        match (key, &mut *value) {
            ("terminals" | PANELS | "template", Value::Mapping(panel)) => {
                become_shell(panel);
                changed = true;
            }
            ("session_binding", binding) => {
                *binding = Value::Null;
                return true;
            }
            _ => {}
        }
    }
    match value {
        Value::Mapping(mapping) => {
            for (key, entry) in mapping.iter_mut() {
                changed |= retire(key.as_str().unwrap_or_default(), entry);
            }
        }
        Value::Sequence(items) => {
            let before = items.len();
            let is_preset = key == "presets";
            items.retain(|item| !(names_one_of(item, &RETIRED) || is_preset && names_one_of(item, &RETIRED_AGENTS)));
            changed |= items.len() != before;
            for item in items.iter_mut() {
                changed |= retire(key, item);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Tagged(_) => {}
    }
    changed
}

fn names_one_of(entry: &Value, kinds: &[&str]) -> bool {
    entry
        .get(KIND)
        .and_then(Value::as_str)
        .is_some_and(|kind| kinds.contains(&kind))
}

fn become_shell(panel: &mut Mapping) {
    panel.retain(|key, _| key.as_str().is_some_and(|key| KEPT_PANEL_FIELDS.contains(&key)));
    panel.insert(KIND.into(), "shell".into());
    // A template has no default for its arguments.
    panel.insert("args".into(), Value::Sequence(Vec::new()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upkeep_terminal_goes_and_the_others_stay() {
        let content = "\
workspaces:
- name: Upkeep
  terminals:
  - name: Upkeep
    kind: upkeep
- name: Work
  terminals:
  - name: Shell
    kind: shell
";
        let scrubbed = without_retired(content);
        assert!(!scrubbed.contains("upkeep"), "{scrubbed}");
        assert!(scrubbed.contains("name: Work"), "{scrubbed}");
        assert!(scrubbed.contains("name: Shell"), "{scrubbed}");
    }

    #[test]
    fn a_preset_and_a_panel_of_the_retired_kind_go_too() {
        let content = "\
presets:
- name: Upkeep
  kind: upkeep
- name: Shell
  kind: shell
workspaces:
- name: Work
  panels:
  - kind: upkeep
  - kind: shell
";
        let scrubbed = without_retired(content);
        assert!(!scrubbed.contains("upkeep"), "{scrubbed}");
        assert!(scrubbed.contains("name: Shell"), "{scrubbed}");
        assert!(scrubbed.contains("kind: shell"), "{scrubbed}");
    }

    #[test]
    fn a_setup_board_panel_goes_and_the_others_stay() {
        let content = "\
workspaces:
- name: Work
  terminals:
  - name: Setup board
    kind: setup_board
  - name: Shell
    kind: shell
";
        let scrubbed = without_retired(content);
        assert!(!scrubbed.contains("setup_board"), "{scrubbed}");
        assert!(scrubbed.contains("name: Shell"), "{scrubbed}");
    }

    #[test]
    fn content_without_a_retired_kind_comes_back_untouched() {
        let content = "workspaces:\n- name: Work\n  terminals:\n  - name: Shell\n    kind: shell\n";
        assert!(matches!(without_retired(content), Cow::Borrowed(_)), "no rewrite");
    }

    #[test]
    fn content_that_is_not_yaml_comes_back_untouched() {
        let content = "workspaces: [unclosed\n";
        assert!(matches!(without_retired(content), Cow::Borrowed(_)), "no rewrite");
    }

    #[test]
    fn json_setup_board_and_upkeep_entries_go_and_the_others_stay() {
        let content = r#"[{"name":"Setup","kind":"setup_board"},{"name":"Upkeep","kind":"upkeep"},{"name":"Shell","kind":"shell"}]"#;
        let scrubbed = json_without_retired("presets", content);
        assert!(!scrubbed.contains("setup_board"), "{scrubbed}");
        assert!(!scrubbed.contains("upkeep"), "{scrubbed}");
        assert!(scrubbed.contains("Shell"), "{scrubbed}");
    }

    #[test]
    fn json_without_retired_kinds_or_malformed_comes_back_untouched() {
        let clean = r#"[{"name":"Shell","kind":"shell"}]"#;
        assert!(
            matches!(json_without_retired("presets", clean), Cow::Borrowed(_)),
            "no rewrite"
        );
        let malformed = "[{\"name\":";
        assert!(
            matches!(json_without_retired("presets", malformed), Cow::Borrowed(_)),
            "malformed json left to typed parser"
        );
    }

    #[test]
    fn gemini_presets_and_panels_are_scrubbed_from_yaml_and_json() {
        let yaml = "\
presets:
- name: Gemini CLI
  alias: gm
  kind: gemini
- name: Agy
  alias: ag
  kind: agy
workspaces:
- name: Work
  panels:
  - name: Gemini
    kind: gemini
  - name: Shell
    kind: shell
";
        let scrubbed_yaml = without_retired(yaml);
        assert!(!scrubbed_yaml.contains("gemini"), "{scrubbed_yaml}");
        assert!(scrubbed_yaml.contains("kind: agy"), "{scrubbed_yaml}");
        assert!(scrubbed_yaml.contains("kind: shell"), "{scrubbed_yaml}");

        let json = r#"[{"name":"Gemini CLI","kind":"gemini"},{"name":"Agy","kind":"agy"}]"#;
        let scrubbed_json = json_without_retired("presets", json);
        assert!(!scrubbed_json.contains("gemini"), "{scrubbed_json}");
        assert!(scrubbed_json.contains("Agy"), "{scrubbed_json}");
    }

    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).expect("JSON")
    }

    #[test]
    fn a_preset_of_a_removed_agent_goes_from_yaml_and_json() {
        let yaml = "\
presets:
- name: OpenCode
  alias: oc
  kind: open_code
  resume: fresh
- name: Kilo by hand
  kind: kilo_code
  args: [--model, sample]
- name: Pi
  alias: pi
  kind: pi
";
        let presets: Value = serde_yaml::from_str(&without_retired(yaml)).expect("YAML");
        let expected: Value = serde_yaml::from_str("presets: [{name: Pi, alias: pi, kind: pi}]").expect("YAML");
        assert_eq!(presets, expected);

        let rows = r#"[{"name":"KiloCode","kind":"kilo_code"},{"name":"OpenCode","kind":"open_code"},{"name":"Pi","kind":"pi"}]"#;
        assert_eq!(
            json(&json_without_retired("presets", rows)),
            json(r#"[{"name":"Pi","kind":"pi"}]"#)
        );
    }

    #[test]
    fn a_panel_of_a_removed_agent_becomes_a_shell_in_its_place() {
        for kind in ["open_code", "kilo_code"] {
            let panel = format!(
                r#"{{"local_id":"p-1","name":"Tide work","name_is_custom":true,"kind":"{kind}","view":"conversation",
                "text_size":120,"command":"/opt/agent","args":["--model","sample"],"cwd":"/work/tide","rows":30,"cols":100,
                "ssh_connection":{{"host":"example.test"}},"resume":{{"session":{{"session_id":"s-1"}}}},
                "work_resume":{{"enabled":true,"max_downtime_seconds":60}},"position":[10.5,20.0],"size":[640.0,480.0],
                "session_binding":{{"kind":"{kind}","session_id":"s-1","cwd":"/work/tide","label":null,"updated_at":4}},
                "template":{{"workspace_index":1,"workspace_name":"Work","panel_index":2,"kind":"{kind}",
                "command":"/opt/agent","args":["--model","sample"],"cwd":"/work/tide"}}}}"#
            );
            let shell = json(
                r#"{"local_id":"p-1","name":"Tide work","name_is_custom":true,"kind":"shell","args":[],
                "cwd":"/work/tide","rows":30,"cols":100,"position":[10.5,20.0],"size":[640.0,480.0],
                "template":{"workspace_index":1,"workspace_name":"Work","panel_index":2,"kind":"shell","args":[],
                "cwd":"/work/tide"}}"#,
            );
            assert_eq!(json(&json_without_retired(PANELS, &panel)), shell, "a row of {kind}");

            let board = format!(r#"{{"workspaces":[{{"panels":[{panel},{{"local_id":"p-2","kind":"pi"}}]}}]}}"#);
            let board: Value = serde_yaml::from_str(&without_retired(&board)).expect("YAML");
            let board = serde_json::to_value(&board).expect("JSON");
            assert_eq!(board["workspaces"][0]["panels"][0], shell, "a board with {kind}");
            assert_eq!(
                board["workspaces"][0]["panels"][1],
                json(r#"{"local_id":"p-2","kind":"pi"}"#)
            );
        }
    }

    #[test]
    fn a_binding_to_a_removed_agent_goes_and_other_data_with_its_name_stays() {
        let row = r#"{"kind":"pi","session_binding":{"kind":"open_code","session_id":"s-1"}}"#;
        assert_eq!(
            json(&json_without_retired(PANELS, row)),
            json(r#"{"kind":"pi","session_binding":null}"#)
        );
        let opaque = r#"{"cloud_groups":[{"kind":"kilo_code","panels":["p-1"]}]}"#;
        assert!(
            matches!(json_without_retired("", opaque), Cow::Borrowed(_)),
            "no rewrite"
        );
    }
}
