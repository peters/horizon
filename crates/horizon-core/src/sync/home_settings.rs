//! Narrow, revision-checked edits on the home. Only the settings worker opens either database.
mod app;
pub use app::app_review;
mod check;
pub use check::{HomeTestCheck, test_results};
mod testing;
pub use horizon_sync_protocol::{HOME_TEST_CONNECTIONS_VERSION, HomeTestConnections, HomeTestNames};
pub use testing::TestSource;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;
use std::sync::Arc;

pub use super::subscriber::{HomeSettingsError, HomeSettingsPending};
use crypto_box::{PublicKey, SecretKey, aead::OsRng};
use horizon_hub::HomeSettingsCall;
pub use horizon_sync_protocol::{
    HomeAgentOptions, HomeBrowserRoute, HomeBrowserRoutes, HomeSecretStatus, HomeSettingsOutcome, HomeSettingsSnapshot,
    HomeStreamingOptions, MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS,
};
use horizon_sync_protocol::{
    HomeSecretWrite, HomeSettingsAction as Action, HomeSettingsOutcome as Outcome, HomeSettingsSnapshot as Snapshot,
};
use zeroize::Zeroizing;

use super::DeviceMirrorVideoCodec;
use crate::{
    Config,
    browser::route::{BrowserRoute, BrowserRoutes},
    config_store::ConfigStore,
    named_secrets::{NamedSecretVault, SecretName, check_value},
};

impl From<&BrowserRoutes> for HomeBrowserRoutes {
    fn from(settings: &BrowserRoutes) -> Self {
        Self {
            routes: settings
                .0
                .iter()
                .map(|route| HomeBrowserRoute {
                    name: route.name.clone(),
                    proxy: route.proxy.clone(),
                })
                .collect(),
            default_route: Some(settings.default_name().to_owned()),
        }
    }
}

impl BrowserRoutes {
    /// Convert a validated snapshot for the editor. The home checks the
    /// selection again against the new list before it saves an edit.
    #[must_use]
    pub fn from_home(routes: &HomeBrowserRoutes) -> Self {
        Self(
            routes
                .routes
                .iter()
                .map(|route| BrowserRoute {
                    name: route.name.clone(),
                    proxy: route.proxy.clone(),
                    is_default: routes.default_route.as_deref() == Some(route.name.as_str()),
                })
                .collect(),
        )
    }

    /// Compare a draft without copying the proxies on every frame.
    #[must_use]
    pub fn matches_home(&self, saved: &HomeBrowserRoutes) -> bool {
        saved.default_route.as_deref().unwrap_or(crate::browser::route::DIRECT) == self.default_name()
            && self.0.len() == saved.routes.len()
            && self
                .0
                .iter()
                .zip(&saved.routes)
                .all(|(a, b)| a.name == b.name && a.proxy == b.proxy)
    }
}

/// Unsent edits stay in RAM. The subscriber seals a value before it enters the wire codec.
pub enum HomeSettingsEdit {
    AppDecision {
        ticket: String,
        decision: crate::mobile_build::testing::desk::Decision,
    },
    CheckTests,
    Tests {
        scope: crate::remote_browser_credential::test_access::TestScope,
        source: TestSource,
    },
    Inspect,
    Agents(HomeAgentOptions),
    BrowserRoutes(HomeBrowserRoutes),
    Streaming(HomeStreamingOptions),
    Store {
        name: SecretName,
        replace: bool,
        value: Zeroizing<Vec<u8>>,
    },
    Remove(SecretName),
}

impl HomeSettingsEdit {
    pub(super) fn seal(self, revision: u64, key: &[u8]) -> Result<Action, Outcome> {
        Ok(match self {
            Self::Inspect => Action::Inspect(true),
            Self::CheckTests => Action::CheckTests(true),
            Self::AppDecision { ticket, decision } => app::action(ticket, decision),
            Self::Tests { scope, source } => return source.seal(scope, revision, key),
            Self::Agents(a) => Action::Agents(a),
            Self::BrowserRoutes(routes) => Action::BrowserRoutes(routes),
            Self::Streaming(s) => Action::Streaming(s),
            Self::Remove(name) => Action::Remove(name.to_string()),
            Self::Store { name, replace, value } => {
                check_value(&name, &value).map_err(|_| Outcome::Invalid)?;
                let recipient = PublicKey::from_slice(key).map_err(|_| Outcome::Invalid)?;
                let mut plaintext = Zeroizing::new(binding(revision, replace, &name));
                plaintext.extend_from_slice(&value);
                let sealed_value = recipient.seal(&mut OsRng, &plaintext).map_err(|_| Outcome::Failed)?;
                Action::Store(HomeSecretWrite {
                    name: name.to_string(),
                    replace,
                    sealed_value,
                })
            }
        })
    }
}

