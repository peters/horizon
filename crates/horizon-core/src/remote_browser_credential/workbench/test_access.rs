//! Explicit grants to this host process. The web profile uses the normal
//! browser session store. Apps have a private pair outside all web profiles.

use browserctl_core::remote::{
    ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
    RemoteAuthentication, RemoteBrowserConfig, RemoteProviderProfile, RemoteSessionLimits,
};
use zeroize::Zeroizing;

use super::{CredentialLocator, CredentialWorkbench, RemoteCredentialError, RemoteCredentialStore};
use crate::remote_browser_credential::validate_secret;

pub const TEST_PROFILE: &str = "horizon-web-tests";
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
            if !self.web_test_grant && self.test_session_occupied()? {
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
