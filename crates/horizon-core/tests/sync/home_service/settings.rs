#[path = "settings/isolation.rs"]
mod isolation;
#[path = "settings/remember.rs"]
mod remember;

use super::{
    DeviceRole, Path, SyncHomeService, SyncNodeCatalog, SyncSubscriber, SyncSubscriberAuth, fast_home_config,
    simulated_tailnet_ip, start_away_subscriber, wait_until,
};
use horizon_core::sync::home_settings::{
    HomeSettingsEdit as Edit, HomeSettingsError as Error, HomeSettingsSnapshot as Snapshot,
};
use horizon_core::{
    Config,
    config_store::ConfigStore,
    mobile_build::testing::desk::Desk,
    named_secrets::{NamedSecretVault, SecretName},
};
use std::{path::PathBuf, time::Duration};
use zeroize::Zeroizing;

use horizon_core::remote_browser_credential::{
    CredentialWorkbench, FakeCredentialStore,
    test_access::{TEST_PROFILE, TestAccount, TestScope},
};
use horizon_core::sync::home_settings::{HomeTestNames, TestSource};

/// A stop also closes the SQLite cache, which can wait for a slow disk. The limit only separates a
/// worker that stops from one that does not.
const STOP_LIMIT: Duration = Duration::from_secs(10);

struct Home {
    desk: Desk,
    board: horizon_core::Board,
    credentials: CredentialWorkbench,
    service: SyncHomeService,
    config: Config,
    path: PathBuf,
    vault: NamedSecretVault,
}

impl Home {
    fn new(root: &Path) -> Self {
        let service = SyncHomeService::start(fast_home_config(root, 0, vec![simulated_tailnet_ip()])).expect("home");
        service.set_catalog(SyncNodeCatalog::default());
        wait_until("home online", || service.is_online());
        let path = root.join("config.yaml");
        let config = Config::default();
        ConfigStore::resolve(&path)
            .save(&config, None)
            .expect("initial settings");
        Self {
            service,
            config,
            path,
            vault: NamedSecretVault::from_path(root.join("secrets/secrets.sqlite")),
            credentials: CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new())))),
            desk: Desk::default(),
            board: horizon_core::Board::new(),
        }
    }

    fn pair(&self, cache: &Path, role: DeviceRole) -> SyncSubscriber {
        let code = self.service.create_code(role).expect("code");
        let sub = start_away_subscriber(
            &self.service.loopback_ws_url(),
            SyncSubscriberAuth::pairing_code(code.code()),
            cache,
            "away",
            "Away",
            role,
        );
        wait_until("paired", || sub.granted_role() == Some(role));
        sub
    }

    fn session(&self, sub: &SyncSubscriber) -> u64 {
        let url = self.service.loopback_ws_url();
        wait_until("home settings negotiated", || sub.home_settings_session(&url).is_ok());
        sub.home_settings_session(&url).expect("session")
    }

    fn request(&mut self, sub: &SyncSubscriber, snapshot: Option<&Snapshot>, edit: Edit) -> Result<Snapshot, Error> {
        let id = self.session(sub);
        let pending = sub.request_home_settings(id, snapshot, edit)?;
        assert!(matches!(
            sub.request_home_settings(id, None, Edit::Inspect),
            Err(Error::Busy)
        ));
        let mut result = None;
        let mut checking = None;
        wait_until("settings reply", || {
            if let Some(job) = self.service.take_settings_call() {
                let job = job.with_test_connections(&self.credentials, &self.config);
                let reply = job.execute(&mut self.config, &self.path, &self.vault);
                if job.is_app_view() {
                    job.finish_app_view(reply, &self.config, &self.credentials, &mut self.desk, &self.board);
                } else if job.is_test_check() {
                    checking = job.begin_test_check(reply, &self.config, &self.credentials);
                } else if let Some(approved) =
                    job.finish_with_test_connections(reply, &mut self.credentials, &self.config)
                {
                    let saved = approved.execute(&mut self.config, &self.path, &self.vault);
                    assert!(
                        approved
                            .finish_with_test_connections(saved, &mut self.credentials, &self.config)
                            .is_none()
                    );
                }
            }
            if let Some(check) = checking.take() {
                checking = check.poll(&self.config, &self.credentials);
            }
            result = pending.poll();
            result.is_some()
        });
        result.expect("reply")
    }

    /// Sends an edit that the client refuses itself. The test takes no call from the home, so only the
    /// client can answer. It can do so before a second request starts, which is then not `Busy`.
    fn refused_by_client(&self, sub: &SyncSubscriber, snapshot: &Snapshot, edit: Edit) -> Error {
        let pending = sub
            .request_home_settings(self.session(sub), Some(snapshot), edit)
            .expect("no other request");
        let mut result = None;
        wait_until("refusal", || {
            result = pending.poll();
            result.is_some()
        });
        result.expect("reply").expect_err("a refused edit")
    }
}

