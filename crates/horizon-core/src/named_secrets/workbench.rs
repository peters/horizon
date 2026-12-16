//! Ordered background worker and cached UI state for named secrets.
//!
//! All SQLite opens, reads, writes, and deletes run on one `"horizon-named-secrets"`
//! worker thread. The UI thread reads cached [`NamedSecretState`] values via
//! [`NamedSecretWorkbench::poll`] and sends commands without waiting on disk I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use super::test_grants::Restored;
use crate::remote_browser_credential::{CredentialWorkbench, test_access::TestAccount};
use horizon_sync_protocol::HomeTestNames;
use zeroize::Zeroizing;

use super::{NamedSecretError, NamedSecretState, NamedSecretVault, SecretName, expect_a_publish};

/// Revalidation interval while Settings is open so external changes or permission
/// repairs are reflected without polling on every frame.
const REVALIDATE_AFTER: Duration = Duration::from_secs(10);

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

enum Command {
    RestoreTests(String),
    TestPair(HomeTestNames, Sender<Option<TestAccount>>),
    Refresh(u64, Vec<SecretName>),
    SyncNames(u64, Vec<SecretName>),
    Store(u64, SecretName, Zeroizing<Vec<u8>>),
    Delete(u64, SecretName),
    #[cfg(test)]
    Pause(Arc<std::sync::Barrier>, Receiver<()>),
}

enum Event {
    TestAccess(Option<Box<Restored>>),
    Refreshed {
        generation: u64,
        asked: Vec<SecretName>,
        result: Result<Vec<SecretName>, NamedSecretError>,
    },
    Stored {
        generation: u64,
        name: SecretName,
        result: Result<(), NamedSecretError>,
    },
    Deleted {
        generation: u64,
        name: SecretName,
        result: Result<(), NamedSecretError>,
    },
}

/// Non-blocking handle used by the Settings UI and application frame loop.
pub struct NamedSecretWorkbench {
    restore_in_flight: bool,
    restored: Option<Box<Restored>>,
    changed: BTreeSet<SecretName>,
    commands: Option<Sender<Command>>,
    events: Option<Receiver<Event>>,
    vault: Arc<NamedSecretVault>,
    states: BTreeMap<String, NamedSecretState>,
    generation: u64,
    seen_vault_names: u64,
    asked_at: Option<Instant>,
    in_flight: usize,
    failure: Option<NamedSecretError>,
}

impl fmt::Debug for NamedSecretWorkbench {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NamedSecretWorkbench")
            .field("states", &self.states.len())
            .field("in_flight", &self.in_flight)
            .finish_non_exhaustive()
    }
}

impl NamedSecretWorkbench {
    /// Ask the existing worker once at startup, even when no Settings window opens.
    pub fn restore_test_access(&mut self, node: String) {
        self.in_flight += 1;
        self.restore_in_flight = self.send(Command::RestoreTests(node));
    }

    /// A browser claim can arrive between polling the vault and applying its reply.
    /// A newer grant supersedes the startup read. Other vault work never delays a lookup.
    #[must_use]
    pub fn test_access_pending(&self, credentials: &CredentialWorkbench) -> bool {
        credentials.generation() == 0 && (self.restore_in_flight || self.restored.is_some())
    }

    /// Adopt a local startup read before accepting a remote edit. A local
    /// replacement or removal invalidates only the grants using that name.
    pub fn apply_test_access(&mut self, credentials: &mut CredentialWorkbench, config: &crate::Config) {
        if let Some(restored) = self.restored.take() {
            credentials.restore_tests(*restored, config);
        }
        for name in std::mem::take(&mut self.changed) {
            credentials.test_secret_changed(name.as_str());
        }
    }

    /// Ask for one configured test pair on the existing worker. Dropping
    /// the receiver discards an outstanding answer on a change of destination.
    #[must_use]
    pub fn test_account(&self, names: HomeTestNames) -> Receiver<Option<TestAccount>> {
        let (tx, rx) = channel();
        if names.is_test_pair()
            && let Some(commands) = &self.commands
        {
            let _ = commands.send(Command::TestPair(names, tx));
        }
        rx
    }

