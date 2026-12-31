//! Credential entry state for the settings UI: synchronous session-only
//! values, and OS-store operations run on a worker thread so a locked store
//! or an unlock prompt never stalls the render loop.

pub mod test_access;
mod unlock;

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use browserctl_core::remote::{CredentialReference, CredentialStoreKind, RemoteBrowserConfig, RemoteProviderProfile};

use zeroize::Zeroizing;

pub use unlock::{StoreUnlocker, UnlockState};

use super::secret_service_dbus::ServiceOwnerChange;
use super::{
    CredentialLocator, CredentialReadiness, CredentialState, CredentialStores, EnvironmentCredentialStore,
    KeyringCredentialStore, RemoteCredentialError, RemoteCredentialStore, Sealed, SecretSink, SessionCredentialStore,
    UnlockOutcome, readiness,
};
use crate::background_work::BackgroundWork;
use crate::named_secrets::test_grants::Grants;

/// Boxed store the worker thread owns; the allocation path borrows it later.
pub type SharedStore = Arc<Mutex<Box<dyn RemoteCredentialStore + Send>>>;

/// How the worker obtains the OS store. Injectable so tests use the fake.
pub type StoreOpener = Box<dyn FnOnce() -> Result<Box<dyn RemoteCredentialStore + Send>, RemoteCredentialError> + Send>;

/// Whether the OS store can be used right now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeychainState {
    Opening,
    Available,
    Unavailable(RemoteCredentialError),
}

/// Value-free outcome of one store operation, for the UI to show once. The
/// attempted operation is kept on failure too, so a failed delete is never
/// described as a failed save.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkbenchNotice {
    pub provider: String,
    pub reference: CredentialReference,
    /// The destination the operation went to (see [`credential_destination`]),
    /// so a row whose binding changed while an operation was pending does
    /// not show that operation's outcome as its own.
    pub destination: String,
    pub kind: NoticeKind,
    pub error: Option<RemoteCredentialError>,
}

impl WorkbenchNotice {
    fn new(row: &Row, kind: NoticeKind, result: Result<(), RemoteCredentialError>) -> Self {
        Self {
            provider: row.provider.clone(),
            reference: row.reference.clone(),
            destination: row.destination.clone(),
            kind,
            error: result.err(),
        }
    }
}

/// Where a value for `reference` would go: the endpoint origin plus the
/// binding's store and slot (`origin|store|slot`), or `origin|unbound`. The
/// settings UI keys its drafts and matches notices by this string.
#[must_use]
pub fn credential_destination(profile: &RemoteProviderProfile, reference: &CredentialReference) -> String {
    profile.credential_bindings.get(reference).map_or_else(
        || format!("{}|unbound", profile.endpoint.origin()),
        |binding| {
            format!(
                "{}|{:?}|{}",
                profile.endpoint.origin(),
                binding.store,
                binding.slot.as_deref().unwrap_or_default()
            )
        },
    )
}

/// The operation a notice reports on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeKind {
    SessionValueSet,
    SessionValueCleared,
    StoredInKeychain,
    DeletedFromKeychain,
}

/// How the OS store addresses an item: endpoint origin plus slot. Two
/// Longest time that a cached presence stands before the store is asked again.
const REVALIDATE_AFTER: Duration = Duration::from_secs(10);

/// references bound to one slot are one item, so presence is cached per
/// address rather than per reference.
type OsAddress = (String, String);

fn os_address(locator: &CredentialLocator) -> Option<OsAddress> {
    locator.slot.as_ref().map(|slot| (locator.origin.clone(), slot.clone()))
}

/// The settings row that started an operation. Carried with every command
/// and answer so a notice always lands on the row that asked, even when
/// several providers share an endpoint origin, reference name and slot.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Row {
    provider: String,
    reference: CredentialReference,
    destination: String,
}

impl Row {
    fn new(provider: &str, profile: &RemoteProviderProfile, reference: &CredentialReference) -> Self {
        Self {
            provider: provider.to_string(),
            reference: reference.clone(),
            destination: credential_destination(profile, reference),
        }
    }
}

