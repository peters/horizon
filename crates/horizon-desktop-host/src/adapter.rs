//! Own the picker and its private pipes until the transport ends.
use std::io;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Adapter(Child);

impl Adapter {
    pub fn start(control: bool) -> io::Result<(Self, ChildStdin, ChildStdout)> {
        #[cfg(target_os = "linux")]
        let mut cmd = {
            let mut process = Command::new("/usr/bin/python3");
            process.args(["-I", "-B", "-c", include_str!("../platform/linux/host.py")]);
            process
        };
        #[cfg(target_os = "macos")]
        let mut cmd = Command::new(std::env::current_exe()?.with_file_name("horizon-desktop-macos"));
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        compile_error!("desktop sharing requires Linux or macOS");
        if control {
            cmd.arg("--control");
        }
        let mut adapter = Self(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
        let (Some(input), Some(output)) = (adapter.0.stdin.take(), adapter.0.stdout.take()) else {
            return Err(io::Error::other("missing adapter pipes"));
        };
        Ok((adapter, input, output))
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        Ok(self.0.try_wait()?.is_some())
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        // Closing the command pipe releases held input, even while the picker is open.
        drop(self.0.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