    /// Start the `"horizon-named-secrets"` worker thread for `vault` and `names`.
    ///
    /// When `names` is non-empty, announces [`expect_a_publish`] before spawning
    /// so startup session bootstrap waits on its own worker thread for the
    /// initial secret read without blocking the UI thread.
    #[must_use]
    pub fn spawn(vault: Arc<NamedSecretVault>, names: &[SecretName], wake: Option<WakeCallback>) -> Self {
        vault.set_secret_names(names);
        if !names.is_empty() {
            expect_a_publish();
        }
        let (commands, command_rx) = channel::<Command>();
        let (event_tx, events) = channel::<Event>();
        let worker_vault = Arc::clone(&vault);
        let spawned = std::thread::Builder::new()
            .name("horizon-named-secrets".to_owned())
            .spawn(move || worker_loop(&worker_vault, &command_rx, &event_tx, wake.as_ref()));
        if let Err(error) = spawned {
            tracing::error!("cannot start named secrets worker thread: {error}");
            super::publish(BTreeMap::new());
            return Self {
                restore_in_flight: false,
                restored: None,
                changed: BTreeSet::new(),
                commands: None,
                events: None,
                seen_vault_names: vault.names_generation(),
                vault,
                states: BTreeMap::new(),
                generation: 1,
                asked_at: None,
                in_flight: 0,
                failure: Some(NamedSecretError::Unavailable {
                    reason: "the named secrets worker thread could not start".to_owned(),
                }),
            };
        }
        let mut bench = Self {
            restore_in_flight: false,
            restored: None,
            changed: BTreeSet::new(),
            commands: Some(commands),
            events: Some(events),
            seen_vault_names: vault.names_generation(),
            vault,
            states: BTreeMap::new(),
            generation: 1,
            asked_at: None,
            in_flight: 0,
            failure: None,
        };
        if names.is_empty() {
            bench.asked_at = Some(Instant::now());
        } else {
            bench.refresh(names);
        }
        bench
    }

    /// Underlying vault handle.
    #[must_use]
    pub fn vault(&self) -> &Arc<NamedSecretVault> {
        &self.vault
    }

    /// Update the configured secret names and refresh published values on the worker thread.
    pub fn sync_names(&mut self, names: &[SecretName]) {
        self.generation = self.generation.wrapping_add(1);
        let valid: BTreeSet<&str> = names.iter().map(SecretName::as_str).collect();
        self.states.retain(|existing, _| valid.contains(existing.as_str()));
        for name in names {
            self.states
                .entry(name.as_str().to_owned())
                .or_insert(NamedSecretState::Checking);
        }
        self.in_flight += 1;
        self.asked_at = Some(Instant::now());
        let generation = self.generation;
        self.send(Command::SyncNames(generation, names.to_vec()));
        self.seen_vault_names = self.vault.names_generation();
    }

    /// Queue a store refresh for `names` on the worker thread.
    pub fn refresh(&mut self, names: &[SecretName]) {
        for name in names {
            self.states.insert(name.as_str().to_owned(), NamedSecretState::Checking);
        }
        self.in_flight += 1;
        self.asked_at = Some(Instant::now());
        let generation = self.generation;
        self.send(Command::Refresh(generation, names.to_vec()));
    }

    /// Revalidate against disk when the cached snapshot is older than `REVALIDATE_AFTER`
    /// or the vault's name generation advanced. Allocates nothing when fresh.
    pub fn refresh_if_stale(&mut self) {
        if self.in_flight > 0 {
            return;
        }
        let vault_gen = self.vault.names_generation();
        let stale = self
            .asked_at
            .is_none_or(|asked_at| asked_at.elapsed() >= REVALIDATE_AFTER);
        if !stale && vault_gen == self.seen_vault_names {
            return;
        }
        let names = self.vault.names();
        self.seen_vault_names = vault_gen;
        self.refresh(&names);
    }

    /// Queue storing `value` under `name` on the worker thread.
    pub fn store(&mut self, name: SecretName, value: Zeroizing<Vec<u8>>) {
        self.in_flight += 1;
        self.states.insert(name.as_str().to_owned(), NamedSecretState::Checking);
        let generation = self.generation;
        self.send(Command::Store(generation, name, value));
    }

    /// Queue deleting `name` and its stored value on the worker thread.
    pub fn delete(&mut self, name: SecretName) {
        self.in_flight += 1;
        self.states.insert(name.as_str().to_owned(), NamedSecretState::Checking);
        let generation = self.generation;
        self.send(Command::Delete(generation, name));
    }

    /// Cached presence state of `name` without parsing or touching disk.
    #[must_use]
    pub fn state_of(&self, name: &str) -> NamedSecretState {
        self.states.get(name).copied().unwrap_or(NamedSecretState::Checking)
    }

    /// Cached presence state of `name`.
    #[must_use]
    pub fn state(&self, name: &SecretName) -> NamedSecretState {
        self.state_of(name.as_str())
    }

    /// Take the most recent store failure for display in Settings.
    pub fn take_failure(&mut self) -> Option<NamedSecretError> {
        self.failure.take()
    }

    /// Peek the most recent store failure without clearing it.
    #[must_use]
    pub fn failure(&self) -> Option<&NamedSecretError> {
        self.failure.as_ref()
    }

