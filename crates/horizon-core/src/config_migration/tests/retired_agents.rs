use super::*;
use crate::config_store::ConfigStore;

/// The agent presets of version 6, and a preset with arguments of the person.
const PRESETS: &str = "\
presets:
  - {name: Shell, alias: sh, kind: shell, resume: fresh}
  - {name: Codex, alias: cx, kind: codex, args: [--no-alt-screen], resume: last}
  - {name: OpenCode, alias: oc, kind: open_code, resume: last}
  - {name: OpenCode (Fresh), alias: ocf, kind: open_code, resume: fresh}
  - {name: My own shell, alias: mine, kind: shell, args: [--login], resume: fresh}
  - {name: KiloCode, alias: kc, kind: kilo_code, resume: last}
  - {name: Kilo by hand, alias: kh, kind: kilo_code, args: [--model, sample], resume: fresh}
";

fn names(config: &Config) -> Vec<&str> {
    config.presets.iter().map(|preset| preset.name.as_str()).collect()
}

#[test]
fn a_config_of_each_older_version_loses_only_the_presets_of_the_removed_agents() {
    for version in 1..CURRENT_CONFIG_VERSION {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, format!("version: {version}\n{PRESETS}")).expect("write the config");

        let config = Config::load(Some(&path)).unwrap_or_else(|error| panic!("version {version} loads: {error}"));

        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        assert_eq!(
            names(&config)[..3],
            ["Shell", "Codex", "My own shell"],
            "version {version}"
        );
        let stored = ConfigStore::resolve(&path)
            .load()
            .expect("open the store")
            .expect("the store exists");
        assert_eq!(
            stored.config, config,
            "version {version}: the store holds the migrated settings"
        );
    }
}

#[test]
fn a_store_of_v19_with_the_removed_agents_loads_and_is_written_back_without_them() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    let mut v19 = Config {
        version: 19,
        ..Config::default()
    };
    v19.features.sidebar_accordion = true;
    Config::save(&path, &v19).expect("save the store of version 19");
    let store = ConfigStore::resolve(&path);
    let connection = rusqlite::Connection::open(store.path()).expect("open the store");
    for (section, data) in [
        (
            "presets",
            r#"[{"name":"Shell","alias":"sh","kind":"shell","command":null,"args":[],"resume":"fresh"},
            {"name":"OpenCode","alias":"oc","kind":"open_code","command":null,"args":[],"resume":"fresh"},
            {"name":"KiloCode","alias":"kc","kind":"kilo_code","command":null,"args":[],"resume":"fresh"},
            {"name":"Pi","alias":"pi","kind":"pi","command":null,"args":[],"resume":"fresh"}]"#,
        ),
        (
            "workspaces",
            r#"[{"name":"Work","terminals":[{"name":"Helper","kind":"open_code","command":"/opt/agent",
            "args":["--model","sample"],"cwd":"/work/tide","position":[10.0,20.0],"size":[640.0,480.0]},
            {"name":"Pi","kind":"pi"}]}]"#,
        ),
    ] {
        let written = connection
            .execute(
                "UPDATE settings SET data = ?1 WHERE section = ?2",
                rusqlite::params![data, section],
            )
            .expect("write the section");
        assert_eq!(written, 1, "{section}");
    }
    drop(connection);

    let config = Config::load(Some(&path)).expect("the store of version 19 loads");

    assert_eq!(config.version, CURRENT_CONFIG_VERSION);
    assert_eq!(names(&config), ["Shell", "Pi"]);
    assert!(config.features.sidebar_accordion, "the other settings stay");
    let [helper, pi] = config.workspaces[0].terminals.as_slice() else {
        panic!("both panels stay: {:?}", config.workspaces[0].terminals);
    };
    assert_eq!((helper.name.as_str(), helper.kind), ("Helper", PanelKind::Shell));
    assert_eq!((helper.command.as_ref(), helper.args.len()), (None, 0));
    assert_eq!(helper.cwd.as_deref(), Some("/work/tide"));
    assert_eq!(
        (helper.position, helper.size),
        (Some([10.0, 20.0]), Some([640.0, 480.0]))
    );
    assert_eq!(pi.kind, PanelKind::Pi);

    let text: String = rusqlite::Connection::open(store.path())
        .expect("open the store")
        .query_row("SELECT group_concat(data) FROM settings", [], |row| row.get(0))
        .expect("read the store");
    assert!(!text.contains("open_code") && !text.contains("kilo_code"), "{text}");
}
