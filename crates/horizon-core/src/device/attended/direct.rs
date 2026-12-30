//! Lifetime of one approved direct desktop. SSH can grant a connection, never carry its pictures or input.
mod local;
mod worker;

pub use local::{LocalDirectDesktop, LocalDirectVideo};

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::Instant;

use horizon_sync_protocol::{
    DIRECT_DESKTOP_LEASE, DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply, MAX_DIRECT_DESKTOP_VIEWERS,
};

use super::{DesktopTarget, DeviceEventWaker, Failure, Profile, transport};

/// The panel alone owns the approval. A published catalog cannot keep the helper running.
pub struct DirectDesktop(Arc<Session>);

#[derive(Clone)]
pub struct DirectDesktopHandle(Weak<Session>);

#[derive(Clone, Copy, Debug, Default)]
pub struct DirectDesktopProgress {
    pub connected: bool,
    pub control: bool,
}

/// Who holds a grant. Several can hold one at the same time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DirectWatcher {
    /// The panel of the owner.
    Here,
    /// A device of Sync. An older hub gives no name.
    Device(String),
}

impl DirectDesktop {
    /// Start one explicit request asynchronously, with no retry or fallback.
    #[must_use]
    pub fn connect(target: impl Into<DesktopTarget>, control: bool, wake: DeviceEventWaker) -> Self {
        let session = Session::new(control, wake);
        let work = Arc::clone(&session);
        let target = target.into();
        if thread::Builder::new()
            .name("direct-desktop".into())
            .spawn(move || worker::run(&work, &target))
            .is_err()
        {
            session.end(Some(Failure::Worker));
        }
        Self(session)
    }

    #[must_use]
    pub fn connected(&self) -> bool {
        self.0.lock().ready
    }

    #[must_use]
    pub fn stopped(&self) -> bool {
        self.0.lock().stopped
    }

    #[must_use]
    pub fn error(&self) -> Option<String> {
        self.0.lock().error.map(|e| e.to_string())
    }

    #[must_use]
    pub fn progress(&self) -> DirectDesktopProgress {
        self.0.progress()
    }

    /// Names of the other devices that have this desktop open. A grant means that the helper
    /// offered a connection. It does not prove that the device connected.
    #[must_use]
    pub fn viewers(&self) -> Vec<String> {
        let state = self.0.lock();
        let live = state.grants.iter().filter(|grant| grant.live());
        live.filter_map(|grant| match &grant.watcher {
            DirectWatcher::Here => None,
            DirectWatcher::Device(name) if name.is_empty() => Some("Another device".to_owned()),
            DirectWatcher::Device(name) => Some(name.clone()),
        })
        .collect()
    }

    #[must_use]
    pub fn handle(&self) -> DirectDesktopHandle {
        DirectDesktopHandle(Arc::downgrade(&self.0))
    }

    pub fn close(&self) {
        self.0.end(None);
    }
}

impl Drop for DirectDesktop {
    fn drop(&mut self) {
        self.close();
    }
}

struct Session {
    control: bool,
    state: Mutex<State>,
    worker: OnceLock<Weak<mio::Waker>>,
    wake: DeviceEventWaker,
}

#[derive(Default)]
struct State {
    ready: bool,
    stopped: bool,
    error: Option<Failure>,
    last_id: u64,
    closing: Vec<u64>,
    grants: Vec<Grant>,
}

impl State {
    fn grant(&mut self, id: u64) -> Option<&mut Grant> {
        self.grants.iter_mut().find(|grant| grant.id == id)
    }
}

// At most one command and one reply can wait. A close takes precedence over a new open.
struct Grant {
    id: u64,
    watcher: DirectWatcher,
    control: bool,
    deadline: Instant,
    phase: Phase,
    reply: Option<Reply>,
    wake: DeviceEventWaker,
}

impl Grant {
    fn live(&self) -> bool {
        self.deadline > Instant::now() && matches!(self.phase, Phase::Active | Phase::Renew | Phase::Renewing(_))
    }
}

enum Phase {
    Open([u8; 32]),
    Opening,
    Active,
    Renew,
    Renewing(Instant),
    Ended,
}