fn binding(revision: u64, replace: bool, name: &SecretName) -> Vec<u8> {
    let mut prefix = revision.to_le_bytes().to_vec();
    prefix.push(u8::from(replace));
    prefix.extend_from_slice(name.as_str().as_bytes());
    prefix.push(0);
    prefix
}

/// Carry an earlier home write into a later local edit based on the old config.
/// Only the home-editable fields can change. A later explicit change to the same
/// field wins. The local name editor stays closed until adoption.
pub fn merge_home_settings(before: &Config, saved: &Config, local: &mut Config) {
    fn carry<T: Clone + PartialEq>(old: &T, new: &T, current: &mut T) {
        if old != new && current == old {
            current.clone_from(new);
        }
    }

    let (a, b, target) = (&before.features, &saved.features, &mut local.features);
    carry(
        &a.keep_agents_through_restart,
        &b.keep_agents_through_restart,
        &mut target.keep_agents_through_restart,
    );
    carry(
        &a.restart_updated_agents,
        &b.restart_updated_agents,
        &mut target.restart_updated_agents,
    );
    carry(
        &a.watch_machine_sessions,
        &b.watch_machine_sessions,
        &mut target.watch_machine_sessions,
    );
    let (a, b, target) = (
        &before.sync.device_mirror,
        &saved.sync.device_mirror,
        &mut local.sync.device_mirror,
    );
    carry(&a.video_codec, &b.video_codec, &mut target.video_codec);
    carry(&a.max_fps, &b.max_fps, &mut target.max_fps);
    carry(&before.secrets.names, &saved.secrets.names, &mut local.secrets.names);
    carry(
        &before.browser.remote.providers,
        &saved.browser.remote.providers,
        &mut local.browser.remote.providers,
    );
    carry(&before.browser_routes, &saved.browser_routes, &mut local.browser_routes);
}

pub struct HomeSettingsJob {
    tests: Option<Box<testing::HostTests>>,
    call: HomeSettingsCall,
    key: Arc<SecretKey>,
}

impl HomeSettingsJob {
    pub(super) const fn new(call: HomeSettingsCall, key: Arc<SecretKey>) -> Self {
        Self { call, key, tests: None }
    }

    #[must_use]
    pub fn is_write(&self) -> bool {
        !matches!(
            self.call.request().action,
            Some(Action::Inspect(_) | Action::CheckTests(_) | Action::AppDecision(_))
        )
    }

    pub fn finish(self, result: Result<Snapshot, Outcome>) {
        self.call.finish(result);
    }

