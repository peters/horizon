//! An explicit capacity check. Nothing here creates a session, uploads an app or reserves a slot.

use std::{
    sync::Arc,
    sync::mpsc::{self, TryRecvError},
    time::Instant,
};

use browserctl_core::remote::{RemoteAuthentication, RemoteBrowserConfig, RemoteProviderProfile};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    CredentialWorkbench, PreparedUsage, ProviderUsage, REQUEST_TIMEOUT, RemoteCredentialError, UsageAdapter,
    UsageError, fetch_usage, spawn_usage_worker,
};

mod mobile;
#[cfg(unix)]
pub(crate) const APP_API: &str = mobile::API;

#[cfg(unix)]
pub(crate) fn app_account(
    credentials: &CredentialWorkbench,
) -> Result<crate::remote_browser_credential::ProviderAuthorization, Access> {
    let account = mobile::for_host(credentials)?.authorization()?;
    if !UsageAdapter::Browserstack.authorizes_origin(account.origin()) {
        return Err(Access::Unsupported);
    }
    Ok(account)
}

#[cfg(unix)]
pub(crate) fn app_capacity(
    authorization: &crate::remote_browser_credential::ProviderAuthorization,
) -> Result<Capacity, Access> {
    let usage = fetch_usage(
        UsageAdapter::Browserstack,
        &Product::AppAutomate.endpoint(),
        authorization.header_value(),
    )?;
    Ok(Capacity::from(usage))
}
#[cfg(test)]
mod tests;

/// Separate products may have different accounts and quotas.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Product {
    Automate,
    AppAutomate,
}

impl Product {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Automate => "Automate · Websites",
            Self::AppAutomate => "App Automate · iPhone and Android apps",
        }
    }

    fn endpoint(self) -> String {
        match self {
            Self::Automate => UsageAdapter::Browserstack.endpoint(),
            Self::AppAutomate => format!("{}/plan.json", mobile::API),
        }
    }
}

/// A missing account is different from an account that has no free slots.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    NotConnected,
    CredentialsMissing,
    Locked,
    StoreUnavailable,
    Denied,
    Unsupported,
    Unknown,
    NoCapacity,
    Busy,
    Available,
}

impl From<UsageError> for Access {
    fn from(value: UsageError) -> Self {
        match value {
            UsageError::Unsupported => Self::Unsupported,
            UsageError::Credentials => Self::CredentialsMissing,
            UsageError::AccessDenied => Self::Denied,
            UsageError::Unavailable | UsageError::InvalidResponse => Self::Unknown,
        }
    }
}

impl From<RemoteCredentialError> for Access {
    fn from(value: RemoteCredentialError) -> Self {
        match value {
            RemoteCredentialError::Locked => Self::Locked,
            RemoteCredentialError::StoreUnavailable => Self::StoreUnavailable,
            RemoteCredentialError::Checking | RemoteCredentialError::Platform { .. } => Self::Unknown,
            _ => Self::CredentialsMissing,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub running: u64,
    pub allowed: u64,
    pub queued: u64,
}

impl From<ProviderUsage> for Capacity {
    fn from(usage: ProviderUsage) -> Self {
        Self {
            running: usage.running,
            allowed: usage.allowed,
            queued: usage.queued,
        }
    }
}

impl Capacity {
    pub(crate) fn access(self) -> Access {
        if self.allowed == 0 {
            Access::NoCapacity
        } else if self.running >= self.allowed || self.queued > 0 {
            Access::Busy
        } else {
            Access::Available
        }
    }
}

/// A profile alias and counts only. No account identifiers, target URLs or driver text.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TestAccess {
    pub product: Product,
    pub profile: Option<String>,
    pub access: Access,
    pub capacity: Option<Capacity>,
    /// Configured web targets for this profile. Device availability is checked separately.
    pub web_targets: usize,
}

impl TestAccess {
    #[must_use]
    pub fn next_step(&self) -> &'static str {
        match self.access {
            Access::NotConnected => "Connect an account on the computer that runs the test.",
            Access::CredentialsMissing => "Give the test computer access to the selected account.",
            Access::Locked => {
                "Unlock the credential store (browser_credentials unlock, horizon browser-credentials unlock, or Settings > Browsers), then check again."
            }
            Access::StoreUnavailable => "Choose a store available on the test computer.",
            Access::Denied => "Check that this account can use this product.",
            Access::Unsupported => "Check the provider and its service address.",
            Access::Unknown => "Check again. Capacity could not be verified.",
            Access::NoCapacity => "Choose an account with test capacity.",
            Access::Busy => "Wait for a free slot, then check again.",
            Access::Available if self.product == Product::AppAutomate => {
                "Check the build, test environment and device. Ask before upload or use."
            }
            Access::Available if self.web_targets == 0 => "Choose a web device for this account.",
            Access::Available => "Check the web target and ask before starting a session.",
        }
    }

    fn finish(&mut self, result: Result<ProviderUsage, Access>) {
        match result {
            Ok(usage) => {
                let counts = Capacity::from(usage);
                self.capacity = Some(counts);
                self.access = counts.access();
            }
            Err(error) => {
                self.capacity = None;
                self.access = error;
            }
        }
    }
}

type Reply = Result<ProviderUsage, Access>;