    /// Whether worker commands are still in flight.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.in_flight > 0
    }

    /// Wait up to `bound` during synchronous process exit for queued store writes to finish.
    pub fn wait_until_idle(&mut self, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        loop {
            self.poll();
            if !self.is_busy() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    /// Drain completed worker events without blocking.
    pub fn poll(&mut self) {
        let mut drained = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.events {
            loop {
                match rx.try_recv() {
                    Ok(event) => drained.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for event in drained {
            self.apply_event(event);
        }
        if disconnected {
            self.mark_worker_disconnected();
        }
    }

    fn apply_event(&mut self, event: Event) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.seen_vault_names = self.vault.names_generation();
        // A later names refresh supersedes a status update, never a committed rotation.
        if let Event::Stored {
            name, result: Ok(()), ..
        }
        | Event::Deleted {
            name, result: Ok(()), ..
        } = &event
        {
            self.changed.insert(name.clone());
        }
        match event {
            Event::TestAccess(result) => {
                self.restore_in_flight = false;
                self.restored = result;
            }
            Event::Refreshed {
                generation,
                asked,
                result,
            } if generation >= self.generation => match result {
                Ok(present) => {
                    self.failure = None;
                    let present_set: BTreeSet<SecretName> = present.into_iter().collect();
                    for name in &asked {
                        let state = if present_set.contains(name) {
                            NamedSecretState::Present
                        } else {
                            NamedSecretState::NoValue
                        };
                        self.states.insert(name.as_str().to_owned(), state);
                    }
                }
                Err(error) => {
                    let state = state_of_failure(&error);
                    for name in &asked {
                        self.states.insert(name.as_str().to_owned(), state);
                    }
                    for existing in self.states.values_mut() {
                        *existing = state;
                    }
                    self.failure = Some(error);
                }
            },
            Event::Stored {
                generation,
                name,
                result,
            } if generation >= self.generation => match result {
                Ok(()) => {
                    self.failure = None;
                    self.states.insert(name.as_str().to_owned(), NamedSecretState::Present);
                }
                Err(error) => {
                    self.states.insert(name.as_str().to_owned(), state_of_failure(&error));
                    self.failure = Some(error);
                }
            },
            Event::Deleted {
                generation,
                name,
                result,
            } if generation >= self.generation => match result {
                Ok(()) => {
                    self.failure = None;
                    self.states.remove(name.as_str());
                }
                Err(error) => {
                    self.states.insert(name.as_str().to_owned(), state_of_failure(&error));
                    self.failure = Some(error);
                }
            },
            Event::Refreshed { .. } | Event::Stored { .. } | Event::Deleted { .. } => {}
        }
    }

    fn mark_worker_disconnected(&mut self) {
        self.in_flight = 0;
        self.restore_in_flight = false;
        for state in self.states.values_mut() {
            if *state == NamedSecretState::Checking {
                *state = NamedSecretState::Unavailable;
            }
        }
        if self.failure.is_none() {
            self.failure = Some(NamedSecretError::Unavailable {
                reason: "the named secrets worker thread ended unexpectedly".to_owned(),
            });
        }
        self.commands = None;
        self.events = None;
    }

    fn send(&mut self, command: Command) -> bool {
        if self.commands.as_ref().is_some_and(|tx| tx.send(command).is_ok()) {
            return true;
        }
        self.in_flight = self.in_flight.saturating_sub(1);
        self.failure = Some(NamedSecretError::Unavailable {
            reason: "the named secrets worker thread ended unexpectedly".to_owned(),
        });
        false
    }

    #[cfg(test)]
    pub fn pause_for_test(&mut self) -> (Arc<std::sync::Barrier>, Sender<()>) {
        let entered = Arc::new(std::sync::Barrier::new(2));
        let (release_tx, release_rx) = channel::<()>();
        if let Some(tx) = &self.commands {
            let _ = tx.send(Command::Pause(Arc::clone(&entered), release_rx));
        }
        (entered, release_tx)
    }
}

fn state_of_failure(error: &NamedSecretError) -> NamedSecretState {
    match error {
        NamedSecretError::InvalidName
        | NamedSecretError::ReservedName { .. }
        | NamedSecretError::InvalidValue { .. }
        | NamedSecretError::ValueNotText { .. } => NamedSecretState::NoValue,
        NamedSecretError::Unavailable { .. } => NamedSecretState::Unavailable,
    }
}

fn read_test_account(vault: &NamedSecretVault, names: &HomeTestNames) -> Option<TestAccount> {
    if !names.is_test_pair() {
        return None;
    }
    let user = SecretName::parse(&names.username).ok()?;
    let key = SecretName::parse(&names.access_key).ok()?;
    let generation = vault.names_generation();
    let configured = vault.names();
    if !configured.contains(&user) || !configured.contains(&key) {
        return None;
    }
    let versions = || Some((vault.revision(&user).ok()??, vault.revision(&key).ok()??));
    let before = versions()?;
    let account = TestAccount::new(vault.value(&user).ok()??, vault.value(&key).ok()??).ok()?;
    (generation == vault.names_generation() && before == versions()?).then_some(account)
}

fn worker_loop(
    vault: &NamedSecretVault,
    commands: &Receiver<Command>,
    events: &Sender<Event>,
    wake: Option<&WakeCallback>,
) {
    while let Ok(command) = commands.recv() {
        let event = match command {
            Command::RestoreTests(node) => Event::TestAccess(vault.restore_test_grants(node).ok().map(Box::new)),
            Command::TestPair(names, reply) => {
                let _ = reply.send(read_test_account(vault, &names));
                if let Some(wake) = wake {
                    wake();
                }
                continue;
            }
            Command::Refresh(generation, asked) => Event::Refreshed {
                generation,
                asked,
                result: vault.refresh(),
            },
            Command::SyncNames(generation, names) => {
                vault.set_secret_names(&names);
                Event::Refreshed {
                    generation,
                    asked: names,
                    result: vault.refresh(),
                }
            }
            Command::Store(generation, name, value) => {
                let result = vault.put(&name, &value);
                Event::Stored {
                    generation,
                    name,
                    result,
                }
            }
            Command::Delete(generation, name) => {
                let result = vault.remove(&name);
                Event::Deleted {
                    generation,
                    name,
                    result,
                }
            }
            #[cfg(test)]
            Command::Pause(entered, release) => {
                let _ = entered.wait();
                let _ = release.recv_timeout(Duration::from_secs(10));
                continue;
            }
        };
        if events.send(event).is_err() {
            return;
        }
        if let Some(wake) = wake {
            wake();
        }
    }
}

#[cfg(test)]
mod test_accounts {
    use super::*;

    #[test]
    fn startup_test_access_waits_for_the_saved_web_grant_to_apply() {
        use crate::named_secrets::SecretStore;
        use crate::remote_browser_credential::{
            FakeCredentialStore,
            test_access::{TestScope, prepare_test_profile},
        };

        let mut config = crate::Config::default();
        prepare_test_profile(&mut config.browser.remote).expect("profile");
        let node = config.sync.effective_node_id();
        let names = HomeTestNames {
            username: "QA_BROWSERSTACK_USERNAME".into(),
            access_key: "QA_BROWSERSTACK_ACCESS_KEY".into(),
        };
        config.secrets.names = vec![names.username.clone(), names.access_key.clone()];
        let vault = Arc::new(NamedSecretVault::from_memory(SecretStore::in_memory().expect("store")));
        for name in config.secrets.secret_names() {
            vault.put(&name, b"synthetic").expect("save");
        }
        let grant = vault
            .prepare_test_grants(&node, TestScope::Websites, Some(&names))
            .expect("grant");
        vault.save_test_grants(&grant).expect("remember");
        let mut credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let mut worker = NamedSecretWorkbench::spawn(vault, &config.secrets.secret_names(), None);
        assert!(worker.is_busy());
        assert!(
            !worker.test_access_pending(&credentials),
            "a refresh alone has no grant to restore"
        );
        worker.restore_test_access(node);
        assert!(worker.test_access_pending(&credentials));
        assert!(worker.wait_until_idle(Duration::from_secs(5)));
        assert!(worker.test_access_pending(&credentials));
        assert!(!credentials.web_test_ready(&config.browser.remote));

        worker.apply_test_access(&mut credentials, &config);
        assert!(!worker.test_access_pending(&credentials));
        assert!(credentials.web_test_ready(&config.browser.remote));
        assert_ne!(credentials.generation(), 0);
    }

    #[test]
    fn sync_test_local_secrets_must_be_a_complete_configured_pair() {
        let dir = tempfile::tempdir().expect("private store");
        let vault = NamedSecretVault::from_path(dir.path().join("private/vault.sqlite"));
        let user = SecretName::parse("QA_BROWSERSTACK_USERNAME").expect("user");
        let key = SecretName::parse("QA_BROWSERSTACK_ACCESS_KEY").expect("key");
        let pair = HomeTestNames {
            username: user.as_str().into(),
            access_key: key.as_str().into(),
        };
        vault.put(&user, b"test-user").expect("store");
        vault.set_secret_names(&[user.clone(), key.clone()]);
        assert!(read_test_account(&vault, &pair).is_none());
        vault.put(&key, b"synthetic-key").expect("store");
        assert!(read_test_account(&vault, &pair).is_some());
        let wrong = HomeTestNames {
            access_key: "PROD_BROWSERSTACK_ACCESS_KEY".into(),
            ..pair.clone()
        };
        assert!(read_test_account(&vault, &wrong).is_none());
        vault.set_secret_names(&[user]);
        assert!(read_test_account(&vault, &pair).is_none());
    }
}
