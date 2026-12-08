//! Unix `SIGTERM` and `SIGINT` watcher for the desktop event loop.
//!
//! Without a signal handler, `SIGTERM` and `SIGINT` terminate the desktop
//! process immediately before `exiting` and `HorizonApp::on_exit` can run,
//! leaving browser process groups spawned by `browserctl-core` orphaned under
//! PID 1. This watcher catches termination signals off the UI thread: the
//! first `SIGTERM` or `SIGINT` records the request and wakes the winit event
//! loop so it exits cleanly; any subsequent `SIGTERM` or `SIGINT` exits the
//! process immediately with status `128 + signal number` so a hung shutdown
//! can still be stopped without `SIGKILL`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use tokio::sync::oneshot;

#[derive(Debug, thiserror::Error)]
pub(crate) enum SignalWatcherError {
    #[error("failed to spawn desktop signal watcher thread: {0}")]
    SpawnThread(#[source] std::io::Error),
    #[error("failed to build desktop signal runtime: {0}")]
    BuildRuntime(#[source] std::io::Error),
    #[error("failed to register {signal} handler: {source}")]
    RegisterHandler {
        signal: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("desktop signal watcher exited before registering handlers")]
    ExitedBeforeReady,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminationSignal {
    Interrupt,
    Terminate,
}

impl TerminationSignal {
    const fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
        }
    }

    const fn number(self) -> i32 {
        match self {
            Self::Interrupt => libc::SIGINT,
            Self::Terminate => libc::SIGTERM,
        }
    }

    const fn forced_exit_code(self) -> i32 {
        128 + self.number()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignalAction {
    RequestCleanExit,
    ExitImmediately(i32),
}

#[derive(Default)]
struct SignalDisposition {
    clean_exit_requested: bool,
}

impl SignalDisposition {
    fn on_signal(&mut self, signal: TerminationSignal) -> SignalAction {
        if self.clean_exit_requested {
            SignalAction::ExitImmediately(signal.forced_exit_code())
        } else {
            self.clean_exit_requested = true;
            SignalAction::RequestCleanExit
        }
    }
}

pub(crate) struct TerminationSignalWatcher {
    cancel_tx: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for TerminationSignalWatcher {
    fn drop(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl TerminationSignalWatcher {
    pub(crate) fn start(
        shutdown_requested: Arc<AtomicBool>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, SignalWatcherError> {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let handle = std::thread::Builder::new()
            .name("horizon-desktop-signals".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_io().build() {
                    Ok(rt) => rt,
                    Err(error) => {
                        let _ = ready_tx.send(Err(SignalWatcherError::BuildRuntime(error)));
                        return;
                    }
                };
                rt.block_on(watch_termination_signals(shutdown_requested, wake, cancel_rx, ready_tx));
            })
            .map_err(SignalWatcherError::SpawnThread)?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cancel_tx: Some(cancel_tx),
                handle: Some(handle),
            }),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(_) => {
                let _ = handle.join();
                Err(SignalWatcherError::ExitedBeforeReady)
            }
        }
    }
}

async fn watch_termination_signals(
    shutdown_requested: Arc<AtomicBool>,
    wake: impl Fn(),
    mut cancel_rx: oneshot::Receiver<()>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), SignalWatcherError>>,
) {
    use tokio::signal::unix::{SignalKind, signal};

    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(stream) => stream,
        Err(source) => {
            let _ = ready_tx.send(Err(SignalWatcherError::RegisterHandler {
                signal: "SIGTERM",
                source,
            }));
            return;
        }
    };
    let mut sigint = match signal(SignalKind::interrupt()) {
        Ok(stream) => stream,
        Err(source) => {
            let _ = ready_tx.send(Err(SignalWatcherError::RegisterHandler {
                signal: "SIGINT",
                source,
            }));
            return;
        }
    };
    let _ = ready_tx.send(Ok(()));

    let mut disposition = SignalDisposition::default();
    loop {
        let received = tokio::select! {
            _ = &mut cancel_rx => break,
            signal = sigterm.recv() => {
                if signal.is_none() {
                    break;
                }
                TerminationSignal::Terminate
            }
            signal = sigint.recv() => {
                if signal.is_none() {
                    break;
                }
                TerminationSignal::Interrupt
            }
        };

        match disposition.on_signal(received) {
            SignalAction::RequestCleanExit => {
                tracing::info!(
                    signal = received.name(),
                    "received termination signal; requesting clean desktop shutdown"
                );
                shutdown_requested.store(true, Ordering::Release);
                wake();
            }
            SignalAction::ExitImmediately(code) => {
                tracing::warn!(
                    signal = received.name(),
                    exit_code = code,
                    "received repeated termination signal during shutdown; exiting immediately"
                );
                std::process::exit(code);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SignalAction, SignalDisposition, TerminationSignal};

    #[test]
    fn first_signal_requests_clean_exit_and_second_exits_with_signal_code() {
        let mut disposition = SignalDisposition::default();
        assert_eq!(
            disposition.on_signal(TerminationSignal::Terminate),
            SignalAction::RequestCleanExit
        );
        assert_eq!(
            disposition.on_signal(TerminationSignal::Terminate),
            SignalAction::ExitImmediately(128 + libc::SIGTERM)
        );
    }

    #[test]
    fn repeated_sigint_and_cross_signal_return_matching_exit_codes() {
        let mut disposition = SignalDisposition::default();
        assert_eq!(
            disposition.on_signal(TerminationSignal::Interrupt),
            SignalAction::RequestCleanExit
        );
        assert_eq!(
            disposition.on_signal(TerminationSignal::Interrupt),
            SignalAction::ExitImmediately(128 + libc::SIGINT)
        );
        assert_eq!(
            disposition.on_signal(TerminationSignal::Terminate),
            SignalAction::ExitImmediately(128 + libc::SIGTERM)
        );
    }
}
