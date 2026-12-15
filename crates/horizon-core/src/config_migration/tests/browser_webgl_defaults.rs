use super::*;

#[test]
fn v18_old_default_system_access_migrates_on_once_and_v19_false_stays() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("v18-system-access.yaml");
    let mut v18 = Config {
        version: 18,
        ..Config::default()
    };
    v18.browser.firefox_system_access = false;
    Config::save(&path, &v18).expect("save v18 store");

    let loaded = Config::load(Some(&path)).expect("load and migrate store");
    assert_eq!(loaded.version, CURRENT_CONFIG_VERSION);
    assert!(loaded.browser.firefox_system_access);

    let mut v19 = Config {
        version: CURRENT_CONFIG_VERSION,
        ..Config::default()
    };
    v19.browser.firefox_system_access = false;
    Config::save(&path, &v19).expect("save v19 opt-out");
    let reloaded = Config::load(Some(&path)).expect("reload opt-out");
    assert_eq!(reloaded.version, CURRENT_CONFIG_VERSION);
    assert!(!reloaded.browser.firefox_system_access);

    let mut in_memory = reloaded;
    assert!(!migrate_in_memory(&mut in_memory).expect("current version skips migration"));
    assert!(!in_memory.browser.firefox_system_access);
}
