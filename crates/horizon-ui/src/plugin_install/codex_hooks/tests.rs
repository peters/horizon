use super::*;

const KOMLA_HOOKS: &str = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"notify --event Stop\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
const CONFIG: &str = "model = \"gpt-5\"\n\n[projects.\"/work\"]\ntrust_level = \"trusted\"\n";

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn trusted(config: &str, key: &str) -> Option<String> {
    let document: toml_edit::DocumentMut = config.parse().expect("valid TOML");
    document
        .get("hooks")?
        .get("state")?
        .get(key)?
        .get("trusted_hash")?
        .as_str()
        .map(str::to_owned)
}

#[test]
fn the_last_horizon_removes_its_groups_and_trust_and_keeps_the_other_bytes() {
    let temp = tempfile::tempdir().expect("fixture");
    let home = temp.path();
    std::fs::write(home.join(HOOKS_FILE), KOMLA_HOOKS).expect("hooks");
    std::fs::write(home.join(CONFIG_FILE), CONFIG).expect("config");

    let first = bind(home, OsStr::new("host-a")).expect("first host");
    let second = bind(home, OsStr::new("host-b")).expect("second host");
    let hooks = read(&home.join(HOOKS_FILE)).expect("hooks");
    let value: Value = serde_json::from_str(&hooks).expect("valid JSON");
    assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["command"], "notify --event Stop");
    assert_eq!(value["hooks"]["Stop"][1], EVENTS[5].group());
    for event in &EVENTS {
        assert_eq!(
            value["hooks"][event.name].as_array().and_then(|groups| groups.last()),
            Some(&event.group())
        );
    }
    assert_eq!(
        value["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 3,
        "Codex clamps it"
    );
    let config = read(&home.join(CONFIG_FILE)).expect("config");
    let real = std::fs::canonicalize(home).expect("real path").join(HOOKS_FILE);
    let key = |label: &str, index: usize| format!("{}:{label}:{index}:0", real.display());
    assert_eq!(
        trusted(&config, &key("stop", 1)),
        Some(codex_trust::handler_hash("stop", HOOK_COMMAND, HOOK_TIMEOUT_SECONDS))
    );
    assert_eq!(
        trusted(&config, &key("session_end", 0)),
        Some(codex_trust::handler_hash(
            "session_end",
            HOOK_COMMAND,
            SHORT_HOOK_TIMEOUT_SECONDS
        ))
    );
    assert!(config.contains("trust_level = \"trusted\""));

    first.release(false);
    assert_eq!(read(&home.join(HOOKS_FILE)), Some(hooks), "another host runs");
    second.release(false);
    assert_eq!(
        read(&home.join(HOOKS_FILE)).as_deref(),
        Some(KOMLA_HOOKS),
        "the original hooks"
    );
    assert_eq!(
        read(&home.join(CONFIG_FILE)).as_deref(),
        Some(CONFIG),
        "the original configuration"
    );
}

#[test]
fn a_horizon_group_that_another_group_follows_stays_with_its_trust() {
    let temp = tempfile::tempdir().expect("fixture");
    let home = temp.path();
    bind(home, OsStr::new("host-a")).expect("bind").release(true);
    assert!(read(&home.join(HOOKS_FILE)).is_some(), "a holder runs");
    let lease = bind(home, OsStr::new("host-a")).expect("bind again");
    let hooks = read(&home.join(HOOKS_FILE)).expect("hooks");
    let other = serde_json::json!({"hooks": [{"type": "command", "command": "later"}]});
    let followed = json_member::push(&hooks, &["hooks", "Stop"], &other).expect("push");
    std::fs::write(home.join(HOOKS_FILE), &followed).expect("another tool");
    lease.release(false);

    let left: Value = serde_json::from_str(&read(&home.join(HOOKS_FILE)).expect("hooks")).expect("valid JSON");
    assert_eq!(left["hooks"]["Stop"], serde_json::json!([EVENTS[5].group(), other]));
    assert!(left["hooks"].get("PostToolUse").is_none(), "the last groups go");
    let config = read(&home.join(CONFIG_FILE)).expect("config");
    let real = std::fs::canonicalize(home).expect("real path").join(HOOKS_FILE);
    let stop = format!("{}:stop:0:0", real.display());
    assert!(trusted(&config, &stop).is_some(), "the kept group keeps its trust");
    let post = format!("{}:post_tool_use:0:0", real.display());
    assert_eq!(trusted(&config, &post), None);
}

#[test]
fn a_new_codex_home_gets_both_files_and_loses_them_again() {
    let temp = tempfile::tempdir().expect("fixture");
    let home = temp.path().join("codex");
    bind(&home, OsStr::new("host-a")).expect("bind").release(false);
    assert_eq!(read(&home.join(HOOKS_FILE)), None);
    assert_eq!(read(&home.join(CONFIG_FILE)), None);
}

#[test]
fn files_that_horizon_cannot_read_stay_unchanged() {
    let temp = tempfile::tempdir().expect("fixture");
    let home = temp.path();
    std::fs::write(home.join(HOOKS_FILE), "{\"hooks\": []}").expect("hooks");
    std::fs::write(home.join(CONFIG_FILE), CONFIG).expect("config");
    assert!(bind(home, OsStr::new("host-a")).is_err());
    assert_eq!(read(&home.join(HOOKS_FILE)).as_deref(), Some("{\"hooks\": []}"));
    assert_eq!(read(&home.join(CONFIG_FILE)).as_deref(), Some(CONFIG));

    std::fs::write(home.join(HOOKS_FILE), KOMLA_HOOKS).expect("hooks");
    std::fs::write(home.join(CONFIG_FILE), "hooks = 1\n").expect("config");
    assert!(bind(home, OsStr::new("host-a")).is_err());
    assert_eq!(read(&home.join(HOOKS_FILE)).as_deref(), Some(KOMLA_HOOKS));
}

#[test]
fn the_hook_command_is_inert_outside_a_horizon_codex_panel() {
    let run = |kind: Option<&str>| {
        let mut command = std::process::Command::new("sh");
        command
            .arg("-c")
            .arg(HOOK_COMMAND)
            .env("HORIZON_WORK_EXECUTABLE", "/bin/echo")
            .stdin(std::process::Stdio::null());
        match kind {
            Some(kind) => command.env("HORIZON_WORK_KIND", kind),
            None => command.env_remove("HORIZON_WORK_KIND"),
        };
        let output = command.output().expect("sh");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        )
    };
    assert_eq!(run(Some("claude")), (true, String::new()));
    assert_eq!(run(None), (true, String::new()));
    assert_eq!(run(Some("codex")), (true, "--agent-work-hook".to_owned()));
}
