//! The side of Horizon: one thread for the socket, and one short thread for each hook that waits.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    ANSWER_BOUND, BEGIN_BOUND, FINISH_BOUND, MAX_REQUEST_BYTES, Outcome, PickupAnswer, PickupCall, Request, Shared,
    socket_folder,
};
use crate::agent_work::WorkStore;

/// The path of a socket has about 100 bytes on Linux and macOS.
const MAX_SOCKET_PATH: usize = 100;
/// The hooks that can wait at the same time. One more gets no answer, and its messages wait for the next step.
const MAX_CONNECTIONS: usize = 32;
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

type Wake = Arc<dyn Fn() + Send + Sync>;

pub(super) fn start(shared: Arc<Shared>, home_root: PathBuf, wake: Wake) {
    let served = thread::Builder::new().name("message-pickup".to_owned()).spawn(move || {
        match bind(&socket_folder(&home_root)) {
            Ok(listener) => accept(&listener, &shared, &home_root, &wake),
            Err(error) => tracing::warn!(%error, "agents get their waiting messages only when they are done"),
        }
    });
    if let Err(error) = served {
        tracing::warn!(%error, "agents get their waiting messages only when they are done");
    }
}

/// Binds a socket of this process, and removes the sockets that no process serves any more.
pub(super) fn bind(folder: &Path) -> io::Result<UnixListener> {
    fs::create_dir_all(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(folder)?.flatten() {
        let ended = entry.file_type().is_ok_and(|kind| kind.is_socket())
            && UnixStream::connect(entry.path()).is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
        if ended {
            let _ = fs::remove_file(entry.path());
        }
    }
    let name = uuid::Uuid::new_v4().simple().to_string();
    let path = folder.join(format!("{}.sock", &name[..12]));
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path of the home is too long for a socket",
        ));
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn accept(listener: &UnixListener, shared: &Arc<Shared>, home_root: &Path, wake: &Wake) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            thread::sleep(ACCEPT_PAUSE);
            continue;
        };
        if open.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let (shared, root, wake, count) = (
            Arc::clone(shared),
            home_root.to_path_buf(),
            Arc::clone(wake),
            Arc::clone(&open),
        );
        let served = thread::Builder::new()
            .name("message-pickup-hook".to_owned())
            .spawn(move || {
                if let Err(error) = serve(&stream, &shared, &root, &wake) {
                    tracing::debug!(%error, "a hook that asked for its messages went away");
                }
                count.fetch_sub(1, Ordering::AcqRel);
            });
        if served.is_err() {
            open.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn serve(stream: &UnixStream, shared: &Shared, home_root: &Path, wake: &Wake) -> io::Result<()> {
    stream.set_read_timeout(Some(ANSWER_BOUND))?;
    stream.set_write_timeout(Some(ANSWER_BOUND))?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.by_ref().take(MAX_REQUEST_BYTES).read_line(&mut line)?;
    let call: PickupCall = serde_json::from_str(&line)?;
    // Only the program that Horizon started in the panel has the owner of this launch.
    let known = WorkStore::new(home_root)
        .read_report(&call.panel)?
        .is_some_and(|record| record.owner_token == call.owner);
    if !known {
        return Ok(());
    }
    match wait_for_app(shared, &call, wake) {
        Outcome::Answer(answer) => send(stream, &answer),
        Outcome::HandOver { queue, ids, text } => {
            let Some(messages) = queue.take_messages(&ids) else {
                // The person took one of them out of the queue a moment ago.
                return send(stream, &PickupAnswer::Nothing);
            };
            let mut received = String::new();
            let sent = send(stream, &PickupAnswer::Message(text)).and_then(|()| reader.read_line(&mut received));
            if sent.is_err() || received != "ok\n" {
                queue.put_back(messages);
            }
            sent.map(|_| ())
        }
    }
}

fn send(mut stream: &UnixStream, answer: &PickupAnswer) -> io::Result<()> {
    let mut line = serde_json::to_vec(answer)?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Puts the request of `call` before the app thread and waits for the outcome.
pub(super) fn wait_for_app(shared: &Shared, call: &PickupCall, wake: &Wake) -> Outcome {
    let nothing = Outcome::Answer(PickupAnswer::Nothing);
    let since = Instant::now();
    let mut state = shared.lock();
    let first = state.asked.insert(call.panel.clone());
    // Two tools of one step can end together. One request takes all messages.
    if call.announces || !state.waiting.contains(&call.panel) || state.requests.contains_key(&call.panel) {
        drop(state);
        if first {
            wake();
        }
        return nothing;
    }
    state.requests.insert(
        call.panel.clone(),
        Request {
            carrier: call.carrier,
            since,
            begun: false,
            outcome: None,
        },
    );
    drop(state);
    wake();
    let mut state = shared.lock();
    loop {
        let Some(request) = state.requests.get_mut(&call.panel) else {
            return nothing;
        };
        let bound = if request.begun {
            BEGIN_BOUND + FINISH_BOUND
        } else {
            BEGIN_BOUND
        };
        let left = bound.saturating_sub(since.elapsed());
        if let Some(outcome) = request.outcome.take() {
            state.requests.remove(&call.panel);
            return outcome;
        }
        if left.is_zero() {
            state.requests.remove(&call.panel);
            return nothing;
        }
        state = shared
            .settled
            .wait_timeout(state, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}
