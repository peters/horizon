//! A single compare-and-swap row in the owning vault. This row is outside
//! `named/` and contains references only. It never enters an agent environment.
use super::{NamedSecretVault, SecretName};
use crate::remote_browser_credential::test_access::{TestAccount, TestScope};
use horizon_sync_protocol::{HomeSettingsOutcome as Outcome, HomeTestNames};
use serde::{Deserialize, Serialize};

type Version = (i64, i64);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Binding {
    username: String,
    access_key: String,
    user_version: Version,
    key_version: Version,
}

impl Binding {
    fn capture(vault: &NamedSecretVault, names: &HomeTestNames) -> Result<Self, Outcome> {
        if !names.is_test_pair() {
            return Err(Outcome::Invalid);
        }
        let version = |name| {
            let name = SecretName::parse(name).map_err(|_| Outcome::Invalid)?;
            vault
                .revision(&name)
                .map_err(|_| Outcome::Failed)?
                .ok_or(Outcome::Stale)
        };
        Ok(Self {
            username: names.username.clone(),
            access_key: names.access_key.clone(),
            user_version: version(&names.username)?,
            key_version: version(&names.access_key)?,
        })
    }

    fn includes(&self, name: &str) -> bool {
        name == self.username || name == self.access_key
    }

    fn configured(&self, names: &[String]) -> bool {
        names.contains(&self.username) && names.contains(&self.access_key)
    }