    /// Run on the settings worker. The caller adopts the updated config before it acknowledges success.
    ///
    /// # Errors
    /// Refuses expired, stale or invalid edits. No storage error text crosses the connection.
    pub fn execute(&self, config: &mut Config, path: &Path, vault: &NamedSecretVault) -> Result<Snapshot, Outcome> {
        let req = self.call.request();
        if !self.call.active() {
            return Err(Outcome::Busy);
        }
        let store = ConfigStore::resolve(path);
        let current = |config: &Config| snapshot(config, vault, &self.key, self.tests.as_deref());
        if store
            .load()
            .map_err(|_| Outcome::Failed)?
            .is_some_and(|s| s.config != *config)
        {
            return Err(Outcome::Stale);
        }
        if !self.is_write() {
            return current(config);
        }
        let mut next = config.clone();
        let action = req.action.as_ref().ok_or(Outcome::Invalid)?;
        let mut tests = None;
        let change = if let Action::Tests(edit) = action {
            // Validate before reading the pair, then check the row versions again before adoption.
            if req.revision != self.revision(current(config)?, config)? {
                return Err(Outcome::Stale);
            }
            let host = self.tests.as_ref().ok_or(Outcome::Invalid)?;
            tests = Some((host, host.prepare(edit, &mut next, vault, req.revision, &self.key)?));
            None
        } else {
            prepare(&mut next, action, req.revision, &self.key)?
        };
        let expected = match &change {
            Some((name, _)) => vault.revision(name).map_err(|_| Outcome::Failed)?,
            None => None,
        };
        if expected.is_some() && matches!(req.action.as_ref(), Some(Action::Store(write)) if !write.replace) {
            return Err(Outcome::Stale);
        }
        let before = current(config)?;
        if self.needs_approval() {
            return Ok(before);
        }
        let fallback = tests
            .as_ref()
            .and_then(|(host, change)| host.accepted_snapshot(&before, change));
        if req.revision != self.revision(before, config)? {
            return Err(Outcome::Stale);
        }
        if !self.call.active() {
            return Err(Outcome::Busy);
        }
        if next != *config {
            store.save_if_current(config, &next).map_err(|_| Outcome::Failed)?;
        }
        // A name or profile must be durable first. Roll it back on a vault
        // failure only if it still matches our write, preserving newer saves.
        let saved = if !self.call.active() {
            Err(Outcome::Busy)
        } else if let Some((host, grant)) = tests {
            host.commit(vault, grant)
        } else if let Some((name, value)) = change {
            match vault.change_if_current(&name, expected, value.as_deref().map(Vec::as_slice)) {
                Ok(true) => {
                    if let Some(host) = &self.tests {
                        host.secret_changed(name);
                    }
                    Ok(())
                }
                Ok(false) => Err(Outcome::Stale),
                Err(_) => Err(Outcome::Failed),
            }
        } else {
            Ok(())
        };
        if let Err(error) = saved {
            if next != *config {
                store.save_if_current(&next, config).map_err(|_| Outcome::Failed)?;
            }
            return Err(error);
        }
        *config = next;
        // A successful grant is authoritative even if re-reading the store
        // fails. The pre-write revision forces a reload before another edit.
        current(config).or_else(|error| fallback.ok_or(error))
    }
}

type SecretChange = (SecretName, Option<Zeroizing<Vec<u8>>>);

fn prepare(
    config: &mut Config,
    action: &Action,
    revision: u64,
    key: &SecretKey,
) -> Result<Option<SecretChange>, Outcome> {
    match action {
        Action::Inspect(_) | Action::Tests(_) | Action::CheckTests(_) | Action::AppDecision(_) => {
            return Err(Outcome::Invalid);
        }
        Action::Agents(a) => {
            if !cfg!(target_os = "linux") && config.features.restart_updated_agents != a.restart_updated {
                return Err(Outcome::Invalid);
            }
            config.features.keep_agents_through_restart = a.keep_running;
            config.features.restart_updated_agents = a.restart_updated;
            config.features.watch_machine_sessions = a.watch_machines;
        }
        Action::BrowserRoutes(routes) => {
            let mut parsed = BrowserRoutes::from_home(routes);
            // Old clients cannot see the selection. Refuse an edit that would
            // remove it instead of silently switching new panels to Direct.
            let name = routes
                .default_route
                .as_deref()
                .unwrap_or_else(|| config.browser_routes.default_name());
            parsed.select_default(name).map_err(|_| Outcome::Invalid)?;
            parsed.validate().map_err(|_| Outcome::Invalid)?;
            config.browser_routes = parsed;
        }
        Action::Streaming(video) => {
            let settings = &mut config.sync.device_mirror;
            settings.video_codec = if video.jpeg_only {
                DeviceMirrorVideoCodec::Jpeg
            } else {
                DeviceMirrorVideoCodec::Auto
            };
            settings.max_fps = video.max_fps;
            settings.validate().map_err(|_| Outcome::Invalid)?;
        }
        Action::Store(write) => {
            let name = SecretName::parse(&write.name).map_err(|_| Outcome::Invalid)?;
            if write.replace != config.secrets.names.contains(&write.name) {
                return Err(Outcome::Stale);
            }
            if !write.replace {
                config.secrets.names.push(write.name.clone());
                config.secrets.validate().map_err(|_| Outcome::Invalid)?;
            }
            let clear = Zeroizing::new(key.unseal(&write.sealed_value).map_err(|_| Outcome::Invalid)?);
            let prefix = binding(revision, write.replace, &name);
            let value = clear.strip_prefix(prefix.as_slice()).ok_or(Outcome::Invalid)?;
            check_value(&name, value).map_err(|_| Outcome::Invalid)?;
            return Ok(Some((name, Some(Zeroizing::new(value.to_vec())))));
        }
        Action::Remove(raw) => {
            let name = SecretName::parse(raw).map_err(|_| Outcome::Invalid)?;
            if !config.secrets.names.contains(raw) {
                return Err(Outcome::Stale);
            }
            config.secrets.names.retain(|n| n != raw);
            return Ok(Some((name, None)));
        }
    }
    Ok(None)
}

