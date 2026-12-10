use super::*;
use crate::config_store::ConfigStore;
use crate::panel::PanelView;

#[test]
fn v16_to_v17_enables_conversation_view_once_and_preserves_conversation_views_map() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");

    let mut v16 = Config {
        version: 16,
        ..Config::default()
    };
    v16.features.conversation_view = false;
    v16.features
        .conversation_views
        .insert(PanelKind::Claude, PanelView::Terminal);
    v16.features
        .conversation_views
        .insert(PanelKind::Codex, PanelView::Conversation);
    Config::save(&path, &v16).expect("save v16 store");

    let upgraded = Config::load(Some(&path)).expect("load and migrate v16 store");
    assert_eq!(upgraded.version, CURRENT_CONFIG_VERSION);
    assert!(
        upgraded.features.conversation_view,
        "v16 store with old default false must migrate to true"
    );
    assert_eq!(
        upgraded.features.conversation_views, v16.features.conversation_views,
        "per-kind conversation_views map must stay untouched"
    );

    let persisted = ConfigStore::resolve(&path)
        .load()
        .expect("open migrated store")
        .expect("persisted store");
    assert_eq!(persisted.config.version, CURRENT_CONFIG_VERSION);
    assert!(persisted.config.features.conversation_view);
    assert_eq!(
        persisted.config.features.conversation_views,
        v16.features.conversation_views
    );

    // Turning the setting off after the migration must persist and stay false across reloads.
    let mut opted_out = upgraded;
    opted_out.features.conversation_view = false;
    Config::save(&path, &opted_out).expect("save explicit v17 false");

    let first_reload = Config::load(Some(&path)).expect("first reload after explicit false");
    assert_eq!(first_reload.version, CURRENT_CONFIG_VERSION);
    assert!(
        !first_reload.features.conversation_view,
        "explicit false saved at v17 must survive reload"
    );
    assert_eq!(
        first_reload.features.conversation_views,
        v16.features.conversation_views
    );

    let second_reload = Config::load(Some(&path)).expect("second reload after explicit false");
    assert_eq!(second_reload.version, CURRENT_CONFIG_VERSION);
    assert!(
        !second_reload.features.conversation_view,
        "migration must run only once and never flip a later explicit false"
    );
}

