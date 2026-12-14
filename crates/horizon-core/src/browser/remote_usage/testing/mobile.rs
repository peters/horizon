//! The mobile skill's existing host-side account is opt-in through its
//! two documented variables. Never reuse an arbitrary web profile for apps.
use browserctl_core::remote::{
    ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
    RemoteAuthentication, RemoteProviderProfile, RemoteSessionLimits,
};
use zeroize::Zeroizing;

use super::{Access, PreparedUsage};
use crate::remote_browser_credential::{CredentialLocator, RemoteCredentialStore, SessionCredentialStore};

use crate::remote_browser_credential::test_access::TEST_HUB as HUB;
pub(super) const API: &str = "https://api-cloud.browserstack.com/app-automate";

pub(super) fn for_host(credentials: &super::CredentialWorkbench) -> Result<PreparedUsage, Access> {
    if let Some(account) = credentials.app_test_account() {
        return prepare_pair(&account.user, &account.key);
    }
    prepare()
}

pub(super) fn prepare() -> Result<PreparedUsage, Access> {
    let get = |key| std::env::var_os(key).map(|value| Zeroizing::new(value.into_encoded_bytes()));
    let name = get("BROWSERSTACK_USERNAME");
    let key = get("BROWSERSTACK_ACCESS_KEY");
    if name.is_none() && key.is_none() {
        return Err(Access::NotConnected);
    }
    for (variable, expected) in [("HORIZON_MOBILE_API", API), ("HORIZON_MOBILE_HUB", HUB)] {
        if std::env::var_os(variable).is_some_and(|value| !value.is_empty() && value != expected) {
            return Err(Access::Unsupported);
        }
    }
    let (Some(name), Some(key)) = (name, key) else {
        return Err(Access::CredentialsMissing);
    };
    prepare_pair(&name, &key)
}

pub(super) fn prepare_pair(name: &[u8], key: &[u8]) -> Result<PreparedUsage, Access> {
    let username_ref = CredentialReference::from("mobile.user");
    let password_ref = CredentialReference::from("mobile.key");
    let binding = CredentialBinding {
        store: CredentialStoreKind::Session,
        slot: None,
    };
    let endpoint = ControlEndpoint::parse(HUB).map_err(|_| Access::Unsupported)?;
    let mut memory = SessionCredentialStore::new();
    for (reference, value) in [(&username_ref, name), (&password_ref, key)] {
        let locator = CredentialLocator::new(&endpoint, reference, &binding);
        memory.put(&locator, value)?;
    }
    let profile = RemoteProviderProfile {
        adapter: RemoteAdapterKind::Browserstack,
        endpoint,
        credential_bindings: [(username_ref.clone(), binding.clone()), (password_ref.clone(), binding)].into(),
        authentication: RemoteAuthentication::Basic {
            username_ref,
            password_ref,
        },
        limits: RemoteSessionLimits::default(),
    };
    Ok(PreparedUsage {
        profile,
        memory,
        keychain: None,
    })
}