#[test]
fn sync_home_settings_app_decision_requires_a_real_ticket_and_a_current_direct_session() {
    use horizon_core::mobile_build::testing::desk::Decision;
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let snapshot = home.request(&away, None, Edit::Inspect).expect("inspect");
    assert!(snapshot.tests.expect("extension").can_review);
    assert!(snapshot.app_review.is_empty());
    let action = || Edit::AppDecision {
        ticket: "1".repeat(32),
        decision: Decision::Allow,
    };
    assert_eq!(
        away.request_home_settings(home.session(&away) + 1, Some(&snapshot), action())
            .err(),
        Some(Error::Changed)
    );
    assert_eq!(home.request(&away, Some(&snapshot), action()), Err(Error::Stale));
    let mut legacy = snapshot;
    legacy.tests.as_mut().expect("extension").can_review = false;
    assert_eq!(
        away.request_home_settings(home.session(&away), Some(&legacy), action())
            .err(),
        Some(Error::Unsupported)
    );
    assert!(!home.desk.working());
    assert!(away.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_gets_both_plan_rows_only_by_explicit_request() {
    use horizon_core::browser::remote_usage::testing::{Access, Product};

    if std::env::var_os("BROWSERSTACK_USERNAME").is_some() || std::env::var_os("BROWSERSTACK_ACCESS_KEY").is_some() {
        eprintln!("This fixture requires a clean environment.");
        return;
    }
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let initial = home.request(&away, None, Edit::Inspect).expect("snapshot");
    assert!(initial.test_results.is_empty());
    let mut old = initial.clone();
    old.tests.as_mut().expect("version").can_check = false;
    assert_eq!(
        away.request_home_settings(home.session(&away), Some(&old), Edit::CheckTests)
            .err(),
        Some(Error::Unsupported)
    );
    let checked = home.request(&away, Some(&initial), Edit::CheckTests).expect("check");
    assert_eq!(checked.revision, initial.revision);
    let rows = horizon_core::sync::home_settings::test_results(&checked).collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].product, Product::Automate);
    assert_eq!(rows[1].product, Product::AppAutomate);
    assert!(
        rows.iter()
            .all(|row| row.access == Access::NotConnected && row.capacity.is_none())
    );
    assert!(
        home.request(&away, None, Edit::Inspect)
            .expect("refresh")
            .test_results
            .is_empty()
    );
    home.credentials.clear_session();
    assert_eq!(home.request(&away, Some(&checked), Edit::CheckTests), Err(Error::Stale));
    assert!(away.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_test_grants_never_return_values_and_expire_with_the_workbench() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let empty = home.request(&away, None, Edit::Inspect).expect("inspect");
    let account = || {
        TestAccount::new(
            Zeroizing::new(b"demo-user".to_vec()),
            Zeroizing::new(b"demo-key".to_vec()),
        )
        .expect("pair")
    };
    let grant = || Edit::Tests {
        scope: TestScope::Both,
        source: TestSource::Pair(account()),
    };
    let mut legacy = empty.clone();
    legacy.tests = None;
    assert_eq!(
        away.request_home_settings(home.session(&away), Some(&legacy), grant())
            .err(),
        Some(Error::Unsupported)
    );
    let connected = home.request(&away, Some(&empty), grant()).expect("permitted");
    let tests = connected.tests.expect("capability");
    assert!(tests.apps && tests.websites && tests.web_configured);
    assert!(!format!("{connected:?}").contains("demo-"));
    assert!(home.config.secrets.names.is_empty());
    assert!(home.config.browser.remote.providers.contains_key(TEST_PROFILE));
    assert!(
        !serde_json::to_string(&home.config.browser.remote)
            .expect("profile")
            .contains("demo-")
    );
    assert_eq!(home.request(&away, Some(&empty), grant()), Err(Error::Stale));
    let disconnect = Edit::Tests {
        scope: TestScope::Websites,
        source: TestSource::Disconnect,
    };
    let reply = home.request(&away, Some(&connected), disconnect).expect("withdraw");
    let tests = reply.tests.expect("capability");
    assert!(tests.apps && !tests.websites);
    assert_eq!(home.credentials.session_value_count(), 2);
    home.credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
    let after = home
        .request(&away, None, Edit::Inspect)
        .expect("fresh")
        .tests
        .expect("capability");
    assert!(after.web_configured && !after.websites && !after.apps);
    assert!(away.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_only_the_two_approved_home_names_can_supply_a_test_account() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut away = home.pair(&dir.path().join("away.sqlite"), DeviceRole::Full);
    let mut snapshot = home.request(&away, None, Edit::Inspect).expect("inspect");
    for (name, value) in [
        ("QA_BROWSERSTACK_USERNAME", "test-user"),
        ("QA_BROWSERSTACK_ACCESS_KEY", "test-key"),
    ] {
        let add = Edit::Store {
            name: SecretName::parse(name).expect("name"),
            replace: false,
            value: Zeroizing::new(value.as_bytes().to_vec()),
        };
        snapshot = home.request(&away, Some(&snapshot), add).expect("stored");
    }
    let edit = |name: &str| Edit::Tests {
        scope: TestScope::Apps,
        source: TestSource::Home(HomeTestNames {
            username: "QA_BROWSERSTACK_USERNAME".into(),
            access_key: name.into(),
        }),
    };
    assert_eq!(
        home.refused_by_client(&away, &snapshot, edit("OTHER_ACCESS_KEY")),
        Error::Invalid
    );
    let key = SecretName::parse("QA_BROWSERSTACK_ACCESS_KEY").expect("key");
    home.vault.put(&key, b"rotated").expect("rotate");
    assert_eq!(
        home.request(&away, Some(&snapshot), edit("QA_BROWSERSTACK_ACCESS_KEY")),
        Err(Error::Stale)
    );
    assert_eq!(home.credentials.session_value_count(), 0);
    let current = home.request(&away, None, Edit::Inspect).expect("current");
    let saved = home
        .request(&away, Some(&current), edit("QA_BROWSERSTACK_ACCESS_KEY"))
        .expect("connected");
    assert!(home.config.browser.remote.providers.is_empty());
    assert_eq!(home.credentials.session_value_count(), 2);
    assert!(saved.tests.expect("tests").apps);
    assert!(!format!("{saved:?}").contains("rotated"));
    assert!(away.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_scope_isolated_secrets_and_stale_edits() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let cache = dir.path().join("away.sqlite");
    let mut away = home.pair(&cache, DeviceRole::Full);
    let local = NamedSecretVault::from_path(dir.path().join("away/secrets.sqlite"));
    let key = SecretName::parse("DEMO_TOKEN").expect("name");
    local.put(&key, b"synthetic-local").expect("local");
    let empty = home.request(&away, None, Edit::Inspect).expect("snapshot");
    assert_eq!(empty.secrets, []);
    let store = |replace, value: &[u8]| Edit::Store {
        name: key.clone(),
        replace,
        value: Zeroizing::new(value.to_vec()),
    };
    let added = home
        .request(&away, Some(&empty), store(false, b"synthetic-remote"))
        .expect("add");
    assert_eq!(added.secrets.len(), 1);
    assert_eq!(added.secrets[0].name, "DEMO_TOKEN");
    assert!(added.secrets[0].present);
    assert!(!format!("{added:?}").contains("synthetic-remote"));
    assert!(
        home.vault
            .value(&key)
            .expect("lookup")
            .is_some_and(|v| v.as_slice() == b"synthetic-remote")
    );
    let settings = ConfigStore::resolve(&home.path);
    let loaded = settings.load().expect("load").expect("persisted");
    assert_eq!(loaded.config.secrets.names, ["DEMO_TOKEN"]);
    assert_eq!(
        home.request(&away, Some(&added), store(false, b"duplicate")),
        Err(Error::Stale)
    );
    let replaced = home
        .request(&away, Some(&added), store(true, b"synthetic-updated"))
        .expect("replace");
    assert!(
        home.vault
            .value(&key)
            .expect("lookup")
            .is_some_and(|v| v.as_slice() == b"synthetic-updated")
    );
    assert_ne!(replaced.revision, added.revision);
    assert_eq!(
        home.request(&away, Some(&added), Edit::Remove(key.clone())),
        Err(Error::Stale)
    );
    let removed = home
        .request(&away, Some(&replaced), Edit::Remove(key.clone()))
        .expect("remove");
    assert_eq!(removed.secrets, []);
    assert!(!home.vault.contains(&key).expect("gone"));
    assert!(
        local
            .value(&key)
            .expect("local")
            .is_some_and(|v| v.as_slice() == b"synthetic-local")
    );
    assert!(away.shutdown(STOP_LIMIT));
    for path in [settings.path(), &cache] {
        let bytes = std::fs::read(path).expect("read database");
        assert!(!bytes.windows(10).any(|w| w == b"synthetic-"));
    }
}

#[test]
fn sync_home_settings_refuses_wrong_target_or_role_and_preserves_local_changes() {
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let url = home.service.loopback_ws_url();
    let mut limited = home.pair(&dir.path().join("view.sqlite"), DeviceRole::ViewAndApprove);
    assert_eq!(limited.home_settings_session(&url), Err(Error::Denied));
    assert!(matches!(
        limited.request_home_settings(0, None, Edit::Inspect),
        Err(Error::Denied)
    ));
    let restricted = Edit::Tests {
        scope: TestScope::Apps,
        source: TestSource::Disconnect,
    };
    assert!(matches!(
        limited.request_home_settings(0, None, restricted),
        Err(Error::Denied)
    ));
    let decision = Edit::AppDecision {
        ticket: "1".repeat(32),
        decision: horizon_core::mobile_build::testing::desk::Decision::Allow,
    };
    assert!(matches!(
        limited.request_home_settings(0, None, decision),
        Err(Error::Denied)
    ));
    assert!(limited.shutdown(STOP_LIMIT));
    home.service.revoke("away").expect("revoke");
    let mut sub = home.pair(&dir.path().join("full.sqlite"), DeviceRole::Full);
    let session = home.session(&sub);
    assert_eq!(sub.home_settings_session("ws://elsewhere/sync"), Err(Error::Changed));
    assert!(matches!(
        sub.request_home_settings(session + 1, None, Edit::Inspect),
        Err(Error::Changed)
    ));
    let initial = home.request(&sub, None, Edit::Inspect).expect("snapshot");
    let mut agents = initial.agents.expect("agents");
    agents.keep_running = !agents.keep_running;
    let next = home
        .request(&sub, Some(&initial), Edit::Agents(agents))
        .expect("agents stored");
    assert_eq!(next.agents, Some(agents));
    let mut stream = next.streaming.expect("video");
    stream.max_fps = 17;
    stream.jpeg_only = true;
    let saved = home
        .request(&sub, Some(&next), Edit::Streaming(stream))
        .expect("stream stored");
    let settings = ConfigStore::resolve(&home.path);
    let mut concurrent = settings.load().expect("load").expect("persisted").config;
    assert_eq!(concurrent.features.keep_agents_through_restart, agents.keep_running);
    assert_eq!(concurrent.sync.device_mirror.max_fps, 17);
    concurrent.features.sidebar_accordion = !concurrent.features.sidebar_accordion;
    settings.save(&concurrent, None).expect("concurrent change");
    assert_eq!(
        home.request(&sub, Some(&saved), Edit::Agents(agents)),
        Err(Error::Stale)
    );
    assert_eq!(settings.load().expect("load").expect("persisted").config, concurrent);
    home.service.stop(STOP_LIMIT);
    wait_until("offline", || sub.home_settings_session(&url) == Err(Error::Offline));
    assert!(matches!(
        sub.request_home_settings(session, Some(&saved), Edit::Agents(agents)),
        Err(Error::Offline)
    ));
    assert!(sub.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_revoke_aborts_a_request_before_the_worker_starts() {
    use horizon_core::sync::home_settings::HomeSettingsOutcome;
    let dir = tempfile::tempdir().expect("private state");
    let mut home = Home::new(&dir.path().join("home"));
    let mut sub = home.pair(&dir.path().join("cache.sqlite"), DeviceRole::Full);
    let initial = home.request(&sub, None, Edit::Inspect).expect("snapshot");
    let mut agents = initial.agents.expect("agents");
    agents.keep_running = !agents.keep_running;
    let pending = sub
        .request_home_settings(home.session(&sub), Some(&initial), Edit::Agents(agents))
        .expect("write");
    let mut queued = None;
    wait_until("queued", || {
        queued = home.service.take_settings_call();
        queued.is_some()
    });
    let job = queued.expect("deferred job");
    assert!(home.service.revoke("away").expect("revoke"));
    wait_until("session closed", || {
        pending.poll().is_some_and(|result| result.is_err())
    });
    assert_eq!(
        job.execute(&mut home.config, &home.path, &home.vault),
        Err(HomeSettingsOutcome::Busy)
    );
    assert_ne!(home.config.features.keep_agents_through_restart, agents.keep_running);
    assert!(sub.shutdown(STOP_LIMIT));
}

#[test]
fn sync_home_settings_standalone_hub_does_not_accept_settings_calls() {
    use horizon_hub::{HubConfig, start_hub, unix_now_ms};
    let dir = tempfile::tempdir().expect("private state");
    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("hub.sqlite"),
    ))
    .expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let role = DeviceRole::Full;
    let device = hub
        .with_store(|store| store.issue_device("away", "Away", role, "", unix_now_ms()))
        .expect("pair");
    let mut sub = start_away_subscriber(
        &url,
        SyncSubscriberAuth::bearer(&device.bearer_token),
        &dir.path().join("cache.sqlite"),
        "away",
        "Away",
        role,
    );
    wait_until("standalone hub", || sub.granted_role() == Some(role));
    assert_eq!(sub.home_settings_session(&url), Err(Error::Unsupported));
    assert!(matches!(
        sub.request_home_settings(0, None, Edit::Inspect),
        Err(Error::Unsupported)
    ));
    assert!(sub.shutdown(STOP_LIMIT));
}
