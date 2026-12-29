//! One local child per window. The helper enforces exclusive ownership across processes.

use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::personal_desktop::{Command, Reply};
use horizon_core::{BackgroundWork, WorkSource, WorkTicket};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use zeroize::{Zeroize, Zeroizing};

const RECORD_LIMIT: usize = 515;
const SOURCE: WorkSource = WorkSource::SettingsIo;

pub(super) enum Event {
    Dormant,
    Missing,
    Closed,
    Reply(Reply, Instant),
}

pub(super) enum Job {
    Ready,
    End,
    Write(Command, WorkTicket),
}

pub(super) struct Worker {
    commands: Arc<SyncSender<Job>>,
    work: BackgroundWork,
    pub events: Receiver<Event>,
}

impl Worker {
    pub(super) fn channels() -> (Self, SyncSender<Event>, Receiver<Job>) {
        let (commands, requests) = mpsc::sync_channel(8);
        let (send, events) = mpsc::sync_channel(32);
        (
            Self {
                commands: Arc::new(commands),
                work: BackgroundWork::new(),
                events,
            },
            send,
            requests,
        )
    }

    pub fn spawn(ctx: Context, resume: bool) -> Option<Self> {
        let (worker, send, requests) = Self::channels();
        let startup = worker.work.begin(SOURCE);
        let service = Service {
            work: worker.work.clone(),
            ctx,
            send,
        };
        let signal = Arc::downgrade(&worker.commands);
        worker
            .work
            .spawn_service(SOURCE, "remote-desktop", move || {
                if resume && !enabled() {
                    service.post(startup, Event::Dormant);
                } else if let Ok(mut child) = start_helper() {
                    let _ = service.exchange(&mut child, signal, &requests, startup);
                    shutdown(child);
                    service.post(service.work.begin(SOURCE), Event::Closed);
                } else {
                    service.post(startup, Event::Missing);
                }
            })
            .ok()?;
        Some(worker)
    }

    pub fn send(&self, command: Command) -> bool {
        self.commands
            .try_send(Job::Write(command, self.work.begin(SOURCE)))
            .is_ok()
    }
}

#[derive(Clone)]
struct Service {
    ctx: Context,
    send: SyncSender<Event>,
    work: BackgroundWork,
}

impl Service {
    fn post(&self, ticket: WorkTicket, event: Event) -> bool {
        let mut delivered = false;
        ticket.finish(
            || {
                delivered = self.send.try_send(event).is_ok();
                delivered
            },
            || self.ctx.request_repaint(),
        );
        delivered
    }

    fn exchange(
        &self,
        child: &mut Child,
        signal: Weak<SyncSender<Job>>,
        requests: &Receiver<Job>,
        startup: WorkTicket,
    ) -> io::Result<()> {
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        fcntl_setfl(&input, fcntl_getfl(&input)? | OFlags::NONBLOCK)?;
        // The reader can wake this loop but must not keep it alive after the window closes.
        let reader = self.clone();
        let owner = signal.clone();
        self.work.spawn_service(SOURCE, "remote-desktop-replies", move || {
            let _ = reader.read(output, &signal);
            if let Some(tx) = signal.upgrade() {
                let _ = tx.send(Job::End);
            }
        })?;
        if !matches!(requests.recv_timeout(Duration::from_secs(15)), Ok(Job::Ready)) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        startup.finish_quiet();
        while let Ok(Job::Write(command, ticket)) = requests.recv() {
            if owner.strong_count() == 0 {
                break;
            }
            // Commands fit within PIPE_BUF. Refuse a stalled pipe without blocking shutdown.
            let wire = command.encode().ok_or(io::ErrorKind::InvalidInput)?;
            input.write_all(wire.as_bytes())?;
            ticket.finish_quiet();
        }
        Ok(())
    }

    fn read(&self, mut output: ChildStdout, signal: &Weak<SyncSender<Job>>) -> io::Result<()> {
        let mut initialized = false;
        let mut buffer = Zeroizing::new([0_u8; 1024]);
        let mut line = Zeroizing::new(Vec::with_capacity(RECORD_LIMIT));
        loop {
            let count = output.read(&mut buffer[..])?;
            if count == 0 {
                return Ok(());
            }
            for &byte in &buffer[..count] {
                match byte {
                    b'\n' => {
                        let ticket = self.work.begin(SOURCE);
                        let received = Instant::now();
                        let reply = str::from_utf8(&line)
                            .ok()
                            .and_then(Reply::parse)
                            .ok_or(io::ErrorKind::InvalidData)?;
                        line.zeroize();
                        if !initialized && matches!(reply, Reply::Idle) {
                            signal
                                .upgrade()
                                .ok_or(io::ErrorKind::BrokenPipe)?
                                .try_send(Job::Ready)
                                .map_err(|_| io::ErrorKind::BrokenPipe)?;
                            initialized = true;
                        }
                        if !self.post(ticket, Event::Reply(reply, received)) {
                            return Err(io::ErrorKind::BrokenPipe.into());
                        }
                    }
                    b' '..=b'~' if line.len() < RECORD_LIMIT => line.push(byte),
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                }
            }
            buffer.zeroize();
        }
    }
}

fn shutdown(mut child: Child) {
    // Drop stdin first and allow up to two seconds to release input and end capture.
    drop(child.stdin.take());
    for _ in 0..100 {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn enabled() -> bool {
    std::env::var_os("HOME").is_some_and(|home| {
        let home = PathBuf::from(home);
        home.is_absolute()
            && home
                .join(".horizon-desktop/personal/enabled")
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
    })
}

fn helper_path(executable: &Path) -> io::Result<PathBuf> {
    let executable = executable.canonicalize()?;
    let directory = executable.parent().ok_or(io::ErrorKind::NotFound)?;
    let path = directory.join("horizon-desktop-host");
    let helper = path.symlink_metadata()?;
    let uid = rustix::process::geteuid().as_raw();
    let trusted = |meta: &std::fs::Metadata| (meta.uid() == uid || meta.uid() == 0) && meta.mode() & 0o022 == 0;
    if !trusted(&directory.metadata()?)
        || !trusted(&helper)
        || !helper.is_file()
        || helper.mode() & 0o6000 != 0
        || helper.mode() & 0o111 == 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

fn start_helper() -> io::Result<Child> {
    let path = helper_path(&std::env::current_exe()?)?;
    std::process::Command::new(path)
        .arg("--personal")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::helper_path;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn remote_desktop_accepts_only_a_trusted_sibling_of_the_real_executable() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let executable = bin.join("horizon");
        let alias = root.path().join("alias");
        fs::write(&executable, []).unwrap();
        symlink(&executable, &alias).unwrap();
        let helper = bin.join("horizon-desktop-host");
        assert!(helper_path(&alias).is_err());
        fs::write(&helper, []).unwrap();
        for mode in [0o644, 0o777, 0o4755, 0o2755] {
            fs::set_permissions(&helper, fs::Permissions::from_mode(mode)).unwrap();
            assert!(helper_path(&alias).is_err());
        }
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(helper_path(&alias).unwrap(), helper.canonicalize().unwrap());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(helper_path(&alias).is_err());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(&helper).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&executable, &helper).unwrap();
        assert!(helper_path(&alias).is_err());
    }
}
