use super::*;
use horizon_core::named_secrets::{NamedSecretWorkbench, SecretStore};
use std::{sync::Arc, time::Duration};

fn names(prefix: &str) -> HomeTestNames {
    HomeTestNames {
        username: format!("{prefix}_BROWSERSTACK_USERNAME"),
        access_key: format!("{prefix}_BROWSERSTACK_ACCESS_KEY"),
    }
}

fn allow(prefix: &str, scope: TestScope) -> Edit {
    Edit::Tests {
        scope,
        source: TestSource::Remember(names(prefix)),
    }
}

fn withdraw(scope: TestScope) -> Edit {
    Edit::Tests {
        scope,
        source: TestSource::Disconnect,
    }
}

fn put(name: &str, replace: bool) -> Edit {
    Edit::Store {
        name: SecretName::parse(name).expect("account name"),
        replace,
        value: Zeroizing::new(format!("synthetic-{}-{replace}", name.len()).into_bytes()),
    }
}

fn seed(home: &mut Home, away: &SyncSubscriber, prefix: &str) -> Snapshot {
    let mut snapshot = home.request(away, None, Edit::Inspect).expect("inspect");
    let names = names(prefix);
    for name in [names.username, names.access_key] {
        snapshot = home.request(away, Some(&snapshot), put(&name, false)).expect("store");
    }
    snapshot
}

fn database(home: &Home) -> PathBuf {
    home.path.parent().expect("private home").join("secrets/secrets.sqlite")
}

// Use the real startup worker with fresh runtime state. No subscriber, settings
// editor, keychain, plan check or device is involved in restoring the grant.
fn restart(home: &mut Home) -> NamedSecretWorkbench {
    home.config = ConfigStore::resolve(&home.path)
        .load()
        .expect("read")
        .expect("saved")
        .config;
    home.credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
    let vault = Arc::new(NamedSecretVault::from_path(database(home)));
    let mut worker = NamedSecretWorkbench::spawn(vault, &home.config.secrets.secret_names(), None);
    worker.restore_test_access(home.config.sync.effective_node_id());
    assert!(worker.wait_until_idle(Duration::from_secs(5)));
    worker.apply_test_access(&mut home.credentials, &home.config);
    worker
}

#[test]
fn sync_home_settings_remember_rejects_a_changed_generation_before_or_after_live_acceptance() {
    for after_acceptance in [false, true] {
        let dir = tempfile::tempdir().expect("private state");
        let mut home = Home::new(&dir.path().join("home"));
        let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
        let initial = seed(&mut home, &away, "QA");
        let pending = away
            .request_home_settings(home.session(&away), Some(&initial), allow("QA", TestScope::Both))
            .expect("request");
        let mut next = None;
        wait_until("home receives approval", || {
            next = home.service.take_settings_call();
            next.is_some()
        });
        let job = next
            .expect("job")
            .with_test_connections(&home.credentials, &home.config);
        let prepared = job.execute(&mut home.config, &home.path, &home.vault);
        assert!(prepared.is_ok());
        assert!(!home.config.browser.remote.providers.contains_key(TEST_PROFILE));
        if !after_acceptance {
            home.credentials.clear_session();
        }
        let accepted = job.finish_with_test_connections(prepared, &mut home.credentials, &home.config);
        assert_eq!(accepted.is_some(), after_acceptance);
        if let Some(job) = accepted {
            home.credentials.clear_session();
            let saved = job.execute(&mut home.config, &home.path, &home.vault);
            assert!(
                job.finish_with_test_connections(saved, &mut home.credentials, &home.config)
                    .is_none()
            );
        }
        let mut result = None;
        wait_until("stale reply", || {
            result = pending.poll();
            result.is_some()
        });
        assert_eq!(result, Some(Err(Error::Stale)));
        assert!(away.shutdown(STOP_LIMIT));
        assert!(!home.config.browser.remote.providers.contains_key(TEST_PROFILE));
        restart(&mut home);
        assert_eq!(home.credentials.session_value_count(), 0);
        let mut again = home.pair(&dir.path().join("again.sqlite"), DeviceRole::Full);
        let state = home
            .request(&again, None, Edit::Inspect)
            .expect("inspect")
            .tests
            .expect("status");
        assert!(!state.websites && !state.apps && !state.web_remembered && !state.apps_remembered);
        assert!(again.shutdown(STOP_LIMIT));
    }
}