fn snapshot(
    config: &Config,
    vault: &NamedSecretVault,
    key: &SecretKey,
    host: Option<&testing::HostTests>,
) -> Result<Snapshot, Outcome> {
    let agents = HomeAgentOptions {
        keep_running: config.features.keep_agents_through_restart,
        restart_updated: config.features.restart_updated_agents,
        watch_machines: config.features.watch_machine_sessions,
    };
    let streaming = HomeStreamingOptions {
        jpeg_only: !config.sync.device_mirror.video_codec.allows_h264(),
        max_fps: config.sync.device_mirror.max_fps,
    };
    let browser_routes = HomeBrowserRoutes::from(&config.browser_routes);
    // Only public metadata enters the edit revision. Replacing a value also changes the row version.
    let mut stamp = DefaultHasher::new();
    let public_key = key.public_key().to_bytes().to_vec();
    (
        &public_key,
        agents,
        streaming,
        &browser_routes.routes,
        &browser_routes.default_route,
    )
        .hash(&mut stamp);
    // Reload must expose a stored grant even if the vault was locked at startup.
    let tests = if let Some(host) = host {
        let node = config.sync.effective_node_id();
        let stored = vault.test_grants(&node)?;
        (&node, stored.expected).hash(&mut stamp);
        Some(host.with_duration(stored.grants.saved()))
    } else {
        None
    };
    let mut secrets = Vec::with_capacity(config.secrets.names.len());
    for name in &config.secrets.names {
        let parsed = SecretName::parse(name).map_err(|_| Outcome::Invalid)?;
        let version = vault.revision(&parsed).map_err(|_| Outcome::Failed)?;
        (name, version).hash(&mut stamp);
        secrets.push(HomeSecretStatus {
            name: name.clone(),
            present: version.is_some(),
        });
    }
    Ok(Snapshot {
        revision: stamp.finish().max(1),
        agents: Some(agents),
        streaming: Some(streaming),
        secrets,
        public_key,
        linux: cfg!(target_os = "linux"),
        tests,
        test_results: Vec::new(),
        app_review: Vec::new(),
        browser_routes: Some(browser_routes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named_secrets::SecretStore;

    #[test]
    fn sync_home_settings_sealed_write_is_bound_to_the_name_revision_intent_and_key() {
        let key = SecretKey::generate(&mut OsRng);
        let marker = b"synthetic-value-for-wire-test";
        let write = HomeSettingsEdit::Store {
            name: SecretName::parse("DEMO_TOKEN").expect("synthetic name"),
            replace: false,
            value: Zeroizing::new(marker.to_vec()),
        }
        .seal(51, &key.public_key().to_bytes())
        .expect("seal");
        let Action::Store(body) = &write else {
            panic!("sealed write")
        };
        assert!(!body.sealed_value.windows(marker.len()).any(|part| part == marker));
        let (_, value) = prepare(&mut Config::default(), &write, 51, &key)
            .expect("open")
            .expect("store");
        assert!(value.is_some_and(|v| v.as_slice() == marker));
        assert!(matches!(
            prepare(&mut Config::default(), &write, 52, &key),
            Err(Outcome::Invalid)
        ));
        let wrong = SecretKey::generate(&mut OsRng);
        assert!(matches!(
            prepare(&mut Config::default(), &write, 51, &wrong),
            Err(Outcome::Invalid)
        ));
        for name in ["OTHER_NAME", "PATH"] {
            let renamed = Action::Store(HomeSecretWrite {
                name: name.to_string(),
                ..body.clone()
            });
            assert!(matches!(
                prepare(&mut Config::default(), &renamed, 51, &key),
                Err(Outcome::Invalid)
            ));
        }
        let mut existing = Config::default();
        existing.secrets.names.push(body.name.clone());
        let replaced = Action::Store(HomeSecretWrite {
            replace: true,
            ..body.clone()
        });
        assert!(matches!(
            prepare(&mut existing, &replaced, 51, &key),
            Err(Outcome::Invalid)
        ));
    }

    #[test]
    fn sync_home_settings_compare_and_swap_rejects_a_concurrent_store_or_removal() {
        let vault = NamedSecretVault::from_memory(SecretStore::in_memory().expect("private store"));
        let name = SecretName::parse("SCOPE_CAS_TEST").expect("name");
        vault.put(&name, b"first").expect("put");
        let revision = vault.revision(&name).expect("revision");
        vault.put(&name, b"second").expect("update");
        assert!(!vault.change_if_current(&name, revision, None).expect("stale removal"));
        for stale in [None, revision] {
            assert!(
                !vault
                    .change_if_current(&name, stale, Some(b"third"))
                    .expect("stale write")
            );
        }
        assert!(
            vault
                .value(&name)
                .expect("read")
                .is_some_and(|v| v.as_slice() == b"second")
        );
        vault.remove(&name).expect("cleanup");
    }

    #[test]
    fn sync_home_settings_edit_replaces_browser_routes_and_changes_the_revision() {
        let key = SecretKey::generate(&mut OsRng);
        let vault = NamedSecretVault::from_memory(SecretStore::in_memory().expect("private store"));
        let mut config = Config::default();
        let before = snapshot(&config, &vault, &key, None).expect("snapshot");
        let edit = HomeSettingsEdit::BrowserRoutes(HomeBrowserRoutes::from(&BrowserRoutes(vec![BrowserRoute {
            name: "fintermac".into(),
            proxy: "socks5://127.0.0.1:1080".into(),
            is_default: false,
        }])));
        let action = edit.seal(before.revision, &key.public_key().to_bytes()).expect("seal");
        prepare(&mut config, &action, before.revision, &key).expect("prepare");
        assert_eq!(config.browser_routes.0.len(), 1);
        assert_eq!(config.browser_routes.0[0].name, "fintermac");
        let after = snapshot(&config, &vault, &key, None).expect("snapshot");
        assert_ne!(before.revision, after.revision);
        assert_eq!(
            after.browser_routes.expect("routes").routes[0].proxy,
            "socks5://127.0.0.1:1080"
        );
        let invalid = Action::BrowserRoutes(HomeBrowserRoutes {
            default_route: None,
            routes: vec![HomeBrowserRoute {
                name: "direct".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
            }],
        });
        assert!(matches!(
            prepare(&mut Config::default(), &invalid, 1, &key),
            Err(Outcome::Invalid)
        ));
    }

    #[test]
    fn sync_home_settings_default_route_is_revision_checked_and_survives_legacy_edits() {
        let key = SecretKey::generate(&mut OsRng);
        let vault = NamedSecretVault::from_memory(SecretStore::in_memory().expect("private store"));
        let mut config = Config::default();
        let mut edit = HomeBrowserRoutes {
            routes: vec![HomeBrowserRoute {
                name: "office".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
            }],
            default_route: None,
        };
        let apply = |config: &mut Config, edit: &HomeBrowserRoutes| {
            prepare(config, &Action::BrowserRoutes(edit.clone()), 1, &key)
        };
        apply(&mut config, &edit).expect("legacy list");
        let before = snapshot(&config, &vault, &key, None).expect("direct");
        assert_eq!(
            before.browser_routes.as_ref().and_then(|r| r.default_route.as_deref()),
            Some("direct")
        );
        edit.default_route = Some("office".into());
        apply(&mut config, &edit).expect("select office");
        let after = snapshot(&config, &vault, &key, None).expect("office");
        assert_ne!(before.revision, after.revision);
        assert_eq!(after.browser_routes.as_ref(), Some(&edit));
        edit.default_route = None;
        apply(&mut config, &edit).expect("legacy edit");
        assert_eq!(config.browser_routes.default_name(), "office");
        edit.routes.clear();
        assert!(matches!(apply(&mut config, &edit), Err(Outcome::Invalid)));
        edit.default_route = Some("unknown".into());
        assert!(matches!(apply(&mut config, &edit), Err(Outcome::Invalid)));
        assert_eq!(config.browser_routes.default_name(), "office");
        edit.default_route = Some("direct".into());
        apply(&mut config, &edit).expect("explicit direct");
        assert!(config.browser_routes.is_empty());
    }
}
