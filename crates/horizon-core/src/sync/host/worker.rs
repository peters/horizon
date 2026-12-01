use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{HELLO_TIMEOUT_MS, PeerMessage, RelayMessage, SyncBrowserFrame, SyncEventPayload};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::{WorkerInbound, WorkerOutbound};
use crate::sync::browser_bridge::encode_rgb_png_base64;
use crate::sync::transport::{connect_authenticated_ws, set_stream_timeouts};
use crate::sync::{SyncConfig, SyncWake};

const RECONNECT_DELAY: Duration = Duration::from_millis(1200);

pub(super) fn host_worker_loop(
    config: &SyncConfig,
    out_rx: &mpsc::Receiver<WorkerOutbound>,
    in_tx: &mpsc::SyncSender<WorkerInbound>,
    connected: &AtomicBool,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    while !stop.load(Ordering::Acquire) {
        let Ok(mut ws) = connect_authenticated_ws(&config.url, &config.token) else {
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        };

        let hello = PeerMessage::HostHello {
            host_id: config.device_id.clone(),
            host_name: config.device_name.clone(),
            token: config.token.clone(),
        };
        let Ok(hello_json) = serde_json::to_string(&hello) else {
            return;
        };
        if ws.send(Message::Text(hello_json.into())).is_err() || !await_host_welcome(&mut ws, stop) {
            let _ = ws.close(None);
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        }
        set_stream_timeouts(&ws, Duration::from_millis(40), Duration::from_secs(5));

        // Drain stale pre-reconnect items before notifying host to push a fresh snapshot.
        while out_rx.try_recv().is_ok() {}
        connected.store(true, Ordering::Release);
        let _ = in_tx.try_send(WorkerInbound::Connected);
        wake();

        run_connected_host_loop(&mut ws, out_rx, in_tx, stop, wake);

        let _ = ws.close(None);
        if connected.swap(false, Ordering::AcqRel) {
            wake();
        }
        sleep_interruptibly(stop, RECONNECT_DELAY);
    }
}

fn await_host_welcome(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(HELLO_TIMEOUT_MS);
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        match ws.read() {
            Ok(Message::Text(text)) => {
                return matches!(
                    serde_json::from_str::<RelayMessage>(text.as_str()),
                    Ok(RelayMessage::Welcome { .. })
                );
            }
            Ok(Message::Ping(p)) => {
                if ws.send(Message::Pong(p)).is_err() {
                    return false;
                }
            }
            Ok(Message::Close(_)) => return false,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return false,
        }
    }
    false
}

fn run_connected_host_loop(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    out_rx: &mpsc::Receiver<WorkerOutbound>,
    in_tx: &mpsc::SyncSender<WorkerInbound>,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    while !stop.load(Ordering::Acquire) {
        while let Ok(item) = out_rx.try_recv() {
            let msg_opt = match item {
                WorkerOutbound::Updates(updates) => Some(PeerMessage::HostPush { updates }),
                WorkerOutbound::BrowserFrameRaw {
                    panel_id,
                    rev,
                    frame,
                    url,
                    title,
                } => {
                    encode_rgb_png_base64(frame.width, frame.height, &frame.rgb).map(|png_b64| PeerMessage::HostPush {
                        updates: vec![SyncEventPayload::BrowserFrame {
                            frame: SyncBrowserFrame {
                                panel_id,
                                rev,
                                width: frame.width,
                                height: frame.height,
                                png_b64,
                                url,
                                title,
                            },
                        }],
                    })
                }
                WorkerOutbound::CommandResult {
                    command_id,
                    accepted,
                    reason,
                } => Some(PeerMessage::HostCommandResult {
                    command_id,
                    accepted,
                    reason,
                }),
                WorkerOutbound::ForceFullResyncAck => None,
            };
            if let Some(msg) = msg_opt
                && let Ok(json) = serde_json::to_string(&msg)
                && ws.send(Message::Text(json.into())).is_err()
            {
                return;
            }
        }

        match ws.read() {
            Ok(Message::Text(text)) => {
                if let Ok(RelayMessage::ForwardCommand { command, .. }) =
                    serde_json::from_str::<RelayMessage>(text.as_str())
                {
                    let _ = in_tx.try_send(WorkerInbound::Command(command));
                    wake();
                }
            }
            Ok(Message::Ping(p)) => {
                if ws.send(Message::Pong(p)).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

fn sleep_interruptibly(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50));
    }
}
