//! Own the picker and its private pipes until the transport ends.
use std::io;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Adapter(Child);

#[cfg(target_os = "linux")]
fn linux_host() -> Command {
    let script = concat!(
        include_str!("../platform/linux/remember.py"),
        "\n",
        include_str!("../platform/linux/managed.py"),
        "\n",
        include_str!("../platform/linux/unattended.py"),
        "\n",
        include_str!("../platform/linux/video.py"),
        "\n",
        include_str!("../platform/linux/personal.py"),
        "\n",
        include_str!("../platform/linux/host.py")
    );
    let mut command = Command::new("/usr/bin/python3");
    command.args(["-I", "-B", "-c", script]);
    command
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ControlPreference {
    Remember,
    Forget,
}

#[cfg(target_os = "linux")]
impl ControlPreference {
    pub fn command(self) -> Command {
        let flag = match self {
            Self::Remember => "--remember-control",
            Self::Forget => "--forget-control",
        };
        let mut command = linux_host();
        // Settings use the account's home directory, never the caller's desktop or input.
        command.arg(flag).env_clear().stdin(Stdio::null());
        command
    }

    pub fn apply(self) -> io::Result<()> {
        if self.command().status()?.success() {
            Ok(())
        } else {
            Err(io::Error::other("GNOME control settings were not updated"))
        }
    }
}

fn platform() -> io::Result<Command> {
    #[cfg(target_os = "linux")]
    {
        let cmd = linux_host();
        std::fs::metadata(cmd.get_program())?;
        Ok(cmd)
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Command::new(
            std::env::current_exe()?.with_file_name("horizon-desktop-macos"),
        ))
    }
}

pub(super) fn personal_consent(request: Option<bool>) -> io::Result<Child> {
    let mut cmd = platform()?;
    if let Some(control) = request {
        cmd.arg("--personal-setup").stdin(Stdio::piped());
        if control {
            cmd.arg("--control");
        }
    } else {
        cmd.arg("--personal-forget").stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
}

pub(crate) type Source = (Adapter, ChildStdin, ChildStdout);

impl Adapter {
    pub(super) fn personal(control: bool) -> io::Result<Source> {
        let mut cmd = platform()?;
        cmd.args(["--personal", "--video"]).stderr(Stdio::null());
        if control {
            cmd.arg("--control");
        }
        Self::spawn(cmd)
    }

    pub(super) fn start(access: &super::Access, video: bool) -> io::Result<Source> {
        let mut cmd = platform()?;
        #[cfg(target_os = "linux")]
        match access {
            super::Access::Attended(_) => {}
            // The desktop identity and bus come from the seat, never from an SSH environment.
            super::Access::Managed(session) => {
                cmd.env_clear().args(["--managed", session.operator()]);
            }
            super::Access::Unattended => {
                cmd.env_clear().arg("--unattended");
            }
        }
        if video {
            cmd.arg("--video");
        }
        if access.control() {
            cmd.arg("--control");
        }
        Self::spawn(cmd)
    }

    pub(crate) fn spawn(mut cmd: Command) -> io::Result<Source> {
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