enum Command {
    Probe(Vec<CredentialLocator>),
    InspectLock,
    Read(
        CredentialLocator,
        Sender<Result<Zeroizing<Vec<u8>>, RemoteCredentialError>>,
    ),
    Put(CredentialLocator, Zeroizing<Vec<u8>>, Row),
    Delete(CredentialLocator, Row),
}

enum Event {
    Opened(Result<Option<String>, RemoteCredentialError>),
    Presence(CredentialLocator, Result<bool, RemoteCredentialError>, Option<String>),
    LockStatus {
        collection: Option<String>,
        counted: bool,
    },
    Stored(
        CredentialLocator,
        Result<(), RemoteCredentialError>,
        Row,
        Option<String>,
    ),
    Deleted(
        CredentialLocator,
        Result<(), RemoteCredentialError>,
        Row,
        Option<String>,
    ),
}

struct KeychainLink {
    commands: Sender<Command>,
    events: Receiver<Event>,
    store: SharedStore,
}

/// The worker's answer to one read of a value that only the OS store holds.
/// The value is a zeroizing buffer, and it reaches nothing but the caller that
/// asked for it: polling never waits, so a locked store or an unlock prompt
/// holds only the workbench thread.
pub struct CredentialValueReply {
    answer: Receiver<Result<Zeroizing<Vec<u8>>, RemoteCredentialError>>,
    answered: bool,
}

impl CredentialValueReply {
    /// The answer, or `None` while the workbench has not answered yet. A
    /// worker that ended without answering reports an unavailable store, so a
    /// caller waiting for the value refuses its request instead of waiting
    /// for the create deadline. A read answers once.
    #[must_use]
    pub fn poll(&mut self) -> Option<Result<Zeroizing<Vec<u8>>, RemoteCredentialError>> {
        if self.answered {
            return None;
        }
        let answer = match self.answer.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(RemoteCredentialError::StoreUnavailable),
        };
        self.answered = true;
        Some(answer)
    }
}

/// Session store plus a keychain worker, with a presence cache the UI reads.
pub struct CredentialWorkbench {
    pub(crate) remembered: Grants,
    web_test_grant: bool,
    app_test_grant: Option<test_access::TestAccount>,
    generation: Arc<u64>,
    session: SessionCredentialStore,
    environment: EnvironmentCredentialStore,
    keychain: Option<KeychainLink>,
    keychain_state: KeychainState,
    presence: BTreeMap<OsAddress, CredentialState>,
    /// When the presence of each OS item was last asked for, so a store that
    /// locks under a running Horizon is noticed without a restart. One entry per
    /// address, because Settings reads one profile at a time.
    probed_at: BTreeMap<OsAddress, Instant>,
    /// How long a cached presence may stand before the workbench asks again.
    revalidate_after: Duration,
    /// Rows that set a session value, with the origin their value lives
    /// under, so clearing every value can tell each of them.
    session_rows: BTreeMap<Row, String>,
    /// Commands sent to the worker whose answers have not arrived.
    in_flight: usize,
    notices: Vec<WorkbenchNotice>,
    work: BackgroundWork,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    unlocker: StoreUnlocker,
    can_unlock: bool,
    locked_collection: Option<String>,
    unlock_state: UnlockState,
    unlock_waiters: Vec<Sender<UnlockOutcome>>,
    unlock_events_tx: Sender<UnlockOutcome>,
    unlock_events_rx: Receiver<UnlockOutcome>,
    tracked_locators: BTreeMap<OsAddress, CredentialLocator>,
    owner_changes: Option<Receiver<ServiceOwnerChange>>,
    #[cfg(target_os = "linux")]
    owner_watch_stop: Option<UnixStream>,
}

impl CredentialWorkbench {
    /// Nonsecret invalidation version for cached account-bound discovery.
    #[must_use]
    pub fn generation(&self) -> u64 {
        *self.generation
    }

    pub(crate) fn generation_guard(&self) -> Weak<u64> {
        Arc::downgrade(&self.generation)
    }

    fn credentials_changed(&mut self) {
        // Copy-on-write invalidates outstanding weak approvals without
        // sharing the live credential workbench with the settings worker.
        *Arc::make_mut(&mut self.generation) = self.generation.wrapping_add(1);
    }

