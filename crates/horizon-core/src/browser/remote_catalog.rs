//! Account-bound discovery without credential-store or network work on the render thread.
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use super::remote_usage::PreparedUsage;
use crate::remote_browser_credential::{
    CredentialLookup, CredentialWorkbench, ResolveError, os_store_references, test_access::TEST_PROFILE,
};
pub use browserctl_core::provider_catalog::{
    CatalogCache, CatalogDevice, CatalogError, CatalogPage, CatalogQuery, target_provider,
};
use browserctl_core::{
    provider_catalog,
    remote::{RemoteAdapterKind, RemoteBrowserConfig, RemoteProviderProfile},
};

const MAX_CREDENTIAL_ERRORS: usize = 32;

struct CatalogLookup {
    generation: u64,
    profile: RemoteProviderProfile,
    failure: Arc<OnceLock<ResolveError>>,
}

/// The cache reports a typed error without the lookup location. Give each
/// attempt its own slot so a late worker cannot overwrite another lookup.
#[derive(Default)]
pub struct CatalogCredentialErrors {
    entries: BTreeMap<String, CatalogLookup>,
}

impl CatalogCredentialErrors {
    fn begin(
        &mut self,
        provider: &str,
        generation: u64,
        profile: &RemoteProviderProfile,
    ) -> Arc<OnceLock<ResolveError>> {
        self.entries.retain(|_, entry| entry.generation == generation);
        if self.entries.len() >= MAX_CREDENTIAL_ERRORS && !self.entries.contains_key(provider) {
            self.entries.pop_first();
        }
        let failure = Arc::new(OnceLock::new());
        self.entries.insert(
            provider.to_owned(),
            CatalogLookup {
                generation,
                profile: profile.clone(),
                failure: Arc::clone(&failure),
            },
        );
        failure
    }

    fn get(&self, provider: &str, generation: u64, profile: &RemoteProviderProfile) -> Option<&ResolveError> {
        self.entries
            .get(provider)
            .filter(|entry| entry.generation == generation && entry.profile == *profile)
            .and_then(|entry| entry.failure.get())
    }
}

pub fn refresh(
    cache: &mut CatalogCache,
    name: &str,
    profile: &RemoteProviderProfile,
    credentials: &CredentialWorkbench,
) {
    refresh_with_details(
        cache,
        &mut CatalogCredentialErrors::default(),
        name,
        profile,
        credentials,
    );
}

pub fn refresh_with_details(
    cache: &mut CatalogCache,
    details: &mut CatalogCredentialErrors,
    name: &str,
    profile: &RemoteProviderProfile,
    credentials: &CredentialWorkbench,
) {
    let generation = credentials.generation();
    cache.invalidate_credentials(generation);
    if !cache.needs_refresh(name, profile) {
        return;
    }
    let failure = details.begin(name, generation, profile);
    let prepared = PreparedUsage::prepare_detailed(profile, credentials);
    start(cache, failure, name, profile, prepared);
}

/// Format a catalog error for public MCP/CLI responses, naming where
/// credentials were looked up when credential resolution failed or timed out,
/// and noting `horizon-web-tests` when a separate `BrowserStack` profile fails
/// while the managed Connections grant is active.
#[must_use]
pub fn format_error(
    provider: &str,
    profile: &RemoteProviderProfile,
    credentials: &CredentialWorkbench,
    remote: &RemoteBrowserConfig,
    details: &CatalogCredentialErrors,
    error: CatalogError,
) -> String {
    let has_connected_web_test = profile.adapter == RemoteAdapterKind::Browserstack
        && provider != TEST_PROFILE
        && credentials.web_test_ready(remote);

    match error {
        CatalogError::Credentials => {
            let mut message = match details.get(provider, credentials.generation(), profile) {
                Some(detail) => format!("provider_catalog_credentials: provider `{provider}` {detail}"),
                None => error.to_string(),
            };
            if has_connected_web_test {
                let _ = write!(
                    message,
                    "; BrowserStack Automate is connected on provider `{TEST_PROFILE}`"
                );
            }
            message
        }
        CatalogError::CredentialsTimedOut => {
            let lookup = os_store_references(profile)
                .into_iter()
                .next()
                .map(|reference| CredentialLookup::for_profile(profile, &reference));
            let mut message = match lookup {
                Some(lookup) => format!(
                    "provider_catalog_credentials_timed_out: the credential store did not answer in time for provider `{provider}` ({lookup})"
                ),
                None => error.to_string(),
            };
            if has_connected_web_test {
                let _ = write!(
                    message,
                    "; BrowserStack Automate is connected on provider `{TEST_PROFILE}`"
                );
            }
            message
        }
        _ => error.to_string(),
    }
}

