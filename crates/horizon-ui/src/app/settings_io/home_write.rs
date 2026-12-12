//! Preserve the order of home and local writes without blocking the UI.
//! A local save can enter the queue after the worker commits a home edit
//! but before the UI sees its reply. Both need the same committed fields.

use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

use horizon_core::{Config, sync::home_settings::merge_home_settings};

use super::SettingsWrite;

struct Committed {
    before: Box<Config>,
    saved: Box<Config>,
}

#[derive(Clone, Default)]
pub(super) struct HomeWrite(Arc<OnceLock<Committed>>);

impl HomeWrite {
    pub(super) fn record(&self, before: Box<Config>, saved: Box<Config>) {
        if before != saved {
            let _ = self.0.set(Committed { before, saved });
        }
    }

    pub(super) fn carry_into(earlier: Option<&Self>, write: SettingsWrite) -> SettingsWrite {
        let Some(change) = earlier.and_then(|home| home.0.get()) else {
            return write;
        };
        let mut config = match write {
            SettingsWrite::Config(config) => config,
            SettingsWrite::Text(text) => match Config::from_yaml(&text) {
                Ok(config) => Box::new(config),
                Err(_) => return SettingsWrite::Text(text),
            },
        };
        merge_home_settings(&change.before, &change.saved, &mut config);
        SettingsWrite::Config(config)
    }
}

#[derive(Default)]
struct Pending {
    write: HomeWrite,
    open_editor: bool,
}

#[derive(Default)]
pub(super) struct HomeWrites(RefCell<Option<Pending>>);

pub(in crate::app) struct Adoption {
    pub(in crate::app) config: Option<Config>,
    pub(in crate::app) open_editor: bool,
}

impl HomeWrites {
    pub(super) fn begin(&self) -> HomeWrite {
        let pending = Pending::default();
        let write = pending.write.clone();
        self.0.replace(Some(pending));
        write
    }

    pub(super) fn cancel(&self) {
        self.0.take();
    }

    pub(super) fn pending(&self) -> Option<HomeWrite> {
        self.0.borrow().as_ref().map(|pending| pending.write.clone())
    }

    /// The editor can mutate the vault independently. Open it on the new
    /// baseline, after the write completes. A second toggle cancels the first.
    pub(super) fn defer_toggle(&self) -> bool {
        let mut state = self.0.borrow_mut();
        if let Some(pending) = state.as_mut() {
            pending.open_editor = !pending.open_editor;
            return true;
        }
        false
    }

    pub(super) fn finish(&self, current: &Config) -> Adoption {
        let pending = self.0.take();
        let config = pending.as_ref().and_then(|pending| {
            let change = pending.write.0.get()?;
            let mut merged = current.clone();
            merge_home_settings(&change.before, &change.saved, &mut merged);
            Some(merged)
        });
        Adoption {
            config,
            open_editor: pending.is_some_and(|p| p.open_editor),
        }
    }
}