    /// Open the platform store on a worker thread.
    #[must_use]
    pub fn spawn_platform() -> Self {
        Self::spawn_platform_inner(None)
    }

    /// Open the platform store on a worker thread and wake the UI when
    /// off-thread unlock or Secret Service owner-change events arrive.
    #[must_use]
    pub fn spawn_platform_with_wake(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::spawn_platform_inner(Some(wake))
    }

    fn spawn_platform_inner(wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        let mut workbench = Self::with_opener(Box::new(|| {
            KeyringCredentialStore::open().map(|store| Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
        }));
        workbench.unlocker = Arc::new(KeyringCredentialStore::unlock_platform);
        workbench.can_unlock = KeyringCredentialStore::supports_platform_unlock();
        workbench.wake.clone_from(&wake);
        #[cfg(target_os = "linux")]
        {
            let (owner_tx, owner_rx) = channel();
            workbench.owner_watch_stop =
                super::secret_service_dbus::spawn_owner_watcher(&workbench.work, owner_tx, wake);
            workbench.owner_changes = Some(owner_rx);
        }
        workbench
    }

    /// Override the unlock implementation for tests.
    #[must_use]
    pub fn with_unlocker(mut self, unlocker: StoreUnlocker, can_unlock: bool) -> Self {
        self.set_unlocker(unlocker, can_unlock);
        self
    }

    /// Replace the unlock implementation in place for tests.
    pub fn set_unlocker(&mut self, unlocker: StoreUnlocker, can_unlock: bool) {
        self.unlocker = unlocker;
        self.can_unlock = can_unlock;
    }

    /// Open whatever `opener` returns on a worker thread.
    #[must_use]
    pub fn with_opener(opener: StoreOpener) -> Self {
        let (command_tx, command_rx) = channel::<Command>();
        let (event_tx, event_rx) = channel::<Event>();
        let (unlock_events_tx, unlock_events_rx) = channel::<UnlockOutcome>();
        let store: SharedStore = Arc::new(Mutex::new(Box::new(super::FakeCredentialStore::new())));
        let worker_store = Arc::clone(&store);
        let unlock_store = Arc::clone(&store);
        let unlocker: StoreUnlocker = Arc::new(move |timeout| {
            let Ok(mut guard) = unlock_store.lock() else {
                return UnlockOutcome::Unavailable(RemoteCredentialError::StoreUnavailable);
            };
            guard.unlock(timeout)
        });
        thread::Builder::new()
            .name("remote-browser-keychain".into())
            .spawn(move || worker(opener, &worker_store, &command_rx, &event_tx))
            .ok();
        Self {
            generation: Arc::new(0),
            remembered: Grants::default(),
            web_test_grant: false,
            app_test_grant: None,
            session: SessionCredentialStore::new(),
            environment: EnvironmentCredentialStore::new(),
            keychain: Some(KeychainLink {
                commands: command_tx,
                events: event_rx,
                store,
            }),
            keychain_state: KeychainState::Opening,
            presence: BTreeMap::new(),
            probed_at: BTreeMap::new(),
            revalidate_after: REVALIDATE_AFTER,
            session_rows: BTreeMap::new(),
            in_flight: 0,
            notices: Vec::new(),
            work: BackgroundWork::new(),
            wake: None,
            unlocker,
            can_unlock: true,
            locked_collection: None,
            unlock_state: UnlockState::Idle,
            unlock_waiters: Vec::new(),
            unlock_events_tx,
            unlock_events_rx,
            tracked_locators: BTreeMap::new(),
            owner_changes: None,
            #[cfg(target_os = "linux")]
            owner_watch_stop: None,
        }
    }

    /// Drain worker events. Call once per frame; cheap when idle.
    pub fn poll(&mut self) {
        self.drain_unlock_and_owner_events();
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(link) = &self.keychain {
            loop {
                match link.events.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for event in events {
            match event {
                Event::Opened(Ok(collection)) => {
                    self.keychain_state = KeychainState::Available;
                    self.locked_collection = collection;
                    self.probe_tracked_locators(false);
                }
                Event::Opened(Err(error)) => self.keychain_state = KeychainState::Unavailable(error),
                Event::Presence(locator, result, collection) => {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    self.cache_presence(&locator, state_from(&result));
                    unlock::apply_presence_lock(
                        &mut self.locked_collection,
                        &mut self.unlock_state,
                        &self.presence,
                        &result,
                        collection,
                    );
                }
                Event::LockStatus { collection, counted } => {
                    if counted {
                        self.in_flight = self.in_flight.saturating_sub(1);
                    }
                    unlock::clear_unlocked_notice_on_relock(&mut self.unlock_state, collection.is_some());
                    self.locked_collection = collection;
                }
                Event::Stored(locator, result, row, collection) => {
                    self.credentials_changed();
                    self.in_flight = self.in_flight.saturating_sub(1);
                    let mapped = result.clone().map(|()| true);
                    self.cache_presence(&locator, state_from(&mapped));
                    unlock::apply_presence_lock(
                        &mut self.locked_collection,
                        &mut self.unlock_state,
                        &self.presence,
                        &mapped,
                        collection,
                    );
                    self.notices
                        .push(WorkbenchNotice::new(&row, NoticeKind::StoredInKeychain, result));
                }
                Event::Deleted(locator, result, row, collection) => {
                    self.credentials_changed();
                    self.in_flight = self.in_flight.saturating_sub(1);
                    let mapped = result.clone().map(|()| false);
                    self.cache_presence(&locator, state_from(&mapped));
                    unlock::apply_presence_lock(
                        &mut self.locked_collection,
                        &mut self.unlock_state,
                        &self.presence,
                        &mapped,
                        collection,
                    );
                    self.notices
                        .push(WorkbenchNotice::new(&row, NoticeKind::DeletedFromKeychain, result));
                }
            }
        }
        if disconnected {
            // A worker that failed to open reports the specific reason and
            // then exits; that reason must outlive the disconnect.
            if !matches!(self.keychain_state, KeychainState::Unavailable(_)) {
                self.keychain_state = KeychainState::Unavailable(RemoteCredentialError::StoreUnavailable);
            }
            self.keychain = None;
            // Nothing will answer an in-flight probe or write now; settle
            // every pending entry so the UI stops waiting for it.
            self.in_flight = 0;
            for state in self.presence.values_mut() {
                if *state == CredentialState::Checking {
                    *state = CredentialState::StoreUnavailable;
                }
            }
        }
    }

    /// Pretend the worker thread died mid-flight: replace its channels with
    /// ones nobody serves, so the next poll observes the disconnect while
    /// entries are still checking.
    #[cfg(test)]
    pub(crate) fn simulate_worker_loss_for_tests(&mut self) {
        if let Some(link) = self.keychain.take() {
            let (_, events) = channel::<Event>();
            drop(link.commands);
            self.keychain = Some(KeychainLink {
                commands: channel::<Command>().0,
                events,
                store: link.store,
            });
        }
    }

    /// Whether the platform store is still opening or has probes or writes in
    /// flight, excluding any interactive unlock prompt wait.
    #[must_use]
    pub fn is_probing(&self) -> bool {
        self.keychain_state == KeychainState::Opening || self.in_flight > 0
    }

    /// Whether worker results are still expected, so the UI keeps polling
    /// until the store has opened and every probe, unlock, or write has answered.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.is_probing() || self.is_unlocking()
    }

    fn cache_presence(&mut self, locator: &CredentialLocator, state: CredentialState) {
        if let Some(address) = os_address(locator) {
            self.tracked_locators
                .entry(address.clone())
                .or_insert_with(|| locator.clone());
            self.presence.insert(address, state);
        }
    }

    #[must_use]
    pub fn keychain_state(&self) -> &KeychainState {
        &self.keychain_state
    }

    /// Readiness for display. Session values are answered immediately; OS-store
    /// values come from the presence cache and show `Checking` until probed.
    pub fn readiness(&mut self, profile: &RemoteProviderProfile) -> Vec<CredentialReadiness> {
        // A store can lock under a running Horizon: the Secret Service daemon
        // restarts, or the person locks the keychain. The cached presence then
        // says `Present` while every read answers `Locked`, so each address is
        // asked again on its own bound instead of once per start. The cached
        // state stays visible until the answer arrives, so a list does not
        // flicker every interval.
        self.request_probe(profile);
        let cache = CachedKeychain {
            presence: &self.presence,
            state: &self.keychain_state,
        };
        let stores = CredentialStores {
            session: &self.session,
            os_keychain: Some(&cache),
            environment: Some(&self.environment),
        };
        readiness(profile, &stores)
    }

    /// Hold a value for this process only.
    ///
    /// # Errors
    /// The reference must be bound to the session store and the value must be
    /// non-empty and bounded.
    pub fn set_session_value(
        &mut self,
        provider: &str,
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
        value: &[u8],
    ) -> Result<(), RemoteCredentialError> {
        self.ensure_editable(profile, reference)?;
        let row = Row::new(provider, profile, reference);
        let result = Self::locator(profile, reference, CredentialStoreKind::Session).and_then(|locator| {
            self.session_rows.insert(row.clone(), locator.origin.clone());
            self.session.put(&locator, value)
        });
        if result.is_ok() {
            self.credentials_changed();
        }
        self.notices
            .push(WorkbenchNotice::new(&row, NoticeKind::SessionValueSet, result.clone()));
        result
    }

    /// Persist a value in the OS store on the worker thread. A request the
    /// worker never receives is reported as a notice, like a worker failure.
    ///
    /// # Errors
    /// The reference must be bound to the OS store, which must be available,
    /// and the value must be non-empty and bounded.
    pub fn store_in_keychain(
        &mut self,
        provider: &str,
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
        value: &[u8],
    ) -> Result<(), RemoteCredentialError> {
        let result = self.queue_store(provider, profile, reference, value);
        if let Err(error) = &result {
            self.notices.push(WorkbenchNotice::new(
                &Row::new(provider, profile, reference),
                NoticeKind::StoredInKeychain,
                Err(error.clone()),
            ));
        }
        result
    }

    fn queue_store(
        &mut self,
        provider: &str,
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
        value: &[u8],
    ) -> Result<(), RemoteCredentialError> {
        super::validate_secret(value)?;
        let locator = Self::locator(profile, reference, CredentialStoreKind::OsKeychain)?;
        let commands = self.available_link()?.commands.clone();
        self.cache_presence(&locator, CredentialState::Checking);
        commands
            .send(Command::Put(
                locator,
                Zeroizing::new(value.to_vec()),
                Row::new(provider, profile, reference),
            ))
            .map_err(|_| RemoteCredentialError::StoreUnavailable)?;
        self.in_flight += 1;
        self.credentials_changed();
        Ok(())
    }

    /// Forget a value wherever its binding says it lives.
    ///
    /// # Errors
    /// Unbound references and an unavailable OS store.
    pub fn delete(
        &mut self,
        provider: &str,
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
    ) -> Result<(), RemoteCredentialError> {
        self.ensure_editable(profile, reference)?;
        let binding = profile
            .credential_bindings
            .get(reference)
            .ok_or(RemoteCredentialError::Missing)?;
        let locator = CredentialLocator::new(&profile.endpoint, reference, binding);
        match binding.store {
            CredentialStoreKind::Session => {
                let result = self.session.delete(&locator);
                if result.is_ok() {
                    self.credentials_changed();
                }
                self.notices.push(WorkbenchNotice::new(
                    &Row::new(provider, profile, reference),
                    NoticeKind::SessionValueCleared,
                    result.clone(),
                ));
                result
            }
            CredentialStoreKind::Environment => Err(RemoteCredentialError::StoreUnavailable),
            CredentialStoreKind::OsKeychain => {
                let result = self
                    .available_link()
                    .map(|link| link.commands.clone())
                    .and_then(|commands| {
                        self.cache_presence(&locator, CredentialState::Checking);
                        commands
                            .send(Command::Delete(locator.clone(), Row::new(provider, profile, reference)))
                            .map_err(|_| RemoteCredentialError::StoreUnavailable)
                    });
                if result.is_ok() {
                    self.in_flight += 1;
                    self.credentials_changed();
                }
                if let Err(error) = &result {
                    self.notices.push(WorkbenchNotice::new(
                        &Row::new(provider, profile, reference),
                        NoticeKind::DeletedFromKeychain,
                        Err(error.clone()),
                    ));
                }
                result
            }
        }
    }

    /// Drop every session-only value, overwriting buffers first. Each
    /// reference that held one gets a cleared notice so its row agrees.
    pub fn clear_session(&mut self) {
        self.app_test_grant = None;
        self.web_test_grant = false;
        self.credentials_changed();
        let cleared: Vec<Row> = self
            .session_rows
            .iter()
            .filter(|(row, origin)| {
                let locator = CredentialLocator {
                    origin: (*origin).clone(),
                    reference: row.reference.clone(),
                    slot: None,
                };
                self.session.contains(&locator).unwrap_or(false)
            })
            .map(|(row, _)| row.clone())
            .collect();
        self.session.clear();
        self.session_rows.clear();
        for row in cleared {
            self.notices
                .push(WorkbenchNotice::new(&row, NoticeKind::SessionValueCleared, Ok(())));
        }
    }

    #[must_use]
    pub fn session_value_count(&self) -> usize {
        self.session.len() + usize::from(self.app_test_grant.is_some()) * 2
    }

    /// Outcomes accumulated since the last call, oldest first.
    pub fn take_notices(&mut self) -> Vec<WorkbenchNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Copy environment-backed bindings from the launching process into the
    /// in-memory snapshot. Missing names stay missing; captured names are kept.
    pub fn load_environment_bindings(&mut self, remote: &RemoteBrowserConfig) {
        self.drop_changed_test_profile(remote);
        let names = remote.environment_variable_names();
        self.environment.capture_from_process(&names);
    }

    /// Stores for allocation-time resolution. The OS store is only offered once opened.
    #[must_use]
    pub fn session_store(&self) -> &SessionCredentialStore {
        &self.session
    }

    #[must_use]
    pub fn environment_store(&self) -> &EnvironmentCredentialStore {
        &self.environment
    }

    /// Ask the workbench thread to read one value from the OS store. The
    /// answer arrives through the reply, so the caller never takes the store
    /// mutex and never asks the keychain on its own thread. The value is read
    /// as the store holds it, and every check of it belongs to the caller.
    ///
    /// # Errors
    /// The reference must be bound to the OS store, which must be available.
    pub fn request_value(
        &mut self,
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
    ) -> Result<CredentialValueReply, RemoteCredentialError> {
        let locator = Self::locator(profile, reference, CredentialStoreKind::OsKeychain)?;
        let commands = self.available_link()?.commands.clone();
        let (answers, answer) = channel();
        commands
            .send(Command::Read(locator, answers))
            .map_err(|_| RemoteCredentialError::StoreUnavailable)?;
        Ok(CredentialValueReply {
            answer,
            answered: false,
        })
    }

    /// Whether the OS store answered and a value can be read from it: the same
    /// state [`Self::keychain_store`] offers the store in.
    #[must_use]
    pub fn keychain_available(&self) -> bool {
        matches!(
            (&self.keychain, &self.keychain_state),
            (Some(_), KeychainState::Available)
        )
    }

    #[must_use]
    pub fn keychain_store(&self) -> Option<SharedStore> {
        if !self.keychain_available() {
            return None;
        }
        self.keychain.as_ref().map(|link| Arc::clone(&link.store))
    }

    /// How long until the next cached address is due for another probe, so a
    /// reader that only asks on a frame can schedule that frame. `None` when no
    /// address is cached and nothing is due.
    #[must_use]
    pub fn next_revalidation_in(&self) -> Option<Duration> {
        if self.keychain_state != KeychainState::Available {
            return None;
        }
        self.probed_at
            .values()
            .map(|at| self.revalidate_after.saturating_sub(at.elapsed()))
            // An address that is already due is probed by the frame that reads
            // it, so asking for a frame now would spin: the worker answer brings
            // the next frame instead.
            .filter(|due| !due.is_zero())
            .min()
    }

    /// Ask the store again on the next read, whatever the bound says.
    #[cfg(test)]
    pub(crate) fn revalidate_on_next_read(&mut self) {
        self.revalidate_after = Duration::ZERO;
    }

    fn request_probe(&mut self, profile: &RemoteProviderProfile) {
        let Some(commands) = self.keychain.as_ref().map(|link| link.commands.clone()) else {
            return;
        };
        if self.keychain_state != KeychainState::Available {
            return;
        }
        let mut wanted = Vec::new();
        for reference in profile.authentication.references() {
            let Some(binding) = profile.credential_bindings.get(reference) else {
                continue;
            };
            if binding.store != CredentialStoreKind::OsKeychain {
                continue;
            }
            let locator = CredentialLocator::new(&profile.endpoint, reference, binding);
            let Some(address) = os_address(&locator) else {
                continue;
            };
            self.tracked_locators
                .entry(address.clone())
                .or_insert_with(|| locator.clone());
            // A due address keeps the state that the person sees and is asked
            // again, so a relocked store replaces it with `Locked`.
            let due = self
                .probed_at
                .get(&address)
                .is_none_or(|at| at.elapsed() >= self.revalidate_after);
            match self.presence.entry(address.clone()) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(CredentialState::Checking);
                    wanted.push(locator);
                }
                std::collections::btree_map::Entry::Occupied(_) if due => wanted.push(locator),
                std::collections::btree_map::Entry::Occupied(_) => {}
            }
        }
        if !wanted.is_empty() {
            let count = wanted.len();
            if commands.send(Command::Probe(wanted.clone())).is_ok() {
                self.in_flight += count;
                let now = Instant::now();
                for locator in &wanted {
                    if let Some(address) = os_address(locator) {
                        self.probed_at.insert(address, now);
                    }
                }
            }
        }
    }

