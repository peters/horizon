//! Configured secret-name set and published-snapshot synchronization over [`SecretStore`].
pub(crate) mod test_grants;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use zeroize::Zeroizing;

use super::store::{SecretStore, secret_row_id, secrets_path};
use super::{
    MAX_NAMED_SECRETS, NamedSecretError, NamedSecretState, SecretName, check_value, publish, remove_published,
    set_published,
};
use crate::HorizonHome;

enum VaultBackend {
    File {
        path: PathBuf,
        cached: Mutex<Option<Arc<SecretStore>>>,
    },
    Memory(Arc<SecretStore>),
}

/// Configured secret names and local secret-store access for one Horizon home.
pub struct NamedSecretVault {
    names: RwLock<BTreeSet<SecretName>>,
    backend: VaultBackend,
    names_changed: AtomicU64,
}

impl fmt::Debug for NamedSecretVault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NamedSecretVault")
            .field("names", &self.names())
            .field("names_changed", &self.names_generation())
            .finish_non_exhaustive()
    }
}

impl NamedSecretVault {
    /// Vault backed by `<horizon_home>/secrets/secrets.sqlite`.
    #[must_use]
    pub fn from_home(home: &HorizonHome) -> Self {
        Self::from_path(secrets_path(home))
    }

    /// Vault backed by the SQLite file at `path`.
    #[must_use]
    pub fn from_path(path: PathBuf) -> Self {
        Self {
            names: RwLock::new(BTreeSet::new()),
            backend: VaultBackend::File {
                path,
                cached: Mutex::new(None),
            },
            names_changed: AtomicU64::new(1),
        }
    }

    /// Vault backed by an isolated in-memory [`SecretStore`].
    #[must_use]
    pub fn from_memory(store: Arc<SecretStore>) -> Self {
        Self {
            names: RwLock::new(BTreeSet::new()),
            backend: VaultBackend::Memory(store),
            names_changed: AtomicU64::new(1),
        }
    }

    /// Replace the configured name set from raw strings, dropping invalid or excess entries with a warning.
    pub fn set_names(&self, names: impl IntoIterator<Item = String>) {
        let mut set = BTreeSet::new();
        for raw in names {
            match SecretName::parse(&raw) {
                Ok(parsed) if set.contains(&parsed) => {}
                Ok(parsed) if set.len() < MAX_NAMED_SECRETS => {
                    set.insert(parsed);
                }
                Ok(parsed) => {
                    tracing::warn!(
                        name = %parsed,
                        "configured named secrets exceed the maximum of {MAX_NAMED_SECRETS}"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        code = error.code(),
                        reason = %error,
                        "ignoring invalid named secret in configuration"
                    );
                }
            }
        }
        *self.names.write().unwrap_or_else(PoisonError::into_inner) = set;
        self.names_changed.fetch_add(1, Ordering::Relaxed);
    }

    /// Replace the configured name set from pre-validated [`SecretName`]s.
    pub fn set_secret_names(&self, names: &[SecretName]) {
        let mut set = BTreeSet::new();
        for name in names.iter().take(MAX_NAMED_SECRETS) {
            set.insert(name.clone());
        }
        *self.names.write().unwrap_or_else(PoisonError::into_inner) = set;
        self.names_changed.fetch_add(1, Ordering::Relaxed);
    }

    /// Generation counter incremented whenever the name set changes.
    #[must_use]
    pub fn names_generation(&self) -> u64 {
        self.names_changed.load(Ordering::Relaxed)
    }

