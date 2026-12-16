//! Explicit grants to this host process. The web profile uses the normal
//! browser session store. Apps have a private pair outside all web profiles.

use super::CredentialValueReply;
use browserctl_core::remote::{
    ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
    RemoteAuthentication, RemoteBrowserConfig, RemoteProviderProfile, RemoteSessionLimits,
};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

use super::{CredentialLocator, CredentialWorkbench, RemoteCredentialError, RemoteCredentialStore};
use crate::named_secrets::test_grants::{Grants, Restored};
use crate::remote_browser_credential::validate_secret;

pub const TEST_PROFILE: &str = "horizon-web-tests";

fn keychain_refs(profile: &RemoteProviderProfile) -> Option<(&CredentialReference, &CredentialReference)> {
    let RemoteAuthentication::Basic {
        username_ref,
        password_ref,
    } = &profile.authentication
    else {
        return None;
    };
    let slot = |reference: &CredentialReference| {
        profile
            .credential_bindings
            .get(reference)
            .filter(|binding| binding.store == CredentialStoreKind::OsKeychain)
            .and_then(|binding| binding.slot.as_deref())
            .filter(|value| !value.trim().is_empty())
    };
    (profile.adapter == RemoteAdapterKind::Browserstack
        && profile.endpoint == ControlEndpoint::parse(TEST_HUB).ok()?
        && username_ref != password_ref
        && slot(username_ref)? != slot(password_ref)?)
    .then_some((username_ref, password_ref))
}

#[must_use]
pub fn is_test_keychain_profile(profile: &RemoteProviderProfile) -> bool {
    keychain_refs(profile).is_some()
}

/// Read only a complete pair on a configured, fixed-service web profile.
/// The UI can cancel by dropping this handle, including during an unlock prompt.
pub struct SavedTestAccount {
    name: CredentialValueReply,
    key: CredentialValueReply,
    user: Option<Zeroizing<Vec<u8>>>,
    generation: u64,
    started: Instant,
}

impl SavedTestAccount {
    /// # Errors
    /// Requires an eligible profile, its two OS bindings and an open worker.
    pub fn request(
        profile: &RemoteProviderProfile,
        workbench: &mut CredentialWorkbench,
    ) -> Result<Self, RemoteCredentialError> {
        let (user, key) = keychain_refs(profile).ok_or(RemoteCredentialError::Missing)?;
        Ok(Self {
            name: workbench.request_value(profile, user)?,
            key: workbench.request_value(profile, key)?,
            user: None,
            generation: workbench.generation(),
            started: Instant::now(),
        })
    }

    /// Consume the first complete result or drop the handle.
    pub fn poll(&mut self, workbench: &CredentialWorkbench) -> Option<Result<TestAccount, RemoteCredentialError>> {
        if self.generation != workbench.generation() || self.started.elapsed() >= Duration::from_secs(30) {
            return Some(Err(RemoteCredentialError::Missing));
        }
        if self.user.is_none() {
            match self.name.poll()? {
                Ok(user) => self.user = Some(user),
                Err(e) => return Some(Err(e)),
            }
        }
        let key = self.key.poll()?;
        let user = self.user.take()?;
        Some(key.and_then(|key| TestAccount::new(user, key)))
    }
}
pub(crate) const TEST_HUB: &str = "https://hub-cloud.browserstack.com/wd/hub";
const USER: &str = "horizon.web-tests.user";
const KEY: &str = "horizon.web-tests.key";

/// Which product the owner approved. One product never implies the other.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TestScope {
    Websites,
    Apps,
    Both,
}

impl TestScope {
    #[must_use]
    pub const fn web(self) -> bool {
        matches!(self, Self::Websites | Self::Both)
    }
    #[must_use]
    pub const fn apps(self) -> bool {
        matches!(self, Self::Apps | Self::Both)
    }
}

/// A pair can be consumed only by the approved test flow. No formatting,
/// serialization, clone, or public accessor exposes either value.
pub struct TestAccount {
    pub(crate) user: Zeroizing<Vec<u8>>,
    pub(crate) key: Zeroizing<Vec<u8>>,
}