    fn locator(
        profile: &RemoteProviderProfile,
        reference: &CredentialReference,
        expected: CredentialStoreKind,
    ) -> Result<CredentialLocator, RemoteCredentialError> {
        let binding = profile
            .credential_bindings
            .get(reference)
            .ok_or(RemoteCredentialError::Missing)?;
        if binding.store != expected {
            return Err(RemoteCredentialError::StoreUnavailable);
        }
        Ok(CredentialLocator::new(&profile.endpoint, reference, binding))
    }

    fn available_link(&self) -> Result<&KeychainLink, RemoteCredentialError> {
        match (&self.keychain, &self.keychain_state) {
            (Some(link), KeychainState::Available) => Ok(link),
            (_, KeychainState::Unavailable(error)) => Err(error.clone()),
            _ => Err(RemoteCredentialError::StoreUnavailable),
        }
    }
}

fn state_from(result: &Result<bool, RemoteCredentialError>) -> CredentialState {
    match result {
        Ok(true) => CredentialState::Present,
        Ok(false) | Err(RemoteCredentialError::Missing) => CredentialState::Missing,
        Err(RemoteCredentialError::Locked) => CredentialState::Locked,
        Err(_) => CredentialState::StoreUnavailable,
    }
}

/// Accepts one value from the OS store into a zeroizing buffer, for a caller
/// on another thread. It checks nothing: the caller checks the value when it
/// builds the request, with the same checks the store's own path applies.
#[derive(Default)]
struct StoreValueSink {
    value: Option<Zeroizing<Vec<u8>>>,
}

