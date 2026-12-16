//! Provider-wide capacity snapshots. Informational only: allocation is authoritative.
pub mod testing;

use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use browserctl_core::remote::{
    CredentialReference, CredentialStoreKind, RemoteAdapterKind, RemoteBrowserConfig, RemoteProviderProfile,
};

use crate::remote_browser_credential::{
    CredentialLocator, CredentialStores, CredentialWorkbench, KeyringCredentialStore, ProviderAuthorization,
    RemoteCredentialError, RemoteCredentialStore, ResolveError, Sealed, SecretSink, SessionCredentialStore,
    StoreOpener, os_store_references, resolve_authorization, test_access::TEST_PROFILE,
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_USAGE_WORKERS: usize = 32;
static USAGE_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct UsageWorkerPermit<'a>(&'a AtomicUsize);
impl<'a> UsageWorkerPermit<'a> {
    fn acquire(counter: &'a AtomicUsize) -> Option<Self> {
        counter
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_USAGE_WORKERS).then(|| count + 1)
            })
            .ok()
            .map(|_| Self(counter))
    }
}
impl Drop for UsageWorkerPermit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub use browserctl_core::provider_usage::{ProviderUsage, UsageError};
use browserctl_core::provider_usage::{UsageAdapter, fetch_usage};

fn spawn_usage_worker(task: impl FnOnce() + Send + 'static) -> Result<(), UsageError> {
    let permit = UsageWorkerPermit::acquire(&USAGE_WORKERS).ok_or(UsageError::Unavailable)?;
    // Native credential reads may outlive the caller's deadline. Retain the permit
    // until the worker exits, without holding the allocation store lock.
    let run = move || {
        let _permit = permit;
        task();
    };
    std::thread::Builder::new()
        .name("remote-usage".into())
        .spawn(run)
        .map(|_| ())
        .map_err(|_| UsageError::Unavailable)
}

type UsageReply = Result<(ProviderUsage, Instant), UsageFetchError>;

/// One configured provider's last successful snapshot and bounded refresh worker.
#[derive(Default)]
pub struct ProviderUsageMonitor {
    profile: Option<RemoteProviderProfile>,
    credential_generation: Option<u64>,
    pending: Option<Receiver<UsageReply>>,
    last_attempt: Option<Instant>,
    pub sample: Option<(ProviderUsage, Instant)>,
    pub error: Option<UsageError>,
    credential_error: Option<ResolveError>,
}

impl ProviderUsageMonitor {
    #[must_use]
    pub fn supported(profile: &RemoteProviderProfile) -> bool {
        UsageAdapter::for_profile(profile).is_some()
    }

    #[must_use]
    pub fn refreshing(&self) -> bool {
        self.pending.is_some()
    }

    #[must_use]
    pub fn next_refresh_in(&self) -> Duration {
        self.last_attempt
            .map_or(Duration::ZERO, |at| REFRESH_INTERVAL.saturating_sub(at.elapsed()))
    }

    /// Detailed error text for this monitor, naming where credentials were
    /// looked up when a credential failure occurred.
    #[must_use]
    pub fn error_message(&self) -> Option<String> {
        match (self.error, &self.credential_error) {
            (Some(UsageError::Credentials), Some(detail)) => Some(format!(
                "Shared usage requires available provider credentials ({detail})."
            )),
            (Some(error), _) => Some(error.to_string()),
            (None, _) => None,
        }
    }

    /// Detailed error text for `name`, noting when `BrowserStack` Automate is
    /// already connected on the managed `horizon-web-tests` profile.
    #[must_use]
    pub fn error_message_for(
        &self,
        name: &str,
        profile: &RemoteProviderProfile,
        remote: &RemoteBrowserConfig,
        credentials: &CredentialWorkbench,
    ) -> Option<String> {
        let mut message = self.error_message()?;
        if self.error == Some(UsageError::Credentials)
            && profile.adapter == RemoteAdapterKind::Browserstack
            && name != TEST_PROFILE
            && credentials.web_test_ready(remote)
        {
            let _ = write!(
                message,
                " BrowserStack Automate is connected on provider `{TEST_PROFILE}`."
            );
        }
        Some(message)
    }