#[test]
fn sync_home_settings_remember_web_and_revoke_with_the_client_closed_between_restarts() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("first.sqlite"), DeviceRole::Full);
    let initial = seed(&mut home, &away, "QA");
    let mut old = initial.clone();
    old.tests.as_mut().expect("extension").can_remember = false;
    assert_eq!(
        away.request_home_settings(home.session(&away), Some(&old), allow("QA", TestScope::Websites))
            .err(),
        Some(Error::Unsupported)
    );
    let once = Edit::Tests {
        scope: TestScope::Apps,
        source: TestSource::Home(names("QA")),
    };
    let temporary = home.request(&away, Some(&initial), once).expect("temporary");
    let saved = home
        .request(&away, Some(&temporary), allow("QA", TestScope::Websites))
        .expect("remember");
    let status = saved.tests.expect("status");
    assert!(status.can_remember && status.websites && status.web_remembered);
    assert!(status.apps && !status.apps_remembered);
    assert_eq!(
        home.request(&away, Some(&temporary), withdraw(TestScope::Both)),
        Err(Error::Stale)
    );
    assert!(away.shutdown(STOP_LIMIT));
    assert!(!format!("{saved:?}").contains("synthetic-"));
    assert!(
        !serde_json::to_string(&home.config)
            .expect("export")
            .contains("synthetic-")
    );
    let store = SecretStore::open_if_present(&database(&home))
        .expect("protected")
        .expect("exists");
    let row = format!("test-access/v1/{}", home.config.sync.effective_node_id());
    let body = store.read(&row).expect("read").expect("binding");
    assert!(!std::str::from_utf8(&body).expect("references").contains("synthetic-"));
    restart(&mut home);
    assert!(home.credentials.test_connections().websites);
    assert!(!home.credentials.test_connections().apps);
    assert_eq!(home.credentials.session_value_count(), 2);
    assert!(!home.desk.working());
    let mut client = home.pair(&dir.path().join("second.sqlite"), DeviceRole::Full);
    let current = home.request(&client, None, Edit::Inspect).expect("inspect");
    assert!(current.tests.expect("status").web_remembered);
    let off = home
        .request(&client, Some(&current), withdraw(TestScope::Websites))
        .expect("disconnect");
    assert!(!off.tests.expect("status").web_remembered);
    assert!(client.shutdown(STOP_LIMIT));
    restart(&mut home);
    assert_eq!(home.credentials.session_value_count(), 0);
    assert!(store.read(&row).expect("read").is_none());
    assert_eq!(home.config.secrets.names.len(), 2);
    for name in home.config.secrets.secret_names() {
        assert!(home.vault.contains(&name).expect("original"));
    }
}

