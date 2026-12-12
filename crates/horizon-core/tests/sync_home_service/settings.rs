#[path = "settings/isolation.rs"]
mod isolation;

use super::{
    DeviceRole, Path, SyncHomeService, SyncNodeCatalog, SyncSubscriber, SyncSubscriberAuth, fast_home_config, ms,
    simulated_tailnet_ip, start_away_subscriber, wait_until,
};
use horizon_core::sync::home_settings::{
    HomeSettingsEdit as Edit, HomeSettingsError as Error, HomeSettingsSnapshot as Snapshot,
};
use horizon_core::{
    Config,
    config_store::ConfigStore,
    named_secrets::{NamedSecretVault, SecretName},
};
use std::path::PathBuf;
use zeroize::Zeroizing;

struct Home {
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
        wait_until("settings reply", || {
            if let Some(job) = self.service.take_settings_call() {
                let reply = job.execute(&mut self.config, &self.path, &self.vault);
                job.finish(reply);
            }
            result = pending.poll();
            result.is_some()
        });
        result.expect("reply")
    }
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
    assert!(away.shutdown(ms(1500)));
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
    assert!(limited.shutdown(ms(1500)));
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
    home.service.stop(ms(1500));
    wait_until("offline", || sub.home_settings_session(&url) == Err(Error::Offline));
    assert!(matches!(
        sub.request_home_settings(session, Some(&saved), Edit::Agents(agents)),
        Err(Error::Offline)
    ));
    assert!(sub.shutdown(ms(1500)));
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
    assert!(sub.shutdown(ms(1500)));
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
    assert!(sub.shutdown(ms(1500)));
}
