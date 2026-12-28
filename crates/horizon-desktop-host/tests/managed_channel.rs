//! Only the Linux host supports the socket-activated service.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn managed_session_keeps_diagnostics_off_both_desktop_descriptors() {
    // A socket pair has no valid service path, so the worker must deny it without starting capture.
    for (same_channel, alias) in [(true, None), (true, Some(1)), (false, Some(0)), (false, Some(1))] {
        let (input, mut caller) = UnixStream::pair().unwrap();
        let (other, mut receiver) = UnixStream::pair().unwrap();
        let output = if same_channel {
            input.try_clone().unwrap()
        } else {
            other
        };
        let audit = match alias {
            Some(0) => Stdio::from(OwnedFd::from(input.try_clone().unwrap())),
            Some(_) => Stdio::from(OwnedFd::from(output.try_clone().unwrap())),
            None => Stdio::piped(),
        };
        let result = Command::new(env!("CARGO_BIN_EXE_horizon-desktop-host"))
            .arg("--managed-session")
            .stdin(OwnedFd::from(input))
            .stdout(OwnedFd::from(output))
            .stderr(audit)
            .output()
            .unwrap();
        assert!(!result.status.success());
        if alias.is_none() {
            assert!(result.stderr.starts_with(b"managed-desktop event=invalid-channel"));
        }
        assert_empty(&mut caller);
        if !same_channel {
            assert_empty(&mut receiver);
        }
    }
}

fn assert_empty(stream: &mut UnixStream) {
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
}