fn start(
    cache: &mut CatalogCache,
    failure: Arc<OnceLock<ResolveError>>,
    name: &str,
    profile: &RemoteProviderProfile,
    prepared: Result<PreparedUsage, ResolveError>,
) {
    let provider = name.to_owned();
    let cloned = profile.clone();
    cache.start(name, profile, move |progress| {
        provider_catalog::validate_provider(&cloned)?;
        // An OS keychain read happens here, inside the credential stage's budget.
        let authorization = match prepared.and_then(PreparedUsage::authorization_detailed) {
            Ok(authorization) => authorization,
            Err(error) => {
                let _ = failure.set(error);
                return Err(CatalogError::Credentials);
            }
        };
        provider_catalog::fetch(&provider, &cloned, authorization.header_value(), progress)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_browser_credential::FakeCredentialStore;
    use browserctl_core::provider_catalog::CatalogStage;
    use std::{sync::mpsc::channel, time::Duration};

    #[test]
    fn a_blocked_keychain_read_is_shared_then_reported_as_a_credential_stall() {
        let profile: RemoteProviderProfile = serde_json::from_str(
            r#"{"adapter":"browserstack","endpoint":"https://hub-cloud.browserstack.com/wd/hub",
                "authentication":{"kind":"bearer","token_ref":"key"},
                "credential_bindings":{"key":{"store":"os_keychain","slot":"fixture"}}}"#,
        )
        .unwrap();
        let credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let (entered, reading) = channel();
        let (release, resume) = channel::<()>();
        let prepared = PreparedUsage::new(&profile, &credentials)
            .unwrap()
            .with_keychain(Box::new(move || {
                entered.send(()).unwrap();
                let _ = resume.recv();
                Ok(Box::new(FakeCredentialStore::new()))
            }));
        let mut cache = CatalogCache::default();
        start(&mut cache, Arc::default(), "account", &profile, Ok(prepared));
        reading.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(cache.stage("account"), Some(CatalogStage::Credentials));
        let query = CatalogQuery {
            provider: "account".into(),
            ..Default::default()
        };
        for _ in 0..5 {
            refresh(&mut cache, "account", &profile, &credentials);
            assert!(matches!(cache.page(&profile, &query), Ok(None)), "the read is shared");
        }
        cache.advance_clock(Duration::from_secs(10));
        refresh(&mut cache, "account", &profile, &credentials);
        assert!(matches!(
            cache.page(&profile, &query),
            Err(CatalogError::CredentialsTimedOut)
        ));
        release.send(()).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        // The late answer replaces the stall once it arrives.
        while !matches!(cache.page(&profile, &query), Err(CatalogError::Credentials)) {
            cache.poll();
            assert!(std::time::Instant::now() < end, "released read did not finish");
            std::thread::yield_now();
        }
        assert_eq!(cache.stage("account"), None);
    }

    #[test]
    fn late_catalog_failure_cannot_replace_the_current_lookup() {
        use crate::remote_browser_credential::RemoteCredentialError;
        let profile: RemoteProviderProfile = serde_json::from_str(
            r#"{"adapter":"browserstack","endpoint":"https://hub-cloud.browserstack.com/wd/hub",
                "authentication":{"kind":"bearer","token_ref":"key"},
                "credential_bindings":{"key":{"store":"os_keychain","slot":"fixture"}}}"#,
        )
        .expect("profile");
        let failure = |error| ResolveError::for_profile(&profile, &"key".into(), error);
        let mut details = CatalogCredentialErrors::default();
        let old_account = details.begin("account", 0, &profile);
        let previous_attempt = details.begin("account", 1, &profile);
        let current = details.begin("account", 1, &profile);
        current.set(failure(RemoteCredentialError::Locked)).expect("current");
        previous_attempt
            .set(failure(RemoteCredentialError::Missing))
            .expect("retry");
        old_account
            .set(failure(RemoteCredentialError::StoreUnavailable))
            .expect("old");
        assert!(details.get("account", 0, &profile).is_none());
        assert_eq!(
            details.get("account", 1, &profile).map(|detail| &detail.error),
            Some(&RemoteCredentialError::Locked)
        );
    }

    #[test]
    fn credential_errors_name_lookup_location_and_connected_web_profile() {
        use crate::remote_browser_credential::test_access::{TestAccount, TestScope};
        use zeroize::Zeroizing;

        let profile: RemoteProviderProfile = serde_json::from_str(
            r#"{"adapter":"browserstack","endpoint":"https://hub-cloud.browserstack.com/wd/hub",
                "authentication":{"kind":"basic","username_ref":"user","password_ref":"key"},
                "credential_bindings":{
                    "user":{"store":"os_keychain","slot":"remote-browser/browserstack/user"},
                    "key":{"store":"os_keychain","slot":"remote-browser/browserstack/key"}
                }}"#,
        )
        .expect("profile");
        let mut remote = RemoteBrowserConfig::default();
        remote.providers.insert("browserstack".into(), profile.clone());
        let mut credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let mut details = CatalogCredentialErrors::default();
        let mut locked = FakeCredentialStore::new();
        locked.lock();
        let prepared = PreparedUsage::prepare_detailed(&profile, &credentials)
            .expect("defer os keychain")
            .with_keychain(Box::new(move || Ok(Box::new(locked))));
        let mut cache = CatalogCache::default();
        start(
            &mut cache,
            details.begin("browserstack", credentials.generation(), &profile),
            "browserstack",
            &profile,
            Ok(prepared),
        );
        let query = CatalogQuery {
            provider: "browserstack".into(),
            ..Default::default()
        };
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let error = loop {
            cache.poll();
            if let Err(error) = cache.page(&profile, &query) {
                break error;
            }
            assert!(std::time::Instant::now() < end, "keychain failure did not finish");
            std::thread::yield_now();
        };
        assert_eq!(error, CatalogError::Credentials);
        let formatted = format_error("browserstack", &profile, &credentials, &remote, &details, error);
        assert!(formatted.starts_with("provider_catalog_credentials:"), "{formatted}");
        assert!(
            formatted.contains("OS credential store, slot `remote-browser/browserstack/user`"),
            "{formatted}"
        );
        assert!(formatted.contains("credential store is locked"), "{formatted}");
        assert!(!formatted.contains(TEST_PROFILE), "{formatted}");

        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        credentials
            .connect_tests(&mut remote, TestScope::Websites, pair)
            .expect("connect");
        let detail = PreparedUsage::prepare_detailed(&profile, &credentials)
            .expect("os keychain")
            .with_keychain(Box::new(|| {
                Err(crate::remote_browser_credential::RemoteCredentialError::StoreUnavailable)
            }))
            .authorization_detailed()
            .expect_err("unavailable");
        details
            .begin("browserstack", credentials.generation(), &profile)
            .set(detail)
            .expect("record the new failure");
        let with_hint = format_error(
            "browserstack",
            &profile,
            &credentials,
            &remote,
            &details,
            CatalogError::Credentials,
        );
        assert!(
            with_hint.contains("OS credential store, slot `remote-browser/browserstack/user`"),
            "{with_hint}"
        );
        assert!(
            with_hint.contains("no OS credential store is available on this computer"),
            "{with_hint}"
        );
        assert!(
            with_hint.contains(&format!(
                "BrowserStack Automate is connected on provider `{TEST_PROFILE}`"
            )),
            "{with_hint}"
        );
        assert!(!with_hint.contains("synthetic-"), "{with_hint}");
    }
}