    /// Called by active usage consumers. Network and OS-store reads run
    /// off the render thread. A changed profile or credential generation drops
    /// results from the old binding.
    pub fn update(&mut self, profile: &RemoteProviderProfile, credentials: &CredentialWorkbench, force: bool) {
        self.poll(profile, credentials);
        if self.refreshing() || (!force && self.last_attempt.is_some_and(|at| at.elapsed() < REFRESH_INTERVAL)) {
            return;
        }
        self.last_attempt = Some(Instant::now());
        let Some(adapter) = UsageAdapter::for_profile(profile) else {
            self.error = Some(UsageError::Unsupported);
            self.credential_error = None;
            return;
        };
        let prepared = match PreparedUsage::prepare_detailed(profile, credentials) {
            Ok(prepared) => prepared,
            Err(detail) => {
                self.error = Some(UsageError::Credentials);
                self.credential_error = Some(detail);
                return;
            }
        };
        let (sender, receiver) = channel();
        match spawn_usage_worker(move || {
            let _ = sender.send(prepared.fetch_detailed(adapter).map(|usage| (usage, Instant::now())));
        }) {
            Ok(()) => self.pending = Some(receiver),
            Err(error) => {
                self.error = Some(error);
                self.credential_error = None;
            }
        }
    }

    /// The deadline path must also discard answers for an old account, without
    /// starting another request.
    pub fn poll(&mut self, profile: &RemoteProviderProfile, credentials: &CredentialWorkbench) {
        let generation = credentials.generation();
        if self.profile.as_ref() != Some(profile) || self.credential_generation.is_some_and(|seen| seen != generation) {
            *self = Self::default();
            self.profile = Some(profile.clone());
        }
        self.credential_generation = Some(generation);
        self.poll_pending();
    }

    fn poll_pending(&mut self) {
        let Some(pending) = &self.pending else { return };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) if self.last_attempt.is_none_or(|at| at.elapsed() < REQUEST_TIMEOUT) => return,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                Err(UsageFetchError::Usage(UsageError::Unavailable))
            }
        };
        self.pending = None;
        match result {
            Ok(sample) => {
                self.sample = Some(sample);
                self.error = None;
                self.credential_error = None;
            }
            Err(UsageFetchError::Credential(detail)) => {
                self.error = Some(UsageError::Credentials);
                self.credential_error = Some(detail);
            }
            Err(UsageFetchError::Usage(error)) => {
                self.error = Some(error);
                self.credential_error = None;
            }
        }
    }
}

#[derive(Debug)]
enum UsageFetchError {
    Credential(ResolveError),
    Usage(UsageError),
}

pub(super) struct PreparedUsage {
    profile: RemoteProviderProfile,
    memory: SessionCredentialStore,
    keychain: Option<StoreOpener>,
}

impl PreparedUsage {
    pub(super) fn new(profile: &RemoteProviderProfile, credentials: &CredentialWorkbench) -> Result<Self, UsageError> {
        Self::prepare_detailed(profile, credentials).map_err(|_| UsageError::Credentials)
    }

