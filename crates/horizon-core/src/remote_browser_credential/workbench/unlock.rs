//! Off-UI-thread unlock and Secret Service owner-change support for
//! [`CredentialWorkbench`].

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use browserctl_core::remote::{CredentialStoreKind, RemoteBrowserConfig};

use super::super::secret_service_dbus::ServiceOwnerChange;
use super::super::{CredentialLocator, CredentialState, RemoteCredentialError, UnlockOutcome};
use super::{Command, CredentialWorkbench, KeychainState, os_address};
use crate::background_work::WorkSource;

/// Function that triggers an OS credential store unlock off the UI thread.
pub type StoreUnlocker = Arc<dyn Fn(Duration) -> UnlockOutcome + Send + Sync>;

/// Current state of the workbench's interactive unlock workflow.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum UnlockState {
    #[default]
    Idle,
    Unlocking,
    Finished(UnlockOutcome),
}

impl CredentialWorkbench {
    /// Register a UI wakeup callback invoked when off-thread unlock or
    /// Secret Service owner-change events arrive.
    pub fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }

    /// Safe name of the locked OS collection, when known (for example `login`
    /// on Linux Secret Service).
    #[must_use]
    pub fn locked_collection(&self) -> Option<&str> {
        self.locked_collection.as_deref()
    }

    /// Whether this platform/store supports triggering an unlock prompt.
    #[must_use]
    pub const fn can_unlock(&self) -> bool {
        self.can_unlock
    }

    /// Whether any known OS-store entry or the store itself is currently locked.
    #[must_use]
    pub fn is_store_locked(&self) -> bool {
        self.locked_collection.is_some()
            || matches!(
                self.keychain_state,
                KeychainState::Unavailable(RemoteCredentialError::Locked)
            )
            || self.presence.values().any(|state| *state == CredentialState::Locked)
    }

    /// Current unlock status for UI and host callers.
    #[must_use]
    pub const fn unlock_state(&self) -> &UnlockState {
        &self.unlock_state
    }

    /// Whether an unlock prompt is currently running on its worker thread.
    #[must_use]
    pub const fn is_unlocking(&self) -> bool {
        matches!(self.unlock_state, UnlockState::Unlocking)
    }

    /// Track all OS-keychain locators referenced by `remote` so startup,
    /// unlock completion, and Secret Service `NameOwnerChanged` events can
    /// re-probe them off the UI thread even when Settings is closed.
    pub fn track_remote_config(&mut self, remote: &RemoteBrowserConfig) {
        self.tracked_locators.clear();
        for profile in remote.providers.values() {
            for reference in profile.authentication.references() {
                let Some(binding) = profile.credential_bindings.get(reference) else {
                    continue;
                };
                if binding.store != CredentialStoreKind::OsKeychain {
                    continue;
                }
                let locator = CredentialLocator::new(&profile.endpoint, reference, binding);
                if let Some(address) = os_address(&locator) {
                    self.tracked_locators.insert(address, locator);
                }
            }
        }
        if self.keychain_state == KeychainState::Available {
            self.probe_tracked_locators(false);
        }
    }

    /// Request an OS credential store unlock on a worker thread, bounded by
    /// `timeout`. Concurrent requests coalesce onto the single in-flight
    /// prompt so only one system dialog opens at a time.
    pub fn request_unlock(&mut self, timeout: Duration) -> Receiver<UnlockOutcome> {
        let (tx, rx) = channel();
        if !self.can_unlock {
            let outcome = UnlockOutcome::Unsupported;
            self.unlock_state = UnlockState::Finished(outcome.clone());
            let _ = tx.send(outcome);
            return rx;
        }
        if let KeychainState::Unavailable(error) = &self.keychain_state
            && *error != RemoteCredentialError::Locked
        {
            let outcome = UnlockOutcome::Unavailable(error.clone());
            self.unlock_state = UnlockState::Finished(outcome.clone());
            let _ = tx.send(outcome);
            return rx;
        }
        self.unlock_waiters.push(tx);
        if self.is_unlocking() {
            return rx;
        }
        self.unlock_state = UnlockState::Unlocking;
        let unlocker = Arc::clone(&self.unlocker);
        let event_tx = self.unlock_events_tx.clone();
        let wake = self.wake.clone();
        if self
            .work
            .spawn(
                WorkSource::RemoteBrowserCredentials,
                "remote-browser-unlock",
                move |ticket| {
                    let outcome = unlocker(timeout);
                    ticket.finish(
                        || event_tx.send(outcome).is_ok(),
                        || {
                            if let Some(wake) = &wake {
                                wake();
                            }
                        },
                    );
                },
            )
            .is_err()
        {
            self.finish_unlock(&UnlockOutcome::Unavailable(RemoteCredentialError::Platform {
                kind: "unlock_worker",
            }));
        }
        rx
    }

    /// Force an immediate re-probe of every tracked OS locator and lock state.
    pub fn refresh_os_readiness(&mut self) {
        self.probed_at.clear();
        self.probe_tracked_locators(true);
    }

    /// Simulate a Secret Service `NameOwnerChanged` signal in tests.
    pub fn notify_service_owner_changed_for_tests(&mut self, has_owner: bool) {
        self.handle_service_owner_change(ServiceOwnerChange { has_owner });
    }

    pub(super) fn drain_unlock_and_owner_events(&mut self) {
        while let Ok(outcome) = self.unlock_events_rx.try_recv() {
            self.finish_unlock(&outcome);
        }
        let mut owner_events = Vec::new();
        let mut owner_disconnected = false;
        if let Some(rx) = &self.owner_changes {
            loop {
                match rx.try_recv() {
                    Ok(change) => owner_events.push(change),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        owner_disconnected = true;
                        break;
                    }
                }
            }
        }
        if owner_disconnected {
            self.owner_changes = None;
            #[cfg(target_os = "linux")]
            {
                self.owner_watch_stop = None;
            }
        }
        for change in owner_events {
            self.handle_service_owner_change(change);
        }
    }

    fn finish_unlock(&mut self, outcome: &UnlockOutcome) {
        self.unlock_state = UnlockState::Finished(outcome.clone());
        match outcome {
            UnlockOutcome::Unlocked { .. } => {
                self.locked_collection = None;
                self.credentials_changed();
                self.probed_at.clear();
                self.probe_tracked_locators(true);
            }
            UnlockOutcome::Dismissed { collection } | UnlockOutcome::TimedOut { collection } => {
                if let Some(name) = collection {
                    self.locked_collection = Some(name.clone());
                }
            }
            UnlockOutcome::Unsupported | UnlockOutcome::Unavailable(_) => {}
        }
        let waiters: Vec<Sender<UnlockOutcome>> = std::mem::take(&mut self.unlock_waiters);
        for waiter in waiters {
            let _ = waiter.send(outcome.clone());
        }
    }

    pub(super) fn handle_service_owner_change(&mut self, change: ServiceOwnerChange) {
        self.credentials_changed();
        self.probed_at.clear();
        if !change.has_owner {
            self.locked_collection = None;
        }
        if matches!(self.unlock_state, UnlockState::Finished(UnlockOutcome::Unlocked { .. })) {
            self.unlock_state = UnlockState::Idle;
        }
        if change.has_owner || !self.tracked_locators.is_empty() {
            self.probe_tracked_locators(true);
        }
    }

    pub(super) fn probe_tracked_locators(&mut self, force_all: bool) {
        let Some(commands) = self.keychain.as_ref().map(|link| link.commands.clone()) else {
            return;
        };
        if self.keychain_state != KeychainState::Available {
            return;
        }
        if force_all && commands.send(Command::InspectLock).is_ok() {
            self.in_flight += 1;
        }
        let mut wanted = Vec::new();
        for (address, locator) in &self.tracked_locators {
            if force_all || !self.presence.contains_key(address) {
                wanted.push(locator.clone());
            }
        }
        if !wanted.is_empty() {
            let count = wanted.len();
            if commands.send(Command::Probe(wanted.clone())).is_ok() {
                self.in_flight += count;
                let stamp = std::time::Instant::now();
                for locator in &wanted {
                    if let Some(address) = os_address(locator) {
                        self.presence
                            .entry(address.clone())
                            .or_insert(CredentialState::Checking);
                        self.probed_at.insert(address, stamp);
                    }
                }
            }
        }
    }
}

pub(super) fn clear_unlocked_notice_on_relock(unlock_state: &mut UnlockState, is_locked: bool) {
    if is_locked && matches!(unlock_state, UnlockState::Finished(UnlockOutcome::Unlocked { .. })) {
        *unlock_state = UnlockState::Idle;
    }
}

pub(super) fn apply_presence_lock(
    locked_collection: &mut Option<String>,
    unlock_state: &mut UnlockState,
    presence: &std::collections::BTreeMap<(String, String), CredentialState>,
    result: &Result<bool, RemoteCredentialError>,
    collection: Option<String>,
) {
    match result {
        Err(RemoteCredentialError::Locked) => {
            if collection.is_some() {
                *locked_collection = collection;
            }
            clear_unlocked_notice_on_relock(unlock_state, true);
        }
        Ok(_) => {
            if !presence.values().any(|state| *state == CredentialState::Locked) {
                *locked_collection = None;
            }
        }
        Err(_) => {}
    }
}
