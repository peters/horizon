//! The control socket gets its name only when its mode is right.

use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use horizon_core::HorizonHome;
use horizon_core::restart_drain::RestartDrain;
use horizon_core::sync::SyncHomeService;

use super::super::ipc::{
    CONTROL_SOCKET_NAME, CONTROL_SUBDIR, ControlIpcError, ControlRequest, ControlResponse, ControlServer,
    STAGED_SOCKET_NAME, send_control_request,
};
use super::{private_home, start_test_home_service};
use crate::app::headless::HeadlessStopHandle;

fn bind(home: &HorizonHome, service: &Arc<Mutex<SyncHomeService>>) -> Result<ControlServer, ControlIpcError> {
    ControlServer::bind(
        home,
        Arc::clone(service),
        HeadlessStopHandle::new(),
        RestartDrain::new(),
    )
}

#[test]
fn control_socket_is_never_visible_with_wide_rights() {
    const BINDS: usize = 60;
    let temp = tempfile::tempdir().expect("temp");
    let home = private_home(&temp);
    let service = start_test_home_service(&home);
    let ctl_dir = home.prepare_private_subdir(CONTROL_SUBDIR).expect("ctl dir");
    let sock_path = ctl_dir.join(CONTROL_SOCKET_NAME);
    let done = AtomicBool::new(false);
    let seen = AtomicUsize::new(0);

    let wide = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut wide = Vec::new();
            while !done.load(Ordering::Acquire) {
                if let Ok(meta) = std::fs::symlink_metadata(&sock_path) {
                    seen.fetch_add(1, Ordering::Release);
                    let mode = meta.permissions().mode() & 0o777;
                    if mode != 0o600 {
                        wide.push(format!("{mode:o}"));
                    }
                }
            }
            wide
        });
        let results: Vec<_> = (0..BINDS)
            .map(|_| {
                let before = seen.load(Ordering::Acquire);
                let server = bind(&home, &service);
                // The reader must see each socket, or the test proves nothing.
                let deadline = Instant::now() + Duration::from_secs(5);
                while server.is_ok() && seen.load(Ordering::Acquire) == before && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                (server.map(drop), seen.load(Ordering::Acquire) > before)
            })
            .collect();
        done.store(true, Ordering::Release);
        let wide = reader.join().expect("reader");
        for (result, was_seen) in results {
            result.expect("bind");
            assert!(was_seen, "the reader did not see a socket");
        }
        wide
    });

    assert!(wide.is_empty(), "the socket was visible with the modes {wide:?}");
    service.lock().expect("lock").stop(Duration::from_secs(1));
}

#[test]
fn control_socket_replaces_the_second_name_that_a_crash_left() {
    let temp = tempfile::tempdir().expect("temp");
    let home = private_home(&temp);
    let service = start_test_home_service(&home);
    let ctl_dir = home.prepare_private_subdir(CONTROL_SUBDIR).expect("ctl dir");
    let staged = ctl_dir.join(STAGED_SOCKET_NAME);
    let victim = temp.path().join("victim-file");
    std::fs::write(&victim, b"keep").expect("victim");
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o640)).expect("chmod victim");

    drop(UnixListener::bind(&staged).expect("a socket that a crash left"));
    for _ in 0..2 {
        let server = bind(&home, &service).expect("bind over the leftover");
        assert!(matches!(
            send_control_request(&home, &ControlRequest::Status),
            Ok(ControlResponse::Status(_))
        ));
        assert!(std::fs::symlink_metadata(&staged).is_err(), "the second name is gone");
        drop(server);
        assert!(std::fs::symlink_metadata(ctl_dir.join(CONTROL_SOCKET_NAME)).is_err());
        // The second round starts with a symbolic link; only the link goes away.
        symlink(&victim, &staged).expect("symlink");
    }
    assert_eq!(std::fs::read(&victim).expect("victim"), b"keep");
    let mode = std::fs::metadata(&victim).expect("victim").permissions().mode() & 0o777;
    assert_eq!(mode, 0o640, "the target of the link keeps its mode");
    service.lock().expect("lock").stop(Duration::from_secs(1));
}

#[test]
fn homes_that_start_at_the_same_time_leave_one_that_answers() {
    const STARTS: usize = 4;
    let temp = tempfile::tempdir().expect("temp");
    let home = private_home(&temp);
    let service = start_test_home_service(&home);
    let sock_path = home
        .prepare_private_subdir(CONTROL_SUBDIR)
        .expect("ctl dir")
        .join(CONTROL_SOCKET_NAME);

    for _ in 0..10 {
        let barrier = Barrier::new(STARTS);
        let results: Vec<_> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..STARTS)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        bind(&home, &service)
                    })
                })
                .collect();
            starts.into_iter().map(|start| start.join().expect("start")).collect()
        });
        let refused = results
            .iter()
            .filter(|result| matches!(result, Err(ControlIpcError::AlreadyRunning)))
            .count();
        assert_eq!(refused, STARTS - 1, "one home runs and each other one is refused");
        assert!(matches!(
            send_control_request(&home, &ControlRequest::Status),
            Ok(ControlResponse::Status(_))
        ));
        let meta = std::fs::symlink_metadata(&sock_path).expect("the socket of the home that runs");
        assert!(meta.file_type().is_socket());
        drop(results);
        assert!(
            std::fs::symlink_metadata(&sock_path).is_err(),
            "its end removes the socket"
        );
    }
    service.lock().expect("lock").stop(Duration::from_secs(1));
}
