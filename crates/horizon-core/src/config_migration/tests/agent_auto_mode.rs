use super::*;

fn args_of<'a>(config: &'a Config, name: &str) -> &'a [String] {
    &config
        .presets
        .iter()
        .find(|preset| preset.name == name)
        .unwrap_or_else(|| panic!("preset {name}"))
        .args
}

#[test]
fn v15_to_v16_names_the_automatic_mode_on_an_untouched_codex_preset() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    let mut v15 = Config {
        version: 15,
        ..Config::default()
    };
    for preset in &mut v15.presets {
        match preset.kind {
            PanelKind::Codex => preset.args = vec!["--no-alt-screen".to_string()],
            PanelKind::Grok => preset.args.clear(),
            _ => {}
        }
    }
    Config::save(&path, &v15).expect("save v15 store");

    let upgraded = Config::load(Some(&path)).expect("load and migrate v15 store");

    assert_eq!(upgraded.version, CURRENT_CONFIG_VERSION);
    assert_eq!(args_of(&upgraded, "Codex"), ["--approve-for-me", "--no-alt-screen"]);
    // A Grok panel offers to continue its work only with empty arguments.
    assert!(args_of(&upgraded, "Grok").is_empty());
    assert_eq!(args_of(&upgraded, "Claude Code"), ["--permission-mode", "auto"]);
    assert_eq!(args_of(&upgraded, "Agy"), ["--mode", "auto"]);
    let persisted = crate::config_store::ConfigStore::resolve(&path)
        .load()
        .expect("open store")
        .expect("persisted store");
    assert_eq!(persisted.config.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        args_of(&persisted.config, "Codex"),
        ["--approve-for-me", "--no-alt-screen"]
    );
    assert!(args_of(&persisted.config, "Grok").is_empty());
}

#[test]
fn a_v16_store_keeps_arguments_that_the_person_removed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    let mut v16 = Config::default();
    for preset in &mut v16.presets {
        match preset.kind {
            PanelKind::Codex => preset.args = vec!["--no-alt-screen".to_string()],
            PanelKind::Grok => preset.args.clear(),
            _ => {}
        }
    }
    Config::save(&path, &v16).expect("save v16 store");

    let reloaded = Config::load(Some(&path)).expect("reload v16 store");

    assert_eq!(args_of(&reloaded, "Codex"), ["--no-alt-screen"]);
    assert!(args_of(&reloaded, "Grok").is_empty());
}

#[test]
fn v15_to_v16_keeps_each_preset_that_the_person_changed() {
    let yaml = "\
version: 15
presets:
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
      - --model
      - gpt-5
    resume: fresh
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --sandbox
      - read-only
      - --no-alt-screen
    resume: fresh
  - name: Codex
    alias: cx
    kind: codex
    command: /usr/local/bin/codex
    args:
      - --no-alt-screen
    resume: fresh
  - name: My Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
    resume: fresh
  - name: Codex
    alias: other
    kind: codex
    args:
      - --no-alt-screen
    resume: fresh
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
    resume: last
  - name: Codex
    alias: cx
    kind: codex
    resume: fresh
  - name: Grok
    alias: gb
    kind: grok
    args:
      - --permission-mode
      - plan
    resume: fresh
  - name: Grok
    alias: gb
    kind: grok
    command: /usr/local/bin/grok
    resume: fresh
  - name: Grok
    alias: gb
    kind: grok
    resume: last
";
    let mut config: Config = serde_yaml::from_str(yaml).expect("should deserialize");
    let before: Vec<Vec<String>> = config.presets.iter().map(|preset| preset.args.clone()).collect();

    let migrated = migrate_in_memory(&mut config).expect("v15 -> v16 migration");

    assert!(migrated);
    assert_eq!(config.version, CURRENT_CONFIG_VERSION);
    let after: Vec<Vec<String>> = config.presets.iter().map(|preset| preset.args.clone()).collect();
    assert_eq!(after, before);
}
