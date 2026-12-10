use super::*;
use crate::config::ConversationPtyWidthMode;
use crate::config_store::ConfigStore;
use crate::panel::PanelView;

#[derive(Clone, Copy, Debug)]
enum StoredSetting {
    Absent,
    FollowPanel,
    Fixed,
}

#[test]
fn v1_through_v17_migration_table_sets_fixed_at_v18_for_absent_follow_panel_and_fixed() {
    let dir = tempfile::tempdir().expect("temp dir");

    for version in 1..CURRENT_CONFIG_VERSION {
        for stored in [StoredSetting::Absent, StoredSetting::FollowPanel, StoredSetting::Fixed] {
            let path = dir.path().join(format!("v{version}-{stored:?}.yaml"));
            let mut base = Config {
                version,
                ..Config::default()
            };
            base.features.conversation_view = version >= 17 && matches!(stored, StoredSetting::FollowPanel);
            base.features.sidebar_accordion = true;
            base.features
                .conversation_views
                .insert(PanelKind::Claude, PanelView::Terminal);
            Config::save(&path, &base).expect("save baseline store");

            {
                let conn = rusqlite::Connection::open(ConfigStore::resolve(&path).path()).expect("open sqlite store");
                let features_json = match stored {
                    StoredSetting::Absent => {
                        if version == 17 {
                            r#"{"sidebar_accordion":true,"conversation_view":false,"conversation_views":{"claude":"terminal"}}"#
                        } else {
                            r#"{"sidebar_accordion":true,"conversation_views":{"claude":"terminal"}}"#
                        }
                    }
                    StoredSetting::FollowPanel => {
                        if version == 17 {
                            r#"{"sidebar_accordion":true,"conversation_view":false,"conversation_pty_width":"follow_panel","conversation_views":{"claude":"terminal"}}"#
                        } else {
                            r#"{"sidebar_accordion":true,"conversation_pty_width":"follow_panel","conversation_views":{"claude":"terminal"}}"#
                        }
                    }
                    StoredSetting::Fixed => {
                        if version == 17 {
                            r#"{"sidebar_accordion":true,"conversation_view":false,"conversation_pty_width":"fixed","conversation_views":{"claude":"terminal"}}"#
                        } else {
                            r#"{"sidebar_accordion":true,"conversation_pty_width":"fixed","conversation_views":{"claude":"terminal"}}"#
                        }
                    }
                };
                conn.execute(
                    "UPDATE settings SET data = ?1 WHERE section = 'features'",
                    rusqlite::params![features_json],
                )
                .expect("write features row");
            }

            let upgraded = Config::load(Some(&path)).expect("load and migrate store");
            assert_eq!(
                upgraded.version, CURRENT_CONFIG_VERSION,
                "version={version} stored={stored:?} must migrate to {CURRENT_CONFIG_VERSION}"
            );
            assert_eq!(
                upgraded.features.conversation_pty_width,
                ConversationPtyWidthMode::Fixed,
                "version={version} stored={stored:?} must migrate to fixed"
            );
            assert!(
                upgraded.features.sidebar_accordion,
                "sibling features must stay untouched (version={version} stored={stored:?})"
            );
            assert_eq!(
                upgraded.features.conversation_views.get(&PanelKind::Claude).copied(),
                Some(PanelView::Terminal),
                "conversation_views must stay untouched (version={version} stored={stored:?})"
            );
            if version == 17 {
                assert!(
                    !upgraded.features.conversation_view,
                    "v17 -> v18 must preserve explicit conversation_view=false saved at v17 (stored={stored:?})"
                );
            } else {
                assert!(
                    upgraded.features.conversation_view,
                    "v{version} < 17 still runs v16 -> v17 conversation_view migration (stored={stored:?})"
                );
            }

            let persisted = ConfigStore::resolve(&path)
                .load()
                .expect("open migrated store")
                .expect("persisted store");
            assert_eq!(persisted.config.version, CURRENT_CONFIG_VERSION);
            assert_eq!(
                persisted.config.features.conversation_pty_width,
                ConversationPtyWidthMode::Fixed
            );

            // Rerun is idempotent and performs no second migration.
            let mut in_memory = persisted.config;
            assert!(
                !migrate_in_memory(&mut in_memory).expect("idempotent rerun"),
                "migrated v18 store must not migrate again (from version={version} stored={stored:?})"
            );
            let reloaded = Config::load(Some(&path)).expect("reload migrated store");
            assert_eq!(reloaded.version, CURRENT_CONFIG_VERSION);
            assert_eq!(
                reloaded.features.conversation_pty_width,
                ConversationPtyWidthMode::Fixed
            );
        }
    }
}

#[test]
fn v17_without_features_section_migrates_to_fixed_at_v18() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("missing-features.yaml");
    let v17 = Config {
        version: 17,
        ..Config::default()
    };
    Config::save(&path, &v17).expect("save v17 store");
    {
        let conn = rusqlite::Connection::open(ConfigStore::resolve(&path).path()).expect("open sqlite store");
        conn.execute("DELETE FROM settings WHERE section = 'features'", [])
            .expect("delete features row");
    }

    let loaded = Config::load(Some(&path)).expect("load store without features");
    assert_eq!(loaded.version, CURRENT_CONFIG_VERSION);
    assert_eq!(loaded.features.conversation_pty_width, ConversationPtyWidthMode::Fixed);
}