impl Sealed for StoreValueSink {}

impl SecretSink for StoreValueSink {
    fn accept(&mut self, bytes: &[u8]) -> Result<(), RemoteCredentialError> {
        self.value = Some(Zeroizing::new(bytes.to_vec()));
        Ok(())
    }
}

/// Read-only view of the presence cache in store form, for [`readiness`].
struct CachedKeychain<'a> {
    presence: &'a BTreeMap<OsAddress, CredentialState>,
    state: &'a KeychainState,
}

impl Sealed for CachedKeychain<'_> {}

impl RemoteCredentialStore for CachedKeychain<'_> {
    fn kind(&self) -> CredentialStoreKind {
        CredentialStoreKind::OsKeychain
    }

    fn put(&mut self, _: &CredentialLocator, _: &[u8]) -> Result<(), RemoteCredentialError> {
        Err(RemoteCredentialError::StoreUnavailable)
    }

    fn delete(&mut self, _: &CredentialLocator) -> Result<(), RemoteCredentialError> {
        Err(RemoteCredentialError::StoreUnavailable)
    }

    fn contains(&self, locator: &CredentialLocator) -> Result<bool, RemoteCredentialError> {
        match self.state {
            KeychainState::Unavailable(error) => return Err(error.clone()),
            KeychainState::Opening => return Err(RemoteCredentialError::Checking),
            KeychainState::Available => {}
        }
        match os_address(locator).and_then(|address| self.presence.get(&address)) {
            Some(CredentialState::Present) => Ok(true),
            Some(CredentialState::Missing) => Ok(false),
            Some(CredentialState::Locked) => Err(RemoteCredentialError::Locked),
            Some(CredentialState::StoreUnavailable) => Err(RemoteCredentialError::StoreUnavailable),
            Some(CredentialState::Checking) | None => Err(RemoteCredentialError::Checking),
        }
    }

    fn with_secret(&self, _: &CredentialLocator, _: &mut dyn super::SecretSink) -> Result<(), RemoteCredentialError> {
        Err(RemoteCredentialError::StoreUnavailable)
    }
}