impl TestAccount {
    /// # Errors
    /// The fixed service expects a nonempty printable account name and access key.
    pub fn new(user: Zeroizing<Vec<u8>>, key: Zeroizing<Vec<u8>>) -> Result<Self, RemoteCredentialError> {
        for value in [&user, &key] {
            validate_secret(value)?;
            if !value.iter().all(u8::is_ascii_graphic) {
                return Err(RemoteCredentialError::NotHeaderSafe);
            }
        }
        if user.contains(&b':') {
            return Err(RemoteCredentialError::InvalidUsername);
        }
        Ok(Self { user, key })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestConnections {
    pub websites: bool,
    pub apps: bool,
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum TestConnectionError {
    #[error("Another profile uses this name or credential binding. Keep the existing profile and check its settings.")]
    Conflict,
    #[error("The test account could not be connected.")]
    Invalid,
}

fn profile() -> Result<RemoteProviderProfile, TestConnectionError> {
    let username_ref = CredentialReference::from(USER);
    let password_ref = CredentialReference::from(KEY);
    let binding = CredentialBinding {
        store: CredentialStoreKind::Session,
        slot: None,
    };
    Ok(RemoteProviderProfile {
        adapter: RemoteAdapterKind::Browserstack,
        endpoint: ControlEndpoint::parse(TEST_HUB).map_err(|_| TestConnectionError::Invalid)?,
        credential_bindings: [(username_ref.clone(), binding.clone()), (password_ref.clone(), binding)].into(),
        authentication: RemoteAuthentication::Basic {
            username_ref,
            password_ref,
        },
        limits: RemoteSessionLimits::default(),
    })
}

/// Prepare public configuration before adopting a web grant. No existing profile
/// or binding may be replaced. The empty profile is reusable after a restart.
///
/// # Errors
/// A different definition or a shared session reference would reuse a grant.
pub fn prepare_test_profile(remote: &mut RemoteBrowserConfig) -> Result<(), TestConnectionError> {
    let expected = profile()?;
    validate_bindings(remote, &expected)?;
    remote.providers.entry(TEST_PROFILE.to_owned()).or_insert(expected);
    Ok(())
}

fn validate_bindings(
    remote: &RemoteBrowserConfig,
    expected: &RemoteProviderProfile,
) -> Result<(), TestConnectionError> {
    for (name, existing) in &remote.providers {
        let conflict = if name == TEST_PROFILE {
            existing != expected
        } else {
            existing.endpoint.origin() == expected.endpoint.origin()
                && existing.credential_bindings.iter().any(|(reference, binding)| {
                    binding.store == CredentialStoreKind::Session
                        && expected.credential_bindings.contains_key(reference)
                })
        };
        if conflict {
            return Err(TestConnectionError::Conflict);
        }
    }
    Ok(())
}

impl CredentialWorkbench {
    pub(crate) fn restore_tests(&mut self, restored: Restored, config: &crate::Config) {
        if self.generation() != 0 || restored.node != config.sync.effective_node_id() {
            return;
        }
        self.remembered = restored.grants;
        let (web_missing, apps_missing) = self.remembered.missing(&config.secrets.names);
        if !web_missing
            && let Some(account) = restored.web
            && config.browser.remote.providers.contains_key(TEST_PROFILE)
        {
            // Never recreate or redirect a profile during unattended startup.
            let _ = self.connect_tests(&mut config.browser.remote.clone(), TestScope::Websites, account);
        }
        if !apps_missing && let Some(account) = restored.apps {
            self.app_test_grant = Some(account);
            self.credentials_changed();
        }
    }

    fn invalidate_tests(&mut self, (web, apps): (bool, bool)) {
        if web && self.web_test_grant {
            self.disconnect_tests(TestScope::Websites);
        }
        if apps && self.app_test_grant.is_some() {
            self.disconnect_tests(TestScope::Apps);
        }
    }

    pub(crate) fn test_secret_changed(&mut self, name: &str) {
        self.invalidate_tests(self.remembered.uses(name));
    }

    /// Drop access before adopting a different local identity or removing a name.
    pub fn update_test_bindings(&mut self, old: &crate::Config, new: &crate::Config) {
        if old.sync.node_id != new.sync.node_id && old.sync.effective_node_id() != new.sync.effective_node_id() {
            self.disconnect_tests(TestScope::Both);
            self.remembered = Grants::default();
        } else if old.secrets != new.secrets {
            self.invalidate_tests(self.remembered.missing(&new.secrets.names));
        }
    }

    pub(crate) fn web_grant_available(&self) -> bool {
        self.web_test_grant || self.test_session_occupied() == Ok(false)
    }

    pub(super) fn ensure_editable(
        &self,
        provider: &RemoteProviderProfile,
        reference: &CredentialReference,
    ) -> Result<(), RemoteCredentialError> {
        if self.web_test_grant
            && matches!(reference.as_str(), USER | KEY)
            && provider
                .credential_bindings
                .get(reference)
                .is_some_and(|binding| binding.store == CredentialStoreKind::Session)
            && profile().is_ok_and(|managed| provider.endpoint.origin() == managed.endpoint.origin())
        {
            return Err(RemoteCredentialError::Platform {
                kind: "disconnect the web test account before changing its bindings",
            });
        }
        Ok(())
    }

    pub(super) fn drop_changed_test_profile(&mut self, remote: &RemoteBrowserConfig) {
        if self.web_test_grant
            && !profile().is_ok_and(|expected| {
                remote.providers.contains_key(TEST_PROFILE) && validate_bindings(remote, &expected).is_ok()
            })
        {
            self.disconnect_tests(TestScope::Websites);
        }
    }

    /// Session grants only. Other web profiles and the host environment are
    /// independent and must be described as such when withdrawing a grant.
    #[must_use]
    pub fn test_connections(&self) -> TestConnections {
        TestConnections {
            websites: self.web_test_grant,
            apps: self.app_test_grant.is_some(),
        }
    }

    /// Whether the managed web test profile (`horizon-web-tests`) is configured
    /// and its credentials currently resolve through the same store path that
    /// `browser_provider_usage`, `browser_provider_devices`, and `browser_create` use.
    #[must_use]
    pub fn web_test_ready(&self, remote: &RemoteBrowserConfig) -> bool {
        if !self.web_test_grant {
            return false;
        }
        let Ok(expected) = profile() else {
            return false;
        };
        let Some(configured) = remote.providers.get(TEST_PROFILE) else {
            return false;
        };
        if validate_bindings(remote, &expected).is_err() {
            return false;
        }
        let stores = crate::remote_browser_credential::CredentialStores {
            session: &self.session,
            os_keychain: None,
            environment: None,
        };
        crate::remote_browser_credential::resolve_authorization(configured, &stores)
            .ok()
            .flatten()
            .is_some()
    }

    /// Session grants verified against the live provider configuration and
    /// credential store so Connections never reports `Connected` when tools
    /// cannot read the managed web profile's credentials.
    #[must_use]
    pub fn test_connections_for(&self, remote: &RemoteBrowserConfig) -> TestConnections {
        TestConnections {
            websites: self.web_test_ready(remote),
            apps: self.app_test_grant.is_some(),
        }
    }

    fn test_session_occupied(&self) -> Result<bool, TestConnectionError> {
        let profile = profile()?;
        Ok(profile.credential_bindings.iter().any(|(reference, binding)| {
            self.session
                .contains(&CredentialLocator::new(&profile.endpoint, reference, binding))
                .unwrap_or(true)
        }))
    }

    /// # Errors
    /// Refuses a colliding profile before either product changes.
    pub fn connect_tests(
        &mut self,
        remote: &mut RemoteBrowserConfig,
        scope: TestScope,
        account: TestAccount,
    ) -> Result<(), TestConnectionError> {
        if scope.web() {
            if !self.web_grant_available() {
                return Err(TestConnectionError::Conflict);
            }
            prepare_test_profile(remote)?;
            let profile = &remote.providers[TEST_PROFILE];
            // Both inputs and bindings are validated. A headless home must not
            // build up editor notices on each grant or rotation.
            for (reference, value) in [(USER, &account.user), (KEY, &account.key)] {
                let name = CredentialReference::from(reference);
                let locator = CredentialLocator::new(&profile.endpoint, &name, &profile.credential_bindings[&name]);
                self.session
                    .put(&locator, value)
                    .map_err(|_| TestConnectionError::Invalid)?;
            }
            self.web_test_grant = true;
        }
        if scope.apps() {
            self.app_test_grant = Some(account);
        }
        self.credentials_changed();
        Ok(())
    }

    /// Disconnect only these managed session values. Leave targets, unrelated
    /// sessions and all persistent accounts alone.
    pub fn disconnect_tests(&mut self, scope: TestScope) {
        if scope.web() && self.web_test_grant {
            if let Ok(profile) = profile() {
                for (reference, binding) in &profile.credential_bindings {
                    let locator = CredentialLocator::new(&profile.endpoint, reference, binding);
                    let _ = self.session.delete(&locator);
                }
            }
            self.web_test_grant = false;
        }
        if scope.apps() {
            self.app_test_grant = None;
        }
        self.credentials_changed();
    }

    pub(crate) fn app_test_account(&self) -> Option<&TestAccount> {
        self.app_test_grant.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_browser_credential::FakeCredentialStore;

    fn read_account(locked: bool) -> Result<TestAccount, RemoteCredentialError> {
        let mut saved = profile().expect("profile");
        assert!(!is_test_keychain_profile(&saved));
        for binding in saved.credential_bindings.values_mut() {
            binding.store = CredentialStoreKind::OsKeychain;
        }
        assert!(!is_test_keychain_profile(&saved));
        for (reference, binding) in &mut saved.credential_bindings {
            binding.slot = Some(format!("remote-browser/demo/{}", reference.as_str()));
        }
        assert!(is_test_keychain_profile(&saved));
        let mut wrong = saved.clone();
        wrong.endpoint = ControlEndpoint::parse("https://grid.example.org/wd/hub").expect("endpoint");
        assert!(!is_test_keychain_profile(&wrong));
        let mut store = FakeCredentialStore::new();
        for (reference, binding) in &saved.credential_bindings {
            store
                .put(
                    &CredentialLocator::new(&saved.endpoint, reference, binding),
                    reference.as_str().as_bytes(),
                )
                .expect("store");
        }
        if locked {
            store.lock();
        }
        let mut workbench = CredentialWorkbench::with_opener(Box::new(move || Ok(Box::new(store))));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !workbench.keychain_available() {
            assert!(Instant::now() < deadline);
            workbench.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut read = SavedTestAccount::request(&saved, &mut workbench)?;
        loop {
            if let Some(reply) = read.poll(&workbench) {
                return reply;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn only_a_complete_matching_os_pair_can_be_selected() {
        let pair = read_account(false).expect("pair");
        assert_eq!(&pair.user[..], USER.as_bytes());
        assert_eq!(&pair.key[..], KEY.as_bytes());
        assert!(matches!(read_account(true), Err(RemoteCredentialError::Locked)));
    }

    #[test]
    fn test_connections_for_requires_a_readable_managed_web_profile() {
        let mut remote = RemoteBrowserConfig::default();
        let mut workbench = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        workbench
            .connect_tests(&mut remote, TestScope::Websites, pair)
            .expect("connect");
        assert!(workbench.web_test_ready(&remote));
        assert_eq!(
            workbench.test_connections_for(&remote),
            TestConnections {
                websites: true,
                apps: false,
            }
        );

        let mut missing_profile = remote.clone();
        missing_profile.providers.remove(TEST_PROFILE);
        assert!(!workbench.web_test_ready(&missing_profile));
        assert!(!workbench.test_connections_for(&missing_profile).websites);

        let mut rebound = remote.clone();
        rebound
            .providers
            .get_mut(TEST_PROFILE)
            .expect("managed")
            .credential_bindings
            .get_mut(&CredentialReference::from(USER))
            .expect("binding")
            .store = CredentialStoreKind::OsKeychain;
        assert!(!workbench.web_test_ready(&rebound));
        assert!(!workbench.test_connections_for(&rebound).websites);

        workbench.disconnect_tests(TestScope::Websites);
        assert!(!workbench.web_test_ready(&remote));
        assert!(!workbench.test_connections_for(&remote).websites);
    }
}
