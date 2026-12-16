//! Only a matching pair already on this home can be approved across restarts.
//! A sealed pair from a client is always limited to the current process.
use super::{
    Action, Config, HomeSettingsJob, NamedSecretVault, Outcome, PublicKey, SecretKey, SecretName, Snapshot, Zeroizing,
};
use crate::browser::remote::RemoteAdapterKind;
use crate::named_secrets::test_grants::Update;
use crate::remote_browser_credential::{
    CredentialWorkbench,
    test_access::{TEST_PROFILE, TestAccount, TestScope, prepare_test_profile},
};
use crypto_box::aead::OsRng;
use horizon_sync_protocol::{
    HOME_TEST_CONNECTIONS_VERSION, HomeTestConnections, HomeTestEdit, HomeTestNames, home_test_edit::Source,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{OnceLock, Weak};

pub enum TestSource {
    Home(HomeTestNames),
    Remember(HomeTestNames),
    Pair(TestAccount),
    Disconnect,
}

fn prefix(revision: u64, web: bool, apps: bool) -> Vec<u8> {
    let mut bytes = b"horizon/home/test/1\0".to_vec();
    bytes.extend(revision.to_le_bytes());
    bytes.extend([u8::from(web), u8::from(apps)]);
    bytes
}

impl TestSource {
    pub(super) fn seal(self, scope: TestScope, revision: u64, key: &[u8]) -> Result<Action, Outcome> {
        let websites = scope.web();
        let apps = scope.apps();
        let source = match self {
            Self::Home(names) if names.is_test_pair() => Source::Names(names),
            Self::Remember(names) if names.is_test_pair() => Source::Remember(names),
            Self::Home(_) | Self::Remember(_) => return Err(Outcome::Invalid),
            Self::Disconnect => Source::Disconnect(true),
            Self::Pair(pair) => {
                let key = PublicKey::from_slice(key).map_err(|_| Outcome::Invalid)?;
                let mut value = Zeroizing::new(prefix(revision, websites, apps));
                value.reserve(pair.user.len() + 1 + pair.key.len());
                value.extend_from_slice(&pair.user);
                value.push(0);
                value.extend_from_slice(&pair.key);
                Source::SealedPair(key.seal(&mut OsRng, &value).map_err(|_| Outcome::Failed)?)
            }
        };
        Ok(Action::Tests(HomeTestEdit {
            websites,
            apps,
            source: Some(source),
        }))
    }
}

pub(super) struct Change {
    node: String,
    scope: TestScope,
    account: Option<TestAccount>,
    update: Update,
}

fn read_pair(names: &HomeTestNames, config: &Config, vault: &NamedSecretVault) -> Result<TestAccount, Outcome> {
    if !names.is_test_pair() {
        return Err(Outcome::Invalid);
    }
    let read = |name: &String| {
        if !config.secrets.names.contains(name) {
            return Err(Outcome::Invalid);
        }
        let binding = SecretName::parse(name).map_err(|_| Outcome::Invalid)?;
        vault
            .value(&binding)
            .map_err(|_| Outcome::Failed)?
            .ok_or(Outcome::Stale)
    };
    TestAccount::new(read(&names.username)?, read(&names.access_key)?).map_err(|_| Outcome::Invalid)
}

fn open_pair(edit: &HomeTestEdit, sealed: &[u8], revision: u64, key: &SecretKey) -> Result<TestAccount, Outcome> {
    let value = Zeroizing::new(key.unseal(sealed).map_err(|_| Outcome::Invalid)?);
    let prefix = prefix(revision, edit.websites, edit.apps);
    let pair = value.strip_prefix(prefix.as_slice()).ok_or(Outcome::Invalid)?;
    let cut = pair.iter().position(|byte| *byte == 0).ok_or(Outcome::Invalid)?;
    TestAccount::new(
        Zeroizing::new(pair[..cut].to_vec()),
        Zeroizing::new(pair[cut + 1..].to_vec()),
    )
    .map_err(|_| Outcome::Invalid)
}

enum Committed {
    Tests(Box<Change>),
    Secret(SecretName),
}

pub(super) struct HostTests {
    generation: u64,
    approval: Option<Weak<u64>>,
    can_grant_web: bool,
    status: HomeTestConnections,
    committed: OnceLock<Committed>,
}

impl HostTests {
    pub(super) fn new(credentials: &CredentialWorkbench, config: &Config) -> Self {
        let grants = credentials.test_connections_for(&config.browser.remote);
        let status = HomeTestConnections {
            version: HOME_TEST_CONNECTIONS_VERSION,
            can_check: true,
            can_review: true,
            can_remember: true,
            websites: grants.websites,
            apps: grants.apps,
            web_configured: config
                .browser
                .remote
                .providers
                .values()
                .any(|profile| profile.adapter == RemoteAdapterKind::Browserstack),
            app_environment: ["BROWSERSTACK_USERNAME", "BROWSERSTACK_ACCESS_KEY"].iter().all(|name| {
                std::env::var_os(name).is_some_and(|value| !Zeroizing::new(value.into_encoded_bytes()).is_empty())
            }),
            ..Default::default()
        };
        Self {
            generation: credentials.generation(),
            approval: None,
            can_grant_web: credentials.web_grant_available(),
            status,
            committed: OnceLock::new(),
        }
    }

    pub(super) fn with_duration(&self, (web_remembered, apps_remembered): (bool, bool)) -> HomeTestConnections {
        HomeTestConnections {
            web_remembered,
            apps_remembered,
            ..self.status
        }
    }

    pub(super) fn attach(&self, mut snapshot: Snapshot, config: &Config) -> Result<Snapshot, Outcome> {
        let mut stamp = DefaultHasher::new();
        (snapshot.revision, self.generation).hash(&mut stamp);
        serde_json::to_vec(&config.browser.remote)
            .map_err(|_| Outcome::Failed)?
            .hash(&mut stamp);
        snapshot.revision = stamp.finish().max(1);
        let saved = snapshot.tests.ok_or(Outcome::Invalid)?;
        snapshot.tests = Some(self.with_duration((saved.web_remembered, saved.apps_remembered)));
        Ok(snapshot)
    }

    pub(super) fn prepare(
        &self,
        edit: &HomeTestEdit,
        config: &mut Config,
        vault: &NamedSecretVault,
        revision: u64,
        key: &SecretKey,
    ) -> Result<Change, Outcome> {
        let scope = match (edit.websites, edit.apps) {
            (true, true) => TestScope::Both,
            (true, false) => TestScope::Websites,
            (false, true) => TestScope::Apps,
            _ => return Err(Outcome::Invalid),
        };
        let source = edit.source.as_ref().ok_or(Outcome::Invalid)?;
        let account = match source {
            Source::Names(names) | Source::Remember(names) => Some(read_pair(names, config, vault)?),
            Source::SealedPair(bytes) => Some(open_pair(edit, bytes, revision, key)?),
            Source::Disconnect(true) => None,
            Source::Disconnect(false) => return Err(Outcome::Invalid),
        };
        if scope.web() && account.is_some() {
            if !self.can_grant_web {
                return Err(Outcome::Invalid);
            }
            prepare_test_profile(&mut config.browser.remote).map_err(|_| Outcome::Invalid)?;
        }
        let node = config.sync.effective_node_id();
        let remember = match source {
            Source::Remember(names) => Some(names),
            _ => None,
        };
        let update = vault.prepare_test_grants(&node, scope, remember)?;
        Ok(Change {
            node,
            scope,
            account,
            update,
        })
    }

    pub(super) fn accepted_snapshot(&self, before: &Snapshot, change: &Change) -> Option<Snapshot> {
        self.approval.as_ref()?;
        let mut reply = before.clone();
        reply.tests = Some(self.with_duration(change.update.grants.saved()));
        Some(reply)
    }

    pub(super) fn commit(&self, vault: &NamedSecretVault, change: Change) -> Result<(), Outcome> {
        if self
            .approval
            .as_ref()
            .is_some_and(|generation| generation.strong_count() == 0)
        {
            return Err(Outcome::Stale);
        }
        vault.save_test_grants(&change.update)?;
        self.committed
            .set(Committed::Tests(Box::new(change)))
            .map_err(|_| Outcome::Stale)
    }

    pub(super) fn secret_changed(&self, name: SecretName) {
        // A successful rotation must retire the old account even if building
        // the reply from the two databases subsequently fails.
        let _ = self.committed.set(Committed::Secret(name));
    }

    fn adopt(self, credentials: &mut CredentialWorkbench, config: &Config, active: bool) -> Result<(), Outcome> {
        let change = match self.committed.into_inner() {
            None => return Ok(()),
            Some(Committed::Secret(name)) => {
                credentials.test_secret_changed(name.as_str());
                return Ok(());
            }
            Some(Committed::Tests(change)) => *change,
        };
        // Once the worker has committed an approved grant, a later local
        // change can prevent runtime installation, not reject that commit.
        let accepted = self.approval.is_some();
        if change.node != config.sync.effective_node_id() {
            return if accepted { Ok(()) } else { Err(Outcome::Stale) };
        }
        credentials.remembered = change.update.grants;
        // A committed withdrawal or replacement must retire the previous
        // account even when the reply is lost. Never install a late pair.
        if let Some(account) = change.account {
            if !active
                || self.generation != credentials.generation()
                || change.scope.web() && !config.browser.remote.providers.contains_key(TEST_PROFILE)
            {
                credentials.disconnect_tests(change.scope);
                if accepted {
                    return Ok(());
                }
                return Err(if active { Outcome::Stale } else { Outcome::Busy });
            }
            if credentials
                .connect_tests(&mut config.browser.remote.clone(), change.scope, account)
                .is_err()
            {
                credentials.disconnect_tests(change.scope);
                return if accepted { Ok(()) } else { Err(Outcome::Invalid) };
            }
        } else {
            credentials.disconnect_tests(change.scope);
        }
        Ok(())
    }
}

impl HomeSettingsJob {
    pub(super) fn needs_approval(&self) -> bool {
        matches!(
            &self.call.request().action,
            Some(Action::Tests(HomeTestEdit {
                source: Some(Source::Remember(_)),
                ..
            }))
        ) && self.tests.as_ref().is_some_and(|host| host.approval.is_none())
    }

    #[must_use]
    pub fn with_test_connections(mut self, credentials: &CredentialWorkbench, config: &Config) -> Self {
        self.tests = Some(Box::new(HostTests::new(credentials, config)));
        self
    }

    pub(super) fn revision(&self, snapshot: Snapshot, config: &Config) -> Result<u64, Outcome> {
        match &self.tests {
            None => Ok(snapshot.revision),
            Some(host) => Ok(host.attach(snapshot, config)?.revision),
        }
    }

    /// A remembered pair needs a live decision after preparation and before
    /// either write. Return the accepted request to the same worker once.
    #[must_use]
    pub fn finish_with_test_connections(
        mut self,
        result: Result<Snapshot, Outcome>,
        credentials: &mut CredentialWorkbench,
        config: &Config,
    ) -> Option<Self> {
        if self.needs_approval() {
            let approval = result.and_then(|snapshot| {
                if !self.call.active() {
                    return Err(Outcome::Busy);
                }
                let host = self.tests.as_mut().ok_or(Outcome::Invalid)?;
                if host.generation != credentials.generation()
                    || self.call.request().revision != host.attach(snapshot, config)?.revision
                {
                    return Err(Outcome::Stale);
                }
                host.approval = Some(credentials.generation_guard());
                Ok(())
            });
            if let Err(error) = approval {
                self.call.finish(Err(error));
                return None;
            }
            return Some(self);
        }
        let result = match self.tests {
            Some(host) => host
                .adopt(credentials, config, self.call.active())
                .and(result)
                .and_then(|snapshot| HostTests::new(credentials, config).attach(snapshot, config)),
            None => result,
        };
        self.call.finish(result);
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sync_home_settings_test_pair_is_bound_to_the_home_revision_and_scope() {
        let home = SecretKey::generate(&mut OsRng);
        let other = SecretKey::generate(&mut OsRng);
        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        let action = TestSource::Pair(pair)
            .seal(TestScope::Apps, 71, &home.public_key().to_bytes())
            .expect("seal");
        assert!(!format!("{action:?}").contains("synthetic-"));
        let Action::Tests(edit) = action else { panic!("edit") };
        let Some(Source::SealedPair(bytes)) = &edit.source else {
            panic!("pair")
        };
        assert!(!bytes.windows(10).any(|part| part == b"synthetic-"));
        assert!(open_pair(&edit, bytes, 71, &home).is_ok());
        assert!(open_pair(&edit, bytes, 72, &home).is_err());
        assert!(open_pair(&edit, bytes, 71, &other).is_err());
        assert!(
            open_pair(
                &HomeTestEdit {
                    websites: true,
                    ..edit.clone()
                },
                bytes,
                71,
                &home
            )
            .is_err()
        );
    }

    #[test]
    fn host_tests_status_matches_managed_profile_readability() {
        use crate::remote_browser_credential::FakeCredentialStore;
        let mut config = Config::default();
        let mut credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        credentials
            .connect_tests(&mut config.browser.remote, TestScope::Websites, pair)
            .expect("connect");
        assert!(HostTests::new(&credentials, &config).status.websites);

        let mut without_profile = config.clone();
        without_profile.browser.remote.providers.remove(TEST_PROFILE);
        assert!(!HostTests::new(&credentials, &without_profile).status.websites);
    }
}
