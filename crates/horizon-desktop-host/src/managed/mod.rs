//! A service activated on a local socket. The SSH relay never runs as the desktop user.
mod policy;
pub(crate) mod relay;

use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::fstat;
use rustix::net::{SocketType, sockopt};
use rustix::process::{geteuid, getuid};

const RECHECK: Duration = Duration::from_millis(500);

fn socket_path(control: bool) -> &'static str {
    if control {
        "/run/horizon-desktop/control.sock"
    } else {
        "/run/horizon-desktop/view.sock"
    }
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Managed desktop access denied")
}

fn seconds() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| denied())
}

#[derive(Clone, Copy)]
struct Request {
    desktop: u32,
    operator: u32,
    control: bool,
}

impl Request {
    fn from_connection(input: &impl AsFd, output: &impl AsFd) -> io::Result<Self> {
        let desktop = getuid();
        let rx = fstat(input)?;
        let tx = fstat(output)?;
        if desktop.is_root()
            || desktop != geteuid()
            || (rx.st_dev, rx.st_ino) != (tx.st_dev, tx.st_ino)
            || sockopt::socket_type(input)? != SocketType::STREAM
        {
            return Err(denied());
        }
        let stream = UnixStream::from(input.as_fd().try_clone_to_owned()?);
        let address = stream.local_addr()?;
        let path = address.as_pathname().ok_or_else(denied)?;
        let control = [false, true]
            .into_iter()
            .find(|mode| Path::new(socket_path(*mode)) == path)
            .ok_or_else(denied)?;
        let operator = sockopt::socket_peercred(&stream)?.uid;
        if operator.is_root() || operator == desktop {
            return Err(denied());
        }
        Ok(Self {
            desktop: desktop.as_raw(),
            operator: operator.as_raw(),
            control,
        })
    }

    fn audit(self, event: &str) {
        let mode = if self.control { "control" } else { "view" };
        eprintln!(
            "managed-desktop event={event} operator_uid={} desktop_uid={} mode={mode}",
            self.operator, self.desktop
        );
    }
}

pub(crate) struct Session {
    request: Request,
    grant: policy::Grant,
    next_check: Instant,
    deadline: Instant,
}

impl Session {
    fn admit(request: Request) -> io::Result<Self> {
        let now = seconds()?;
        let grant = policy::authorize(policy::load(request.control)?, request, now)?;
        // A backwards clock adjustment must never extend an existing session.
        let lifetime = Duration::from_secs(grant.expires - now).min(super::SESSION_LIMIT);
        let start = Instant::now();
        Ok(Self {
            request,
            grant,
            next_check: start + RECHECK,
            deadline: start + lifetime,
        })
    }

    pub(crate) fn control(&self) -> bool {
        self.request.control
    }

    pub(crate) fn operator(&self) -> &str {
        &self.grant.label
    }

    pub(crate) fn check(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if now >= self.next_check || now >= self.deadline {
            if now >= self.deadline
                || !policy::load(self.request.control)
                    .and_then(|document| Ok(self.grant.current(&document, seconds()?)))
                    .unwrap_or(false)
            {
                self.request.audit("revoked");
                return Err(denied());
            }
            self.next_check = now + RECHECK;
        }
        Ok(())
    }
}

pub(crate) fn separate_audit_channel() -> bool {
    let (Ok(input), Ok(output), Ok(audit)) = (fstat(io::stdin()), fstat(io::stdout()), fstat(io::stderr())) else {
        return false;
    };
    [input, output]
        .iter()
        .all(|fd| (fd.st_dev, fd.st_ino) != (audit.st_dev, audit.st_ino))
}

pub(crate) fn serve(direct: bool) -> io::Result<()> {
    let request = Request::from_connection(&io::stdin(), &io::stdout()).map_err(|_| {
        eprintln!("managed-desktop event=invalid-channel");
        denied()
    })?;
    let session = Session::admit(request).map_err(|_| {
        request.audit("denied");
        denied()
    })?;
    request.audit("authorized");
    let result = super::run(&mut super::Access::Managed(session), direct);
    request.audit(if result.is_ok() { "closed" } else { "terminated" });
    result
}

#[cfg(test)]
mod tests;
