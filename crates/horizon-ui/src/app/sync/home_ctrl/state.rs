//! Cached Home UI state and background worker message types (`W10a`).

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use horizon_core::Config;
use horizon_core::sync::{DEFAULT_HUB_PORT, SyncHomeService, SyncInputOutcome, SyncNodeCatalog};

use crate::app::sync::OldPair;
use crate::home_cli::format::HomeStatusView;

pub(super) const FLAG_STARTING: u8 = 1 << 0;
pub(super) const FLAG_REFRESHING: u8 = 1 << 2;
pub(super) const FLAG_AUTO_STARTED: u8 = 1 << 5;
pub(super) const FLAG_SERVICE_ONLINE: u8 = 1 << 6;
pub(super) const FLAG_PENDING_OUTPUT: u8 = 1 << 7;

#[derive(Clone, Debug)]
pub(in crate::app::sync) struct HomeStartOverrides {
    pub port: u16,
    pub tailnet_ips: Option<Vec<IpAddr>>,
    pub device_name: Option<String>,
    pub dns_name: Option<String>,
}

impl Default for HomeStartOverrides {
    fn default() -> Self {
        Self {
            port: DEFAULT_HUB_PORT,
            tailnet_ips: None,
            device_name: None,
            dns_name: None,
        }
    }
}

#[derive(Default)]
pub(in crate::app::sync) struct HomeUiState {
    bits: u8,
    pub snapshot: Option<HomeStatusView>,
    pub(super) last_refresh: Option<Instant>,
    pub(super) last_service_error: Option<String>,
    pub(super) pending_catalog: Option<SyncNodeCatalog>,
    pub(super) start_gen: Option<u64>,
    pub(super) refresh_gen: Option<u64>,
    pub start_overrides: HomeStartOverrides,
}

impl HomeUiState {
    #[must_use]
    pub(super) const fn has(&self, mask: u8) -> bool {
        (self.bits & mask) != 0
    }

    pub(super) fn set(&mut self, mask: u8, on: bool) {
        if on {
            self.bits |= mask;
        } else {
            self.bits &= !mask;
        }
    }

    #[must_use]
    pub(in crate::app::sync) const fn is_starting(&self) -> bool {
        self.has(FLAG_STARTING)
    }

    #[must_use]
    pub(in crate::app::sync) const fn service_online(&self) -> bool {
        self.has(FLAG_SERVICE_ONLINE)
    }

    #[must_use]
    pub(in crate::app::sync) fn service_error(&self) -> Option<String> {
        self.last_service_error.clone()
    }

    pub(super) fn apply_snapshot(&mut self, status: HomeStatusView) {
        self.snapshot = Some(status);
        self.last_refresh = Some(Instant::now());
    }

    pub(in crate::app::sync) fn clear_inflight_flags(&mut self) {
        self.start_gen = None;
        self.refresh_gen = None;
        self.set(FLAG_STARTING | FLAG_REFRESHING, false);
    }
}

pub(in crate::app::sync) enum HomeWorkerOp {
    Start {
        generation: u64,
        old_pair: OldPair,
        old_home: Option<Arc<Mutex<SyncHomeService>>>,
        root: PathBuf,
        cfg: Box<Config>,
        overrides: HomeStartOverrides,
    },
    Refresh {
        generation: u64,
        service: Arc<Mutex<SyncHomeService>>,
    },
    Stop {
        service: Arc<Mutex<SyncHomeService>>,
    },
    CompleteBoardAction {
        service: Arc<Mutex<SyncHomeService>>,
        device_id: String,
        input_seq: u64,
        outcome: SyncInputOutcome,
        detail: String,
    },
}

pub(in crate::app::sync) type HomeStartedPayload = (Arc<Mutex<SyncHomeService>>, HomeStatusView);

pub(in crate::app::sync) enum HomeWorkerEvent {
    Started {
        generation: u64,
        result: Result<HomeStartedPayload, String>,
    },
    Refreshed {
        generation: u64,
        result: Result<HomeStatusView, String>,
    },
}
