//! A store that locks under a running Horizon: the presence cache must not stand,
//! and the refusal must reach a create before it allocates.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use browserctl_core::remote::{ControlEndpoint, CredentialReference, CredentialStoreKind};

use super::{basic_profile, wait_until};
use crate::remote_browser_credential::{
    CredentialState, CredentialWorkbench, FakeCredentialStore, KeychainState, RemoteCredentialError,
    RemoteCredentialStore,
};

#[test]
fn a_store_that_locks_under_a_running_horizon_reports_locked_without_a_restart() {
    let locked = Arc::new(AtomicBool::new(false));
    let handle = Arc::clone(&locked);
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(FakeCredentialStore::with_shared_lock(Arc::clone(&handle)))
            as Box<dyn RemoteCredentialStore + Send>)
    }));
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    let user = CredentialReference::from("user");
    workbench
        .store_in_keychain("grid", &profile, &user, b"alice")
        .expect("store request accepted");
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Present
    });
    let _ = workbench.take_notices();

    // The daemon behind the store locks. The cached presence must not stand.
    locked.store(true, Ordering::SeqCst);
    workbench.revalidate_on_next_read();
    assert_eq!(
        workbench.readiness(&profile)[0].state,
        CredentialState::Present,
        "the state the person saw stays until the store answers"
    );
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Locked
    });
    // Every later use of the store reports the relock, so a create that resolves
    // this credential is refused with `credentials_not_ready` instead of
    // allocating: the value cannot be read while the store is locked.
    workbench
        .store_in_keychain("grid", &profile, &user, b"alice2")
        .expect("the request reaches the worker");
    wait_until(&mut workbench, |w| !w.is_busy());
    let notices = workbench.take_notices();
    assert!(
        notices
            .iter()
            .any(|notice| notice.error == Some(RemoteCredentialError::Locked)),
        "{notices:?}"
    );
}

#[test]
fn the_workbench_names_the_frame_that_the_next_pass_needs() {
    let locked = Arc::new(AtomicBool::new(false));
    let handle = Arc::clone(&locked);
    let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(FakeCredentialStore::with_shared_lock(Arc::clone(&handle)))
            as Box<dyn RemoteCredentialStore + Send>)
    }));
    assert_eq!(workbench.next_revalidation_in(), None, "nothing is cached yet");
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Missing
    });
    assert!(
        workbench.next_revalidation_in().is_some_and(|due| due > Duration::ZERO),
        "a cached address names the frame of its next pass"
    );
    // A due address is probed by the frame that reads it, so no frame is asked
    // for: that would spin the tab while nothing changes.
    workbench.revalidate_on_next_read();
    assert_eq!(workbench.next_revalidation_in(), None);
}

#[test]
fn every_provider_is_asked_again_even_while_another_probe_is_in_flight() {
    // Settings reads one provider at a time, so a gate for the whole workbench
    // would starve every provider after the first.
    let locked = Arc::new(AtomicBool::new(false));
    let handle = Arc::clone(&locked);
    let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(FakeCredentialStore::with_shared_lock(Arc::clone(&handle)))
            as Box<dyn RemoteCredentialStore + Send>)
    }));
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    let first = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    let mut second = first.clone();
    second.endpoint = ControlEndpoint::parse("https://other.example.net/wd/hub").expect("endpoint");
    let user = CredentialReference::from("user");
    for profile in [&first, &second] {
        workbench
            .store_in_keychain("grid", profile, &user, b"alice")
            .expect("store request accepted");
    }
    wait_until(&mut workbench, |w| {
        w.readiness(&first)[0].state == CredentialState::Present
            && w.readiness(&second)[0].state == CredentialState::Present
    });
    let _ = workbench.take_notices();

    locked.store(true, Ordering::SeqCst);
    workbench.revalidate_on_next_read();
    // Both providers are due in the same pass, though the first sets in_flight.
    let _ = workbench.readiness(&first);
    let _ = workbench.readiness(&second);
    wait_until(&mut workbench, |w| {
        w.readiness(&first)[0].state == CredentialState::Locked
            && w.readiness(&second)[0].state == CredentialState::Locked
    });
}

#[test]
fn service_owner_change_reprobes_immediately_without_waiting_for_ttl() {
    use std::collections::BTreeMap;

    use browserctl_core::remote::RemoteBrowserConfig;

    let locked = Arc::new(AtomicBool::new(false));
    let handle = Arc::clone(&locked);
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(FakeCredentialStore::with_shared_lock(Arc::clone(&handle)))
            as Box<dyn RemoteCredentialStore + Send>)
    }));
    let remote = RemoteBrowserConfig {
        providers: BTreeMap::from([("grid".to_string(), profile.clone())]),
        targets: BTreeMap::new(),
    };
    workbench.track_remote_config(&remote);
    wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
    let user = CredentialReference::from("user");
    workbench
        .store_in_keychain("grid", &profile, &user, b"alice")
        .expect("store request accepted");
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Present
    });
    let generation_before = workbench.generation();

    // Simulate Secret Service daemon restarting locked: NameOwnerChanged must
    // re-probe immediately without calling revalidate_on_next_read().
    locked.store(true, Ordering::SeqCst);
    workbench.notify_service_owner_changed_for_tests(true);
    assert!(
        workbench.generation() > generation_before,
        "owner change must invalidate credential generation"
    );
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Locked
    });
    assert!(workbench.is_store_locked());
    assert_eq!(workbench.locked_collection(), Some("login"));
}

