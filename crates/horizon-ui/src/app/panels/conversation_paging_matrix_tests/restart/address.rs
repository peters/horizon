//! The address of a home that a test stops and starts again.

use std::error::Error as _;
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_core::sync::{SyncHomeConfig, SyncHomeService};

/// The ports of this process. The system releases the locks when the process ends.
static OWNED: Mutex<Vec<File>> = Mutex::new(Vec::new());

/// A port that the system does not give to other tests, because it is below the range for port 0.
/// A home can thus release its port for a restart, and find it free again.
///
/// The lock keeps the port for this process while its home is stopped. Without it, the home of
/// another test can take the port. The away device then connects to that home, gets the answer
/// of a removed device, and does not connect again.
fn next_home_port() -> u16 {
    let ports = std::env::temp_dir().join("horizon-test-home-ports");
    std::fs::create_dir_all(&ports).expect("directory of the port locks");
    loop {
        let port = next_candidate();
        let lock = File::create(ports.join(port.to_string())).expect("port lock");
        if lock.try_lock().is_ok() {
            OWNED.lock().unwrap_or_else(PoisonError::into_inner).push(lock);
            return port;
        }
    }
}

fn next_candidate() -> u16 {
    /// Test processes that run together have near process numbers. A short step would thus lead
    /// from a busy port to the first port of another test.
    const STEP: u32 = 6_181;
    static STARTED: AtomicU32 = AtomicU32::new(0);
    let started = STARTED.fetch_add(1, Ordering::Relaxed);
    let number = std::process::id().wrapping_add(started.wrapping_mul(STEP));
    20_000 + u16::try_from(number % 10_000).expect("port number")
}

/// Port 0 takes the next free home port. A restart must bind the same address.
pub(in super::super) fn start_paging_home(config: &SyncHomeConfig) -> SyncHomeService {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let port = if config.port == 0 {
            next_home_port()
        } else {
            config.port
        };
        let error = match SyncHomeService::start(config.clone().with_port(port)) {
            Ok(home) => return home,
            Err(error) => error,
        };
        let port_busy = error
            .source()
            .and_then(|source| source.downcast_ref::<io::Error>())
            .is_some_and(|err| err.kind() == io::ErrorKind::AddrInUse);
        assert!(port_busy && Instant::now() < deadline, "start home failed {error:?}");
        std::thread::sleep(Duration::from_millis(15));
    }
}