    pub(super) fn prepare_detailed(
        profile: &RemoteProviderProfile,
        credentials: &CredentialWorkbench,
    ) -> Result<Self, ResolveError> {
        let mut snapshot = Self {
            profile: profile.clone(),
            memory: SessionCredentialStore::new(),
            keychain: None,
        };
        // Copy only this provider's in-memory credentials. OS-store access uses
        // an independent connection on the worker, never the allocation store.
        for reference in profile.authentication.references() {
            let Some(binding) = profile.credential_bindings.get(reference) else {
                return Err(ResolveError::for_profile(
                    profile,
                    reference,
                    RemoteCredentialError::Missing,
                ));
            };
            let store: &dyn RemoteCredentialStore = match binding.store {
                CredentialStoreKind::Session => credentials.session_store(),
                CredentialStoreKind::Environment => credentials.environment_store(),
                CredentialStoreKind::OsKeychain => {
                    snapshot.keychain = Some(Box::new(|| {
                        KeyringCredentialStore::open()
                            .map(|store| Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
                    }));
                    continue;
                }
            };
            let locator = CredentialLocator::new(&profile.endpoint, reference, binding);
            store
                .with_secret(
                    &locator,
                    &mut SnapshotSink {
                        memory: &mut snapshot.memory,
                        locator: &locator,
                    },
                )
                .map_err(|error| ResolveError::for_profile(profile, reference, error))?;
        }
        Ok(snapshot)
    }

    #[cfg(test)]
    pub(super) fn with_keychain(mut self, opener: StoreOpener) -> Self {
        self.keychain = Some(opener);
        self
    }

    pub(super) fn authorization(self) -> Result<ProviderAuthorization, UsageError> {
        self.authorization_detailed().map_err(|_| UsageError::Credentials)
    }

    pub(super) fn authorization_detailed(mut self) -> Result<ProviderAuthorization, ResolveError> {
        self.resolve_detailed()
    }

    fn resolve(&mut self) -> Result<ProviderAuthorization, RemoteCredentialError> {
        self.resolve_detailed().map_err(|failure| failure.error)
    }

    fn resolve_detailed(&mut self) -> Result<ProviderAuthorization, ResolveError> {
        let keychain = match self.keychain.take().map(|open| open()).transpose() {
            Ok(keychain) => keychain,
            Err(error) => {
                let reference = os_store_references(&self.profile)
                    .into_iter()
                    .next()
                    .or_else(|| self.profile.authentication.references().into_iter().next().cloned())
                    .unwrap_or_else(|| CredentialReference::from("credentials"));
                return Err(ResolveError::for_profile(&self.profile, &reference, error));
            }
        };
        resolve_authorization(
            &self.profile,
            &CredentialStores {
                session: &self.memory,
                // Both sources were captured by reference. Preserve the binding
                // so validation errors still identify the original store.
                environment: Some(&self.memory),
                os_keychain: keychain.as_deref().map(|store| -> &dyn RemoteCredentialStore { store }),
            },
        )?
        .ok_or_else(|| {
            let reference = self
                .profile
                .authentication
                .references()
                .into_iter()
                .next()
                .cloned()
                .unwrap_or_else(|| CredentialReference::from("credentials"));
            ResolveError::for_profile(&self.profile, &reference, RemoteCredentialError::Missing)
        })
    }

    #[cfg(test)]
    fn fetch(self, adapter: UsageAdapter) -> Result<ProviderUsage, UsageError> {
        self.fetch_detailed(adapter).map_err(|failure| match failure {
            UsageFetchError::Credential(_) => UsageError::Credentials,
            UsageFetchError::Usage(error) => error,
        })
    }

    fn fetch_detailed(self, adapter: UsageAdapter) -> Result<ProviderUsage, UsageFetchError> {
        if !adapter.authorizes_origin(&self.profile.endpoint.origin()) {
            return Err(UsageFetchError::Usage(UsageError::Unsupported));
        }
        let authorization = self.authorization_detailed().map_err(UsageFetchError::Credential)?;
        if !adapter.authorizes_origin(authorization.origin()) {
            return Err(UsageFetchError::Usage(UsageError::Credentials));
        }
        // Only explicitly trusted provider hubs may delegate their credentials
        // to this fixed provider API. Redirects never extend that authorization.
        fetch_usage(adapter, &adapter.endpoint(), authorization.header_value()).map_err(UsageFetchError::Usage)
    }
}

struct SnapshotSink<'a> {
    memory: &'a mut SessionCredentialStore,
    locator: &'a CredentialLocator,
}
impl Sealed for SnapshotSink<'_> {}
impl SecretSink for SnapshotSink<'_> {
    fn accept(&mut self, bytes: &[u8]) -> Result<(), RemoteCredentialError> {
        self.memory.put(self.locator, bytes)
    }
}

#[cfg(test)]
mod tests;