#[test]
fn v16_to_v17_handles_true_missing_key_and_missing_features_section() {
    let dir = tempfile::tempdir().expect("temp dir");

    // 1. v16 store with conversation_view: true stays true and bumps version.
    let true_path = dir.path().join("true.yaml");
    let mut v16_true = Config {
        version: 16,
        ..Config::default()
    };
    v16_true.features.conversation_view = true;
    Config::save(&true_path, &v16_true).expect("save v16 true store");
    let loaded_true = Config::load(Some(&true_path)).expect("load v16 true store");
    assert_eq!(loaded_true.version, CURRENT_CONFIG_VERSION);
    assert!(loaded_true.features.conversation_view);

    // 2. v16 store whose features row omits conversation_view migrates to true and keeps siblings.
    let missing_key_path = dir.path().join("missing-key.yaml");
    let v16_base = Config {
        version: 16,
        ..Config::default()
    };
    Config::save(&missing_key_path, &v16_base).expect("save v16 base store");
    {
        let conn =
            rusqlite::Connection::open(ConfigStore::resolve(&missing_key_path).path()).expect("open sqlite store");
        conn.execute(
            "UPDATE settings SET data = ?1 WHERE section = 'features'",
            rusqlite::params![r#"{"sidebar_accordion":true}"#],
        )
        .expect("write features row without conversation_view");
    }
    let loaded_missing_key = Config::load(Some(&missing_key_path)).expect("load v16 store without key");
    assert_eq!(loaded_missing_key.version, CURRENT_CONFIG_VERSION);
    assert!(loaded_missing_key.features.conversation_view);
    assert!(loaded_missing_key.features.sidebar_accordion);

    // 3. v16 store without a features section migrates to true.
    let missing_section_path = dir.path().join("missing-section.yaml");
    Config::save(&missing_section_path, &v16_base).expect("save v16 store");
    {
        let conn =
            rusqlite::Connection::open(ConfigStore::resolve(&missing_section_path).path()).expect("open sqlite store");
        conn.execute("DELETE FROM settings WHERE section = 'features'", [])
            .expect("delete features row");
    }
    let loaded_missing_section = Config::load(Some(&missing_section_path)).expect("load v16 store without features");
    assert_eq!(loaded_missing_section.version, CURRENT_CONFIG_VERSION);
    assert!(loaded_missing_section.features.conversation_view);
}

#[test]
fn v17_and_newer_stores_keep_explicit_false_without_migrating() {
    let dir = tempfile::tempdir().expect("temp dir");

    // Store already at CURRENT_CONFIG_VERSION with false stays false.
    let v17_path = dir.path().join("v17.yaml");
    let mut v17 = Config::default();
    assert_eq!(v17.version, CURRENT_CONFIG_VERSION);
    v17.features.conversation_view = false;
    Config::save(&v17_path, &v17).expect("save v17 store");

    let loaded_v17 = Config::load(Some(&v17_path)).expect("load v17 store");
    assert_eq!(loaded_v17.version, CURRENT_CONFIG_VERSION);
    assert!(!loaded_v17.features.conversation_view);

    // A newer version (modeling an older binary reading a newer store under schema version 1)
    // skips migration and preserves the stored version and flag.
    let future_version = CURRENT_CONFIG_VERSION + 1;
    let future_path = dir.path().join("future.yaml");
    let mut future = Config {
        version: future_version,
        ..Config::default()
    };
    future.features.conversation_view = false;
    Config::save(&future_path, &future).expect("save future store");

    let mut in_mem = future.clone();
    assert!(
        !migrate_in_memory(&mut in_mem).expect("newer version skips migration"),
        "version >= CURRENT_CONFIG_VERSION must not run migrations"
    );
    assert_eq!(in_mem.version, future_version);
    assert!(!in_mem.features.conversation_view);

    let loaded_future = Config::load(Some(&future_path)).expect("load future store");
    assert_eq!(loaded_future.version, future_version);
    assert!(!loaded_future.features.conversation_view);
}

#[test]
fn yaml_import_export_and_save_text_follow_v16_to_v17_version_rule() {
    let dir = tempfile::tempdir().expect("temp dir");

    // 1. Importing a v16 YAML copy with conversation_view: false migrates to v17 true.
    let v16_import_path = dir.path().join("import-v16.yaml");
    std::fs::write(&v16_import_path, "version: 16\nfeatures:\n  conversation_view: false\n").expect("write v16 yaml");
    let imported_v16 = Config::load(Some(&v16_import_path)).expect("import v16 yaml");
    assert_eq!(imported_v16.version, CURRENT_CONFIG_VERSION);
    assert!(imported_v16.features.conversation_view);

    // 2. Importing a v17 YAML copy with conversation_view: false keeps false.
    let v17_import_path = dir.path().join("import-v17.yaml");
    std::fs::write(
        &v17_import_path,
        format!("version: {CURRENT_CONFIG_VERSION}\nfeatures:\n  conversation_view: false\n"),
    )
    .expect("write v17 yaml");
    let imported_v17 = Config::load(Some(&v17_import_path)).expect("import v17 yaml");
    assert_eq!(imported_v17.version, CURRENT_CONFIG_VERSION);
    assert!(!imported_v17.features.conversation_view);

    // 3. Exporting a v16 store with false runs migration in memory and writes v17 true.
    let v16_store_path = dir.path().join("export-v16.yaml");
    let mut v16_store = Config {
        version: 16,
        ..Config::default()
    };
    v16_store.features.conversation_view = false;
    Config::save(&v16_store_path, &v16_store).expect("save v16 store");
    let v16_export_dest = dir.path().join("exported-v16.yaml");
    Config::export(&v16_store_path, &v16_export_dest).expect("export v16 store");
    let exported_v16_yaml = std::fs::read_to_string(&v16_export_dest).expect("read v16 export");
    let parsed_v16_export = Config::from_yaml(&exported_v16_yaml).expect("parse v16 export");
    assert_eq!(parsed_v16_export.version, CURRENT_CONFIG_VERSION);
    assert!(parsed_v16_export.features.conversation_view);

    // 4. Exporting a v17 store with explicit false keeps v17 false.
    let v17_export_dest = dir.path().join("exported-v17.yaml");
    Config::export(&v17_import_path, &v17_export_dest).expect("export v17 store");
    let exported_v17_yaml = std::fs::read_to_string(&v17_export_dest).expect("read v17 export");
    let parsed_v17_export = Config::from_yaml(&exported_v17_yaml).expect("parse v17 export");
    assert_eq!(parsed_v17_export.version, CURRENT_CONFIG_VERSION);
    assert!(!parsed_v17_export.features.conversation_view);

    // 5. save_text at v17 with explicit false persists false.
    let save_text_path = dir.path().join("save-text.yaml");
    Config::save_text(
        &save_text_path,
        &format!("version: {CURRENT_CONFIG_VERSION}\nfeatures:\n  conversation_view: false\n"),
    )
    .expect("save_text v17 false");
    let reloaded_text = Config::load(Some(&save_text_path)).expect("reload save_text store");
    assert_eq!(reloaded_text.version, CURRENT_CONFIG_VERSION);
    assert!(!reloaded_text.features.conversation_view);
}