#[test]
fn unlock_coalesces_concurrent_requests_and_refreshes_readiness() {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::channel;

    use browserctl_core::remote::RemoteBrowserConfig;

    use crate::remote_browser_credential::{UnlockOutcome, UnlockState};

    let locked = Arc::new(AtomicBool::new(true));
    let handle = Arc::clone(&locked);
    let profile = basic_profile(CredentialStoreKind::OsKeychain, CredentialStoreKind::Session);
    let locator = super::locator(&profile, "user");
    let mut store = FakeCredentialStore::with_shared_lock(Arc::clone(&handle));
    locked.store(false, Ordering::SeqCst);
    store.put(&locator, b"alice").expect("seed secret");
    locked.store(true, Ordering::SeqCst);

    let (gate_tx, gate_rx) = channel::<()>();
    let gate_rx = Arc::new(std::sync::Mutex::new(gate_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_worker = Arc::clone(&calls);
    let unlock_flag = Arc::clone(&locked);

    let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
    }))
    .with_unlocker(
        Arc::new(move |_timeout| {
            calls_worker.fetch_add(1, Ordering::SeqCst);
            let _ = gate_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(Duration::from_secs(5));
            unlock_flag.store(false, Ordering::SeqCst);
            UnlockOutcome::Unlocked {
                collection: Some("login".into()),
                already_unlocked: false,
            }
        }),
        true,
    );
    let remote = RemoteBrowserConfig {
        providers: BTreeMap::from([("grid".to_string(), profile.clone())]),
        targets: BTreeMap::new(),
    };
    workbench.track_remote_config(&remote);
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Locked
    });
    assert_eq!(workbench.locked_collection(), Some("login"));

    let first = workbench.request_unlock(Duration::from_secs(10));
    let second = workbench.request_unlock(Duration::from_secs(10));
    assert!(workbench.is_unlocking());
    assert!(workbench.is_busy());
    gate_tx.send(()).expect("release unlock");

    wait_until(&mut workbench, |w| {
        !w.is_unlocking() && w.readiness(&profile)[0].state == CredentialState::Present
    });
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "concurrent unlock requests must coalesce onto one prompt"
    );
    let expected = UnlockOutcome::Unlocked {
        collection: Some("login".into()),
        already_unlocked: false,
    };
    assert_eq!(first.try_recv(), Ok(expected.clone()));
    assert_eq!(second.try_recv(), Ok(expected.clone()));
    assert_eq!(workbench.unlock_state(), &UnlockState::Finished(expected));
    assert!(!workbench.is_store_locked());
    assert_eq!(workbench.locked_collection(), None);

    // A later relock clears the stale Unlocked finish state so the UI never displays
    // "Unlocked" beside a Locked badge.
    locked.store(true, Ordering::SeqCst);
    workbench.notify_service_owner_changed_for_tests(false);
    wait_until(&mut workbench, |w| {
        w.readiness(&profile)[0].state == CredentialState::Locked
    });
    assert_eq!(workbench.unlock_state(), &UnlockState::Idle);
}

#[test]
fn unlock_dismissed_timed_out_and_unsupported_preserve_locked_state() {
    use crate::remote_browser_credential::{FakeUnlockMode, UnlockOutcome};

    for (mode, expected) in [
        (
            FakeUnlockMode::Dismiss,
            UnlockOutcome::Dismissed {
                collection: Some("login".into()),
            },
        ),
        (
            FakeUnlockMode::TimeOut,
            UnlockOutcome::TimedOut {
                collection: Some("login".into()),
            },
        ),
    ] {
        let mut store = FakeCredentialStore::new();
        store.lock();
        store.set_unlock_mode(mode);
        let mut workbench = CredentialWorkbench::with_opener(Box::new(move || {
            Ok(Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
        }));
        wait_until(&mut workbench, |w| w.keychain_state() == &KeychainState::Available);
        let rx = workbench.request_unlock(Duration::from_secs(5));
        wait_until(&mut workbench, |w| !w.is_unlocking());
        assert_eq!(rx.try_recv(), Ok(expected));
        assert!(workbench.is_store_locked());
        assert_eq!(workbench.locked_collection(), Some("login"));
    }

    let mut store = FakeCredentialStore::new();
    store.lock();
    let mut unsupported = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
    }))
    .with_unlocker(Arc::new(|_| UnlockOutcome::Unsupported), false);
    wait_until(&mut unsupported, |w| w.keychain_state() == &KeychainState::Available);
    assert!(!unsupported.can_unlock());
    let rx = unsupported.request_unlock(Duration::from_secs(5));
    assert_eq!(rx.try_recv(), Ok(UnlockOutcome::Unsupported));
}