#[test]
fn v18_explicit_follow_panel_stays_and_rerun_is_idempotent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("v18-follow-panel.yaml");

    let mut v18 = Config::default();
    assert_eq!(v18.version, 18);
    assert_eq!(v18.version, CURRENT_CONFIG_VERSION);
    v18.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
    Config::save(&path, &v18).expect("save v18 follow_panel store");

    let mut in_memory = v18.clone();
    assert!(
        !migrate_in_memory(&mut in_memory).expect("v18 skips migration"),
        "v18 store must skip migration"
    );
    assert_eq!(
        in_memory.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    let first_reload = Config::load(Some(&path)).expect("first reload");
    assert_eq!(first_reload.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        first_reload.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel,
        "explicit follow_panel saved at v18 must stay follow_panel"
    );

    let second_reload = Config::load(Some(&path)).expect("second reload");
    assert_eq!(second_reload.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        second_reload.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel,
        "repeated loads must stay idempotent and never flip v18 follow_panel"
    );
}

#[test]
fn newer_version_store_is_not_touched() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("future.yaml");
    let future_version = CURRENT_CONFIG_VERSION + 1;

    let mut future = Config {
        version: future_version,
        ..Config::default()
    };
    future.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
    Config::save(&path, &future).expect("save future store");
    let store_path = ConfigStore::resolve(&path).path().to_path_buf();
    let bytes_before = std::fs::read(&store_path).expect("read future sqlite bytes");

    let mut in_memory = future.clone();
    assert!(
        !migrate_in_memory(&mut in_memory).expect("newer store skips migration"),
        "version > CURRENT_CONFIG_VERSION must not migrate"
    );
    assert_eq!(in_memory.version, future_version);
    assert_eq!(
        in_memory.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    let loaded = Config::load(Some(&path)).expect("load future store");
    assert_eq!(loaded.version, future_version);
    assert_eq!(
        loaded.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );
    let bytes_after = std::fs::read(&store_path).expect("reread future sqlite bytes");
    assert_eq!(
        bytes_after, bytes_before,
        "loading a store written by a newer version must not rewrite it"
    );
}

#[test]
fn yaml_import_export_and_save_text_follow_v17_to_v18_version_rule() {
    let dir = tempfile::tempdir().expect("temp dir");

    // 1. Importing a v17 YAML copy with follow_panel migrates once to v18 fixed.
    let v17_import_path = dir.path().join("import-v17.yaml");
    std::fs::write(
        &v17_import_path,
        "version: 17\nfeatures:\n  conversation_view: true\n  conversation_pty_width: follow_panel\n",
    )
    .expect("write v17 yaml");
    let imported_v17 = Config::load(Some(&v17_import_path)).expect("import v17 yaml");
    assert_eq!(imported_v17.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        imported_v17.features.conversation_pty_width,
        ConversationPtyWidthMode::Fixed
    );

    // 2. Importing a v18 YAML copy with follow_panel keeps follow_panel.
    let v18_import_path = dir.path().join("import-v18.yaml");
    std::fs::write(
        &v18_import_path,
        format!(
            "version: {CURRENT_CONFIG_VERSION}\nfeatures:\n  conversation_view: true\n  conversation_pty_width: follow_panel\n"
        ),
    )
    .expect("write v18 yaml");
    let imported_v18 = Config::load(Some(&v18_import_path)).expect("import v18 yaml");
    assert_eq!(imported_v18.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        imported_v18.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    // 3. Exporting a v17 store with follow_panel runs migration in memory and writes v18 fixed.
    let v17_store_path = dir.path().join("export-v17.yaml");
    let mut v17_store = Config {
        version: 17,
        ..Config::default()
    };
    v17_store.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
    Config::save(&v17_store_path, &v17_store).expect("save v17 store");
    let v17_export_dest = dir.path().join("exported-v17.yaml");
    Config::export(&v17_store_path, &v17_export_dest).expect("export v17 store");
    let exported_v17 =
        Config::from_yaml(&std::fs::read_to_string(&v17_export_dest).expect("read export")).expect("parse v17 export");
    assert_eq!(exported_v17.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        exported_v17.features.conversation_pty_width,
        ConversationPtyWidthMode::Fixed
    );

    // 4. Exporting a v18 store with explicit follow_panel keeps v18 follow_panel.
    let v18_export_dest = dir.path().join("exported-v18.yaml");
    Config::export(&v18_import_path, &v18_export_dest).expect("export v18 store");
    let exported_v18 =
        Config::from_yaml(&std::fs::read_to_string(&v18_export_dest).expect("read export")).expect("parse v18 export");
    assert_eq!(exported_v18.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        exported_v18.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    // 5. save_text at v18 with explicit follow_panel persists follow_panel.
    let save_text_path = dir.path().join("save-text.yaml");
    Config::save_text(
        &save_text_path,
        &format!("version: {CURRENT_CONFIG_VERSION}\nfeatures:\n  conversation_pty_width: follow_panel\n"),
    )
    .expect("save_text v18 follow_panel");
    let reloaded_text = Config::load(Some(&save_text_path)).expect("reload save_text store");
    assert_eq!(reloaded_text.version, CURRENT_CONFIG_VERSION);
    assert_eq!(
        reloaded_text.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );
}