/// A single, non-blocking check bound to one credential revision.
pub struct TestCheck {
    rows: Vec<TestAccess>,
    active: Arc<()>,
    pending: Vec<(usize, mpsc::Receiver<Reply>)>,
    started: Instant,
    generation: u64,
    config: RemoteBrowserConfig,
}

impl TestCheck {
    /// Only call on a user or authorized agent request. The app account is
    /// independent of the web profiles, including when both use the same provider.
    #[must_use]
    pub fn start(config: &RemoteBrowserConfig, credentials: &CredentialWorkbench) -> Self {
        Self::with_app(config, credentials, mobile::for_host(credentials))
    }

    fn with_app(
        config: &RemoteBrowserConfig,
        credentials: &CredentialWorkbench,
        app: Result<PreparedUsage, Access>,
    ) -> Self {
        let mut check = Self::empty(config, credentials);
        for (name, profile) in &config.providers {
            if UsageAdapter::for_profile(profile).is_none() {
                continue;
            }
            let targets = config
                .targets
                .values()
                .filter(|target| target.provider == *name)
                .count();
            let prepared = prepare_web(profile, credentials);
            check.add(Product::Automate, Some(name.clone()), targets, prepared);
        }
        if check.rows.is_empty() {
            check.add(Product::Automate, None, 0, Err(Access::NotConnected));
        }
        check.add(Product::AppAutomate, None, 0, app);
        check
    }

    #[must_use]
    pub fn rows(&self) -> &[TestAccess] {
        &self.rows
    }

    fn empty(config: &RemoteBrowserConfig, credentials: &CredentialWorkbench) -> Self {
        Self {
            rows: Vec::new(),
            active: Arc::new(()),
            pending: Vec::new(),
            started: Instant::now(),
            generation: credentials.generation(),
            config: config.clone(),
        }
    }

    /// Validate within the originating host. A caller that switches hosts must discard the check.
    #[must_use]
    pub fn matches(&self, config: &RemoteBrowserConfig, credentials: &CredentialWorkbench) -> bool {
        self.generation == credentials.generation() && self.config == *config
    }

    fn add(
        &mut self,
        product: Product,
        profile: Option<String>,
        web_targets: usize,
        prepared: Result<PreparedUsage, Access>,
    ) {
        let index = self.rows.len();
        self.rows.push(TestAccess {
            product,
            profile,
            access: Access::Unknown,
            capacity: None,
            web_targets,
        });
        let mut prepared = match prepared {
            Err(error) => {
                self.rows[index].access = error;
                return;
            }
            Ok(prepared) => prepared,
        };
        let (sender, receiver) = mpsc::sync_channel(1);
        let active = Arc::downgrade(&self.active);
        let started = self.started;
        let task = move || {
            let result = read_plan(product, &mut prepared, |adapter, url, header| {
                // An unlock prompt can outlive the check or its host.
                if active.upgrade().is_none() || started.elapsed() >= REQUEST_TIMEOUT {
                    return Err(UsageError::Unavailable);
                }
                fetch_usage(adapter, url, header)
            });
            if started.elapsed() < REQUEST_TIMEOUT {
                let _ = sender.send(result);
            }
        };
        if spawn_usage_worker(task).is_ok() {
            self.pending.push((index, receiver));
        }
    }

    // Reserve time for the home settings reply. Pending products already
    // carry Unknown and must not hide an answer from the other product.
    pub(crate) fn ready_for_home(&mut self, remaining: std::time::Duration) -> bool {
        self.poll() || remaining <= std::time::Duration::from_secs(2)
    }

    /// Returns true when every product answered or reached the shared time limit.
    pub fn poll(&mut self) -> bool {
        let expired = self.started.elapsed() >= REQUEST_TIMEOUT;
        self.pending.retain(|(index, receiver)| {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) if !expired => return true,
                Err(_) => Err(Access::Unknown),
            };
            self.rows[*index].finish(result);
            false
        });
        self.pending.is_empty()
    }
}

fn prepare_web(profile: &RemoteProviderProfile, credentials: &CredentialWorkbench) -> Result<PreparedUsage, Access> {
    let adapter = UsageAdapter::for_profile(profile).ok_or(Access::Unsupported)?;
    if !adapter.authorizes_origin(&profile.endpoint.origin()) {
        return Err(Access::Unsupported);
    }
    PreparedUsage::new(profile, credentials).map_err(Into::into)
}

fn read_plan(
    product: Product,
    prepared: &mut PreparedUsage,
    fetch: impl FnOnce(UsageAdapter, &str, &str) -> Result<ProviderUsage, UsageError>,
) -> Reply {
    let profile = &prepared.profile;
    let adapter = UsageAdapter::for_profile(profile).ok_or(Access::Unsupported)?;
    if !adapter.authorizes_origin(&profile.endpoint.origin()) {
        return Err(Access::Unsupported);
    }
    if product == Product::AppAutomate && !matches!(profile.authentication, RemoteAuthentication::Basic { .. }) {
        return Err(Access::CredentialsMissing);
    }
    let authorization = prepared.resolve()?;
    if !adapter.authorizes_origin(authorization.origin()) {
        return Err(Access::Unsupported);
    }
    fetch(adapter, &product.endpoint(), authorization.header_value()).map_err(Into::into)
}