    fn resolve(&self, vault: &NamedSecretVault) -> Option<TestAccount> {
        let names = HomeTestNames {
            username: self.username.clone(),
            access_key: self.access_key.clone(),
        };
        if Self::capture(vault, &names).ok()? != *self {
            return None;
        }
        let read = |name| vault.value(&SecretName::parse(name).ok()?).ok()?;
        let pair = TestAccount::new(read(&self.username)?, read(&self.access_key)?).ok()?;
        (Self::capture(vault, &names).ok()? == *self).then_some(pair)
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Grants {
    web: Option<Binding>,
    apps: Option<Binding>,
}

impl Grants {
    pub(crate) fn saved(&self) -> (bool, bool) {
        (self.web.is_some(), self.apps.is_some())
    }

    pub(crate) fn uses(&self, name: &str) -> (bool, bool) {
        let found = |binding: &Binding| binding.includes(name);
        (
            self.web.as_ref().is_some_and(found),
            self.apps.as_ref().is_some_and(found),
        )
    }

    pub(crate) fn missing(&self, names: &[String]) -> (bool, bool) {
        let absent = |binding: &Binding| !binding.configured(names);
        (
            self.web.as_ref().is_some_and(absent),
            self.apps.as_ref().is_some_and(absent),
        )
    }
}

pub(crate) struct Restored {
    pub node: String,
    pub grants: Grants,
    pub web: Option<TestAccount>,
    pub apps: Option<TestAccount>,
}

pub(crate) struct Update {
    id: String,
    pub expected: Option<Version>,
    pub grants: Grants,
    changed: bool,
}

fn row(node: &str) -> String {
    format!("test-access/v1/{node}")
}

impl NamedSecretVault {
    fn test_grant_version(&self, node: &str) -> Result<Option<Version>, Outcome> {
        let Some(store) = self.read_store().map_err(|_| Outcome::Failed)? else {
            return Ok(None);
        };
        store.revision(&row(node)).map_err(|_| Outcome::Failed)
    }

    pub(crate) fn test_grants(&self, node: &str) -> Result<Update, Outcome> {
        let id = row(node);
        let expected = self.test_grant_version(node)?;
        let grants = if expected.is_some() {
            let store = self.read_store().map_err(|_| Outcome::Failed)?.ok_or(Outcome::Stale)?;
            let bytes = store.read(&id).map_err(|_| Outcome::Failed)?.ok_or(Outcome::Stale)?;
            if store.revision(&id).map_err(|_| Outcome::Failed)? != expected {
                return Err(Outcome::Stale);
            }
            serde_json::from_slice(&bytes).map_err(|_| Outcome::Failed)?
        } else {
            Grants::default()
        };
        Ok(Update {
            id,
            expected,
            grants,
            changed: false,
        })
    }

    pub(crate) fn restore_test_grants(&self, node: String) -> Result<Restored, Outcome> {
        let update = self.test_grants(&node)?;
        let grants = update.grants;
        let names = self.names();
        let resolve = |binding: &Binding| {
            let enabled = |name: &str| names.iter().any(|entry| entry.as_str() == name);
            if enabled(&binding.username) && enabled(&binding.access_key) {
                binding.resolve(self)
            } else {
                None
            }
        };
        let web = grants.web.as_ref().and_then(resolve);
        let apps = grants.apps.as_ref().and_then(resolve);
        if update.expected != self.test_grant_version(&node)? {
            return Err(Outcome::Stale);
        }
        Ok(Restored {
            node,
            grants,
            web,
            apps,
        })
    }

    pub(crate) fn prepare_test_grants(
        &self,
        node: &str,
        scope: TestScope,
        remember: Option<&HomeTestNames>,
    ) -> Result<Update, Outcome> {
        let mut update = self.test_grants(node)?;
        let binding = remember.map(|names| Binding::capture(self, names)).transpose()?;
        if scope.web() {
            update.changed |= update.grants.web != binding;
            update.grants.web.clone_from(&binding);
        }
        if scope.apps() {
            update.changed |= update.grants.apps != binding;
            update.grants.apps = binding;
        }
        Ok(update)
    }

    pub(crate) fn save_test_grants(&self, update: &Update) -> Result<(), Outcome> {
        let store = self.read_store().map_err(|_| Outcome::Failed)?;
        if !update.changed {
            // A concurrent withdrawal must also win against a repeated approval
            // that looked like a no-op when the worker prepared it.
            let current = match store {
                Some(store) => store.revision(&update.id).map_err(|_| Outcome::Failed)?,
                None => None,
            };
            return (current == update.expected).then_some(()).ok_or(Outcome::Stale);
        }
        let data = (update.grants != Grants::default())
            .then(|| serde_json::to_vec(&update.grants))
            .transpose()
            .map_err(|_| Outcome::Failed)?;
        // A persistent grant always uses a pair in the existing vault. Never
        // create a missing vault or put these records in the settings store.
        let store = store.ok_or(Outcome::Stale)?;
        if !store
            .change_if_current(&update.id, update.expected, data.as_deref())
            .map_err(|_| Outcome::Failed)?
        {
            return Err(Outcome::Stale);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named_secrets::SecretStore;

    #[test]
    fn sync_remember_scopes_metadata_to_one_node_and_rejects_stale_updates_and_unknown_names() {
        let vault = NamedSecretVault::from_memory(SecretStore::in_memory().expect("vault"));
        let names = HomeTestNames {
            username: "QA_BROWSERSTACK_USERNAME".into(),
            access_key: "QA_BROWSERSTACK_ACCESS_KEY".into(),
        };
        for name in [&names.username, &names.access_key] {
            vault
                .put(&SecretName::parse(name).expect("name"), b"sample")
                .expect("save");
        }
        let first = vault
            .prepare_test_grants("office", TestScope::Websites, Some(&names))
            .expect("web");
        let stale = vault
            .prepare_test_grants("office", TestScope::Apps, Some(&names))
            .expect("apps");
        vault.save_test_grants(&first).expect("commit");
        assert_eq!(vault.save_test_grants(&stale), Err(Outcome::Stale));
        let other = vault.restore_test_grants("studio".into()).expect("other");
        assert_eq!(other.grants.saved(), (false, false));
        assert!(other.web.is_none() && other.apps.is_none());
        let home = vault.restore_test_grants("office".into()).expect("home");
        assert!(home.web.is_some() && home.apps.is_none());
        vault.set_secret_names(&[]);
        let unknown = vault
            .restore_test_grants("office".into())
            .expect("no longer configured");
        assert!(unknown.web.is_none());
        assert_eq!(unknown.grants.saved(), (true, false));
        let repeat = vault.test_grants("office").expect("unchanged");
        let revoke = vault
            .prepare_test_grants("office", TestScope::Websites, None)
            .expect("revoke");
        vault.save_test_grants(&revoke).expect("withdraw");
        assert_eq!(vault.save_test_grants(&repeat), Err(Outcome::Stale));
    }
}