#[test]
fn sync_home_settings_remember_independent_accounts_fail_closed_on_rotation_and_missing_values() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    seed(&mut home, &away, "QA");
    let snapshot = seed(&mut home, &away, "LAB");
    let web = home
        .request(&away, Some(&snapshot), allow("QA", TestScope::Websites))
        .expect("web");
    home.request(&away, Some(&web), allow("LAB", TestScope::Apps))
        .expect("apps");
    let mut worker = restart(&mut home);
    assert_eq!(home.credentials.session_value_count(), 4);
    let key = SecretName::parse(&names("QA").access_key).expect("key");
    worker.store(key, Zeroizing::new(b"rotated".to_vec()));
    worker.sync_names(&home.config.secrets.secret_names());
    assert!(worker.wait_until_idle(Duration::from_secs(5)));
    worker.apply_test_access(&mut home.credentials, &home.config);
    assert!(!home.credentials.test_connections().websites);
    assert!(home.credentials.test_connections().apps);
    restart(&mut home);
    let fresh = home.request(&away, None, Edit::Inspect).expect("inspect");
    let status = fresh.tests.expect("status");
    assert!(status.web_remembered && !status.websites);
    assert!(status.apps_remembered && status.apps);
    let renewed = home
        .request(&away, Some(&fresh), allow("QA", TestScope::Websites))
        .expect("approve replacement");
    let changed = home
        .request(&away, Some(&renewed), put(&names("LAB").username, true))
        .expect("replace");
    let status = changed.tests.expect("status");
    assert!(status.websites && status.apps_remembered && !status.apps);
    let key = SecretName::parse(&names("QA").access_key).expect("key");
    home.vault.remove(&key).expect("missing");
    restart(&mut home);
    assert_eq!(home.credentials.session_value_count(), 0);
    let stale = home.request(&away, None, Edit::Inspect).expect("missing");
    assert!(stale.tests.expect("status").web_remembered);
    assert_eq!(
        home.request(&away, Some(&stale), allow("QA", TestScope::Websites)),
        Err(Error::Stale)
    );
    home.request(&away, Some(&stale), withdraw(TestScope::Both))
        .expect("withdraw unavailable accounts");
    assert!(away.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_temporary_replacement_removes_only_the_selected_saved_product() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let snapshot = seed(&mut home, &away, "QA");
    let both = home
        .request(&away, Some(&snapshot), allow("QA", TestScope::Both))
        .expect("both");
    let once = Edit::Tests {
        scope: TestScope::Websites,
        source: TestSource::Home(names("QA")),
    };
    let now = home.request(&away, Some(&both), once).expect("until restart");
    let status = now.tests.expect("status");
    assert!(status.websites && !status.web_remembered && status.apps_remembered && status.apps);
    restart(&mut home);
    assert!(!home.credentials.test_connections().websites);
    assert!(home.credentials.test_connections().apps);
    let mut other = Home::new(&dir.path().join("other"));
    let mut client = other.pair(&dir.path().join("other.sqlite"), DeviceRole::Full);
    seed(&mut other, &client, "QA");
    restart(&mut other);
    assert_eq!(other.credentials.session_value_count(), 0);
    assert!(client.shutdown(STOP_LIMIT));
    assert!(away.shutdown(STOP_LIMIT));
}

#[cfg(unix)]
#[test]
fn sync_home_settings_remember_refuses_an_unprotected_store_and_a_changed_web_profile() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let snapshot = seed(&mut home, &away, "QA");
    home.request(&away, Some(&snapshot), allow("QA", TestScope::Both))
        .expect("remember");
    fs::set_permissions(database(&home), fs::Permissions::from_mode(0o644)).expect("unsafe file");
    restart(&mut home);
    assert_eq!(home.credentials.session_value_count(), 0);
    assert_eq!(home.request(&away, None, Edit::Inspect), Err(Error::Failed));
    fs::set_permissions(database(&home), fs::Permissions::from_mode(0o600)).expect("repair");
    let unlocked = home
        .request(&away, None, Edit::Inspect)
        .expect("reload")
        .tests
        .expect("status");
    assert!(unlocked.web_remembered && unlocked.apps_remembered);
    assert!(!unlocked.websites && !unlocked.apps);
    let mut replacement = home.config.clone();
    replacement.browser.remote.providers.remove(TEST_PROFILE);
    ConfigStore::resolve(&home.path)
        .save(&replacement, None)
        .expect("remove web profile");
    restart(&mut home);
    let current = home.request(&away, None, Edit::Inspect).expect("repaired");
    let status = current.tests.expect("status");
    assert!(status.web_remembered && !status.websites);
    assert!(status.apps_remembered && status.apps);
    assert!(home.config.browser.remote.providers.is_empty());
    assert!(away.shutdown(STOP_LIMIT));
}