fn worker(opener: StoreOpener, shared: &SharedStore, commands: &Receiver<Command>, events: &Sender<Event>) {
    match opener() {
        Ok(store) => {
            let locked_collection = store.locked_collection();
            if let Ok(mut slot) = shared.lock() {
                *slot = store;
            }
            events.send(Event::Opened(Ok(locked_collection))).ok();
        }
        Err(error) => {
            events.send(Event::Opened(Err(error))).ok();
            return;
        }
    }
    while let Ok(command) = commands.recv() {
        let Ok(mut store) = shared.lock() else { return };
        let outcome = match command {
            Command::Probe(locators) => {
                for locator in locators {
                    let result = store.contains(&locator);
                    let collection = (result == Err(RemoteCredentialError::Locked))
                        .then(|| store.locked_collection())
                        .flatten();
                    if events.send(Event::Presence(locator, result, collection)).is_err() {
                        return;
                    }
                }
                continue;
            }
            Command::InspectLock => Event::LockStatus {
                collection: store.locked_collection(),
                counted: true,
            },
            // A read answers only the caller that asked for it, so an answer
            // nobody waits for any more must not end the worker.
            Command::Read(locator, answers) => {
                let mut sink = StoreValueSink::default();
                let result = store
                    .with_secret(&locator, &mut sink)
                    .and_then(|()| sink.value.take().ok_or(RemoteCredentialError::Missing));
                if result == Err(RemoteCredentialError::Locked) {
                    let _ = events.send(Event::LockStatus {
                        collection: store.locked_collection(),
                        counted: false,
                    });
                }
                let _ = answers.send(result);
                continue;
            }
            Command::Put(locator, value, row) => {
                let result = store.put(&locator, &value);
                let collection = (result == Err(RemoteCredentialError::Locked))
                    .then(|| store.locked_collection())
                    .flatten();
                Event::Stored(locator, result, row, collection)
            }
            Command::Delete(locator, row) => {
                let result = store.delete(&locator);
                let collection = (result == Err(RemoteCredentialError::Locked))
                    .then(|| store.locked_collection())
                    .flatten();
                Event::Deleted(locator, result, row, collection)
            }
        };
        if events.send(outcome).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_answers_once_and_a_worker_that_ended_answers_an_unavailable_store() {
        let (answers, answer) = channel();
        let mut reply = CredentialValueReply {
            answer,
            answered: false,
        };
        assert!(reply.poll().is_none(), "the worker has not answered yet");
        drop(answers);
        assert_eq!(
            reply.poll().map(|answer| answer.map(|value| value.to_vec())),
            Some(Err(RemoteCredentialError::StoreUnavailable))
        );
        assert!(reply.poll().is_none(), "a read answers once");
    }
}
