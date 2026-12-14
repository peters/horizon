//! Test connections are scoped to one home runtime. A session can send
//! a sealed pair, select matching names here, or withdraw a previous grant.
use super::{
    Action, Config, HomeSettingsJob, NamedSecretVault, Outcome, PublicKey, SecretKey, SecretName, Snapshot, Zeroizing,
};
use crate::browser::remote::RemoteAdapterKind;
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
use std::sync::OnceLock;

pub enum TestSource {
    Home(HomeTestNames),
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
            Self::Home(_) => return Err(Outcome::Invalid),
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

struct Change {
    scope: TestScope,
    account: Option<TestAccount>,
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

pub(super) struct HostTests {
    generation: u64,
    status: HomeTestConnections,
    pending: OnceLock<Change>,
}

impl HostTests {
    pub(super) fn new(credentials: &CredentialWorkbench, config: &Config) -> Self {
        let grants = credentials.test_connections();
        let status = HomeTestConnections {
            version: HOME_TEST_CONNECTIONS_VERSION,
            can_check: true,
            can_review: true,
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
        };
        Self {
            generation: credentials.generation(),
            status,
            pending: OnceLock::new(),
        }
    }

    pub(super) fn attach(&self, mut snapshot: Snapshot, config: &Config) -> Result<Snapshot, Outcome> {
        let mut stamp = DefaultHasher::new();
        (snapshot.revision, self.generation).hash(&mut stamp);
        serde_json::to_vec(&config.browser.remote)
            .map_err(|_| Outcome::Failed)?
            .hash(&mut stamp);
        snapshot.revision = stamp.finish().max(1);
        snapshot.tests = Some(self.status);
        Ok(snapshot)
    }

    pub(super) fn prepare(
        &self,
        edit: &HomeTestEdit,
        config: &mut Config,
        vault: &NamedSecretVault,
        revision: u64,
        key: &SecretKey,
    ) -> Result<(), Outcome> {
        let scope = match (edit.websites, edit.apps) {
            (true, true) => TestScope::Both,
            (true, false) => TestScope::Websites,
            (false, true) => TestScope::Apps,
            _ => return Err(Outcome::Invalid),
        };
        let account = match edit.source.as_ref().ok_or(Outcome::Invalid)? {
            Source::Names(names) => Some(read_pair(names, config, vault)?),
            Source::SealedPair(bytes) => Some(open_pair(edit, bytes, revision, key)?),
            Source::Disconnect(true) => None,
            Source::Disconnect(false) => return Err(Outcome::Invalid),
        };
        if scope.web() && account.is_some() {
            prepare_test_profile(&mut config.browser.remote).map_err(|_| Outcome::Invalid)?;
        }
        self.pending.set(Change { scope, account }).map_err(|_| Outcome::Stale)
    }
}

impl HomeSettingsJob {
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

    /// The settings worker never sees the live workbench. Adopt the grant
    /// after the profile is durable and only for the same live connection.
    pub fn finish_with_test_connections(
        self,
        result: Result<Snapshot, Outcome>,
        credentials: &mut CredentialWorkbench,
        config: &Config,
    ) {
        let result = result.and_then(|snapshot| {
            let Some(host) = self.tests else { return Ok(snapshot) };
            if let Some(change) = host.pending.into_inner() {
                if !self.call.active() {
                    return Err(Outcome::Busy);
                }
                if host.generation != credentials.generation() {
                    return Err(Outcome::Stale);
                }
                if let Some(account) = change.account {
                    let mut remote = config.browser.remote.clone();
                    if change.scope.web() && !remote.providers.contains_key(TEST_PROFILE) {
                        return Err(Outcome::Stale);
                    }
                    credentials
                        .connect_tests(&mut remote, change.scope, account)
                        .map_err(|_| Outcome::Invalid)?;
                } else {
                    credentials.disconnect_tests(change.scope);
                }
            }
            HostTests::new(credentials, config).attach(snapshot, config)
        });
        self.call.finish(result);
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
}