impl Session {
    fn new(control: bool, wake: DeviceEventWaker) -> Arc<Self> {
        Arc::new(Self {
            control,
            wake,
            state: Mutex::default(),
            worker: OnceLock::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn progress(&self) -> DirectDesktopProgress {
        let state = self.lock();
        DirectDesktopProgress {
            connected: state.ready,
            control: self.control && state.ready,
        }
    }

    fn signal(&self) {
        if let Some(wake) = self.worker.get().and_then(Weak::upgrade)
            && let Err(error) = wake.wake()
        {
            tracing::debug!(kind = ?error.kind(), "Desktop worker already closed");
        }
    }

    fn end(&self, error: Option<Failure>) {
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        state.stopped = true;
        state.ready = false;
        state.error = error;
        let old = std::mem::take(&mut state.grants);
        drop(state);
        self.signal();
        for grant in old {
            (grant.wake)();
        }
        (self.wake)();
    }

    fn release(&self, id: u64) {
        let mut state = self.lock();
        let Some(index) = state.grants.iter().position(|grant| grant.id == id) else {
            return;
        };
        let grant = state.grants.remove(index);
        if !matches!(grant.phase, Phase::Open(_) | Phase::Ended) {
            state.closing.push(id);
        }
        drop(state);
        self.signal();
        (grant.wake)();
        (self.wake)();
    }
}

impl DirectDesktopHandle {
    pub(crate) fn progress(&self) -> Option<DirectDesktopProgress> {
        self.0.upgrade().map(|session| session.progress())
    }

    /// The panel of the owner shows the desktop now.
    pub(crate) fn watched_here(&self) -> bool {
        self.0.upgrade().is_some_and(|session| {
            let state = session.lock();
            state
                .grants
                .iter()
                .any(|g| g.watcher == DirectWatcher::Here && g.live())
        })
    }

    pub(crate) fn open(
        &self,
        proof: &[u8],
        control: bool,
        watcher: DirectWatcher,
        wake: DeviceEventWaker,
    ) -> Option<DirectGrant> {
        let session = self.0.upgrade()?;
        let mut state = session.lock();
        if !state.ready || state.grants.len() >= MAX_DIRECT_DESKTOP_VIEWERS || (control && !session.control) {
            return None;
        }
        // The hub can reuse IDs after a restart. Late SSH records must never match a new grant.
        let id = state.last_id.checked_add(1)?;
        state.grants.push(Grant {
            id,
            watcher,
            control,
            wake,
            deadline: Instant::now() + DIRECT_DESKTOP_LEASE,
            phase: Phase::Open(proof.try_into().ok()?),
            reply: None,
        });
        state.last_id = id;
        drop(state);
        session.signal();
        Some(DirectGrant { session, id })
    }
}

/// Held only for one publisher connection. Dropping this object invalidates pending work immediately.
pub(crate) struct DirectGrant {
    session: Arc<Session>,
    id: u64,
}

impl DirectGrant {
    pub(crate) fn belongs_to(&self, handle: &DirectDesktopHandle) -> bool {
        handle.0.ptr_eq(&Arc::downgrade(&self.session))
    }

    pub(crate) fn renew(&self) -> bool {
        let mut state = self.session.lock();
        let Some(grant) = state.grant(self.id) else {
            return false;
        };
        if !matches!(grant.phase, Phase::Active) || grant.reply.is_some() || grant.deadline <= Instant::now() {
            return false;
        }
        grant.phase = Phase::Renew;
        drop(state);
        self.session.signal();
        true
    }

    pub(crate) fn take_reply(&self) -> Option<Reply> {
        let mut state = self.session.lock();
        if let Some(grant) = state.grant(self.id).filter(|g| g.deadline > Instant::now()) {
            return grant.reply.take();
        }
        Some(Reply {
            outcome: Outcome::Closed as i32,
            ..Reply::default()
        })
    }
}

impl Drop for DirectGrant {
    fn drop(&mut self) {
        self.session.release(self.id);
    }
}

#[cfg(test)]
mod tests;
