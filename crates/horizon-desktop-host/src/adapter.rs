use std::io;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crate::Bridge;

pub struct Adapter {
    pub source: Arc<Bridge>,
    child: Option<Child>,
}

#[cfg(target_os = "linux")]
fn command() -> io::Result<Command> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|s| s.is_empty()) || std::env::var_os("WAYLAND_SOCKET").is_some()
    {
        return Err(io::Error::other("start inside your GNOME Wayland session"));
    }
    let mut process = Command::new("/usr/bin/python3");
    process.args(["-I", "-B", "-c", include_str!("../platform/linux/host.py")]);
    Ok(process)
}

#[cfg(target_os = "macos")]
fn command() -> io::Result<Command> {
    Ok(Command::new(
        std::env::current_exe()?.with_file_name("horizon-desktop-macos"),
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn command() -> io::Result<Command> {
    Err(io::Error::other("requires Linux or macOS"))
}

impl Adapter {
    pub fn start(control: bool, stopped: Arc<AtomicBool>) -> io::Result<Self> {
        let mut cmd = command()?;
        if control {
            cmd.arg("--control");
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let source = match (child.stdin.take(), child.stdout.take()) {
            (Some(stdin), Some(stdout)) => Bridge::spawn(control, stopped, stdin, stdout),
            _ => Err(io::Error::other("missing adapter pipes")),
        };
        match source {
            Ok(source) => Ok(Self {
                source,
                child: Some(child),
            }),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(err)
            }
        }
    }

    pub fn close(&mut self) {
        self.source.stop();
        let Some(mut child) = self.child.take() else { return };
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.close();
    }
}
