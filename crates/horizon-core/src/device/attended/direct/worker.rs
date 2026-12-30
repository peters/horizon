use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Instant;

use horizon_sync_protocol::is_direct_desktop_ipv4;
use mio::{Events, Interest, Poll, Token, Waker};

use super::{DIRECT_DESKTOP_LEASE, DesktopTarget, Failure, Outcome, Phase, Profile, Reply, Session, transport};

const MAX_LINE: usize = 128;

fn mode(control: bool) -> &'static str {
    if control { "control" } else { "view" }
}

pub(super) fn run(session: &Session, target: &DesktopTarget) {
    let open = || {
        let (local, peer) = UnixStream::pair().map_err(|_| Failure::Launch)?;
        let (child, profile) = transport::launch(target, session.control, peer, || session.lock().stopped)?;
        Ok((local, child, profile))
    };
    match open() {
        Ok((stream, mut child, profile)) => {
            drive(session, profile, &stream);
            transport::reap(&mut child);
        }
        Err(error) => session.end(Some(error)),
    }
}

pub(super) fn drive(session: &Session, profile: Profile, stream: &UnixStream) {
    let result = run_channel(session, profile, stream);
    session.end(result.err());
    if let Err(error) = stream.shutdown(Shutdown::Both) {
        tracing::debug!(kind=?error.kind(), "Direct desktop channel already closed");
    }
}

fn run_channel(session: &Session, profile: Profile, stream: &UnixStream) -> Result<(), Failure> {
    let expected = format!("READY {} {}", profile.reply(), mode(session.control));
    let refusal = profile.refusal();
    let setup = || -> io::Result<_> {
        stream.set_nonblocking(true)?;
        let mut reader = mio::net::UnixStream::from_std(stream.try_clone()?);
        let poll = Poll::new()?;
        poll.registry().register(&mut reader, Token(0), Interest::READABLE)?;
        let waker = Arc::new(Waker::new(poll.registry(), Token(1))?);
        Ok((reader, poll, waker))
    };
    let (mut reader, mut poll, waker) = setup().map_err(|_| Failure::Worker)?;
    session
        .worker
        .set(Arc::downgrade(&waker))
        .map_err(|_| Failure::Worker)?;
    let mut events = Events::with_capacity(2);
    let mut bytes = [0; 512];
    let mut partial = String::new();
    let mut ready = false;
    let limit = Instant::now() + transport::APPROVAL_LIMIT;
    loop {
        let now = Instant::now();
        if !ready && now >= limit {
            return Err(Failure::Timeout);
        }
        let deadline = service(session, stream, now)?.or((!ready).then_some(limit));
        let count = match reader.read(&mut bytes) {
            Ok(0) => return Err(if ready { Failure::Closed } else { refusal }),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let timeout = deadline.map(|at| at.saturating_duration_since(Instant::now()));
                poll.poll(&mut events, timeout).map_err(|_| Failure::Worker)?;
                continue;
            }
            Err(_) => return Err(Failure::Closed),
        };
        for (i, &byte) in bytes[..count].iter().enumerate() {
            if byte == b'\n' {
                if ready {
                    accept(session, parse(&partial).ok_or(Failure::Protocol)?)?;
                } else {
                    if partial != expected || i + 1 != count {
                        return Err(refusal);
                    }
                    let mut state = session.lock();
                    if state.stopped {
                        return Err(Failure::Closed);
                    }
                    state.ready = true;
                    ready = true;
                    drop(state);
                    (session.wake)();
                }
                partial.clear();
            } else if (b' '..=b'~').contains(&byte) && partial.len() < MAX_LINE {
                partial.push(char::from(byte));
            } else {
                return Err(Failure::Protocol);
            }
        }
    }
}

// A command is under 128 bytes on the nonblocking local socket. A blocked or partial write
// ends the SSH channel instead of retaining a command across cancellation or lease expiry.
fn service(session: &Session, mut stream: &UnixStream, now: Instant) -> Result<Option<Instant>, Failure> {
    let mut state = session.lock();
    if state.stopped {
        return Err(Failure::Closed);
    }
    let expired: Vec<_> = state
        .grants
        .iter()
        .filter(|g| g.deadline <= now)
        .map(|g| g.id)
        .collect();
    if !expired.is_empty() {
        drop(state);
        for id in expired {
            session.release(id);
        }
        state = session.lock();
        if state.stopped {
            return Err(Failure::Closed);
        }
    }
    let mut send = |text: &str| stream.write_all(text.as_bytes()).map_err(|_| Failure::Closed);
    for id in std::mem::take(&mut state.closing) {
        send(&format!("CLOSE {id}\n"))?;
    }
    for grant in &mut state.grants {
        let id = grant.id;
        match &grant.phase {
            Phase::Open(digest) => {
                use std::fmt::Write as _;
                let mut line = format!("OPEN {id} {} ", mode(grant.control));
                for byte in digest {
                    write!(line, "{byte:02x}").map_err(|_| Failure::Worker)?;
                }
                line.push('\n');
                send(&line)?;
                grant.phase = Phase::Opening;
            }
            Phase::Renew => {
                send(&format!("RENEW {id}\n"))?;
                grant.phase = Phase::Renewing(now);
            }
            _ => {}
        }
    }
    Ok(state.grants.iter().map(|grant| grant.deadline).min())
}

fn parse(line: &str) -> Option<Reply> {
    let mut fields = line.split(' ');
    let kind = fields.next()?;
    let id = fields.next()?;
    if id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut reply = Reply {
        request_id: id.parse().ok()?,
        ..Reply::default()
    };
    reply.outcome = match kind {
        "OFFER" => {
            let address = fields.next()?;
            if !is_direct_desktop_ipv4(address.parse::<Ipv4Addr>().ok()?) {
                return None;
            }
            address.clone_into(&mut reply.ipv4);
            reply.control = match fields.next()? {
                "control" => true,
                "view" => false,
                _ => return None,
            };
            let hex = fields.next()?;
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            for i in (0..64).step_by(2) {
                reply
                    .certificate_sha256
                    .push(u8::from_str_radix(&hex[i..i + 2], 16).ok()?);
            }
            Outcome::Ready
        }
        "CLOSED" => Outcome::Closed,
        "UNAVAILABLE" => Outcome::Unavailable,
        "RENEWED" => Outcome::Renewed,
        _ => return None,
    } as i32;
    fields.next().is_none().then_some(reply)
}

fn accept(session: &Session, reply: Reply) -> Result<(), Failure> {
    let mut state = session.lock();
    if reply.request_id > state.last_id {
        return Err(Failure::Protocol);
    }
    // A close and the preceding response can cross. Ignore replies for an abandoned grant.
    let Some(grant) = state.grant(reply.request_id) else {
        return Ok(());
    };
    let now = Instant::now();
    if now >= grant.deadline || matches!(grant.phase, Phase::Ended) {
        return Ok(());
    }
    let notify_ui = reply.outcome() != Outcome::Renewed;
    match (&grant.phase, reply.outcome()) {
        (Phase::Opening, Outcome::Ready) if reply.control == grant.control => grant.phase = Phase::Active,
        (Phase::Renewing(sent), Outcome::Renewed) => {
            grant.deadline = *sent + DIRECT_DESKTOP_LEASE;
            grant.phase = Phase::Active;
        }
        (_, Outcome::Closed | Outcome::Unavailable) => grant.phase = Phase::Ended,
        _ => return Err(Failure::Protocol),
    }
    grant.reply = Some(reply);
    let wake = Arc::clone(&grant.wake);
    drop(state);
    wake();
    if notify_ui {
        (session.wake)();
    }
    Ok(())
}