    /// Configured secret names in sorted order.
    #[must_use]
    pub fn names(&self) -> Vec<SecretName> {
        self.names
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    fn learn(&self, name: &SecretName) {
        let mut names = self.names.write().unwrap_or_else(PoisonError::into_inner);
        if names.len() < MAX_NAMED_SECRETS && names.insert(name.clone()) {
            drop(names);
            self.names_changed.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn forget(&self, name: &SecretName) {
        let mut names = self.names.write().unwrap_or_else(PoisonError::into_inner);
        if names.remove(name) {
            drop(names);
            self.names_changed.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn read_store(&self) -> Result<Option<Arc<SecretStore>>, NamedSecretError> {
        match &self.backend {
            VaultBackend::File { path, cached } => {
                let mut guard = cached.lock().unwrap_or_else(PoisonError::into_inner);
                match SecretStore::open_if_present(path) {
                    Ok(Some(store)) => {
                        *guard = Some(Arc::clone(&store));
                        Ok(Some(store))
                    }
                    Ok(None) => {
                        *guard = None;
                        Ok(None)
                    }
                    Err(error) => {
                        *guard = None;
                        Err(error)
                    }
                }
            }
            VaultBackend::Memory(store) => Ok(Some(Arc::clone(store))),
        }
    }

    fn write_store(&self) -> Result<Arc<SecretStore>, NamedSecretError> {
        match &self.backend {
            VaultBackend::File { path, cached } => {
                let mut guard = cached.lock().unwrap_or_else(PoisonError::into_inner);
                match SecretStore::open_or_create(path.clone()) {
                    Ok(store) => {
                        *guard = Some(Arc::clone(&store));
                        Ok(store)
                    }
                    Err(error) => {
                        *guard = None;
                        Err(error)
                    }
                }
            }
            VaultBackend::Memory(store) => Ok(Arc::clone(store)),
        }
    }

    /// Read the stored value for `name`, or `None` if absent on this computer.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if the secrets file fails verification or read.
    pub fn value(&self, name: &SecretName) -> Result<Option<Zeroizing<Vec<u8>>>, NamedSecretError> {
        let Some(store) = self.read_store()? else {
            return Ok(None);
        };
        let Some(bytes) = store.read(&secret_row_id(name))? else {
            return Ok(None);
        };
        check_value(name, &bytes)?;
        Ok(Some(bytes))
    }

    pub(crate) fn revision(&self, name: &SecretName) -> Result<Option<(i64, i64)>, NamedSecretError> {
        let Some(store) = self.read_store()? else {
            return Ok(None);
        };
        store.revision(&secret_row_id(name))
    }

    pub(crate) fn change_if_current(
        &self,
        name: &SecretName,
        version: Option<(i64, i64)>,
        value: Option<&[u8]>,
    ) -> Result<bool, NamedSecretError> {
        let id = secret_row_id(name);
        if let Some(value) = value {
            check_value(name, value)?;
            let text =
                std::str::from_utf8(value).map_err(|_| NamedSecretError::ValueNotText { name: name.to_string() })?;
            if !self.write_store()?.change_if_current(&id, version, Some(value))? {
                return Ok(false);
            }
            self.learn(name);
            set_published(name.clone(), Zeroizing::new(text.to_owned()));
        } else {
            let removed = match self.read_store()? {
                Some(store) => store.change_if_current(&id, version, None)?,
                None => version.is_none(),
            };
            if !removed {
                return Ok(false);
            }
            self.forget(name);
            remove_published(name);
        }
        Ok(true)
    }

    /// Whether `name` currently has a valid stored value on this computer.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if the secrets file fails verification or query.
    pub fn contains(&self, name: &SecretName) -> Result<bool, NamedSecretError> {
        let Some(store) = self.read_store()? else {
            return Ok(false);
        };
        store.exists(&secret_row_id(name))
    }

    /// Store `value` under `name`, adding `name` to the vault and publishing it for subsequent local agent panels.
    ///
    /// # Errors
    ///
    /// Returns an error if `value` violates [`check_value`] or the local store is unavailable.
    pub fn put(&self, name: &SecretName, value: &[u8]) -> Result<(), NamedSecretError> {
        check_value(name, value)?;
        let text = Zeroizing::new(
            std::str::from_utf8(value)
                .map_err(|_| NamedSecretError::ValueNotText { name: name.to_string() })?
                .to_owned(),
        );
        let store = self.write_store()?;
        store.write(&secret_row_id(name), value)?;
        self.learn(name);
        set_published(name.clone(), text);
        Ok(())
    }

    /// Remove `name` and its stored value from the local store and published snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if an existing secrets file cannot be verified or updated.
    pub fn remove(&self, name: &SecretName) -> Result<(), NamedSecretError> {
        if let Some(store) = self.read_store()? {
            store.remove(&secret_row_id(name))?;
        }
        self.forget(name);
        remove_published(name);
        Ok(())
    }

    /// Read all configured names from the local store and publish their values for subsequent local agent panels.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if the secrets file fails verification or read, clearing stale published values.
    pub fn refresh(&self) -> Result<Vec<SecretName>, NamedSecretError> {
        let names = self.names();
        if names.is_empty() {
            // Still verify an existing secrets file when present so bad permissions surface in Settings.
            let _ = self.read_store()?;
            publish(BTreeMap::new());
            return Ok(Vec::new());
        }
        let Some(store) = (match self.read_store() {
            Ok(store) => store,
            Err(error) => {
                publish(BTreeMap::new());
                return Err(error);
            }
        }) else {
            publish(BTreeMap::new());
            return Ok(Vec::new());
        };
        let mut values = BTreeMap::new();
        for name in names {
            match store.read(&secret_row_id(&name)) {
                Ok(Some(raw)) => match check_value(&name, &raw) {
                    Ok(()) => {
                        if let Ok(text) = std::str::from_utf8(&raw) {
                            values.insert(name, Zeroizing::new(text.to_owned()));
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            name = %name,
                            code = error.code(),
                            reason = %error,
                            "ignoring invalid stored value for named secret"
                        );
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    publish(BTreeMap::new());
                    return Err(error);
                }
            }
        }
        let present: Vec<SecretName> = values.keys().cloned().collect();
        publish(values);
        Ok(present)
    }

    /// Presence state of `name` on this computer.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if the local store cannot be verified or queried.
    pub fn state(&self, name: &SecretName) -> Result<NamedSecretState, NamedSecretError> {
        Ok(if self.contains(name)? {
            NamedSecretState::Present
        } else {
            NamedSecretState::NoValue
        })
    }
}
