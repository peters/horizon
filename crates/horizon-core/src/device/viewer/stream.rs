//! Network I/O, image decoding and acknowledgments all run on this worker.
//! The socket and the control queue wake the same poll. There is no frame timer.
use std::io::{self, Write};
use std::net::{SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use super::{
    DirectOffer, FrameSink, Shared, invalid,
    picture::{Picture, Pictures},
    protocol,
    socket::Socket,
};
use horizon_sync_protocol::{DIRECT_DESKTOP_PORT, is_direct_desktop_ipv4};
use zeroize::Zeroizing;

const STARTUP: Duration = Duration::from_secs(7);
const PARTIAL: Duration = Duration::from_secs(4);

pub(super) fn run(shared: &Shared, offer: DirectOffer, sink: &FrameSink) -> io::Result<()> {
    if !is_direct_desktop_ipv4(offer.ipv4) {
        return Err(invalid());
    }
    let addr = SocketAddr::V4(SocketAddrV4::new(offer.ipv4, DIRECT_DESKTOP_PORT));
    receive(shared, offer, addr, sink)
}

pub(super) fn receive(shared: &Shared, offer: DirectOffer, addr: SocketAddr, sink: &FrameSink) -> io::Result<()> {
    let startup = Instant::now() + STARTUP;
    let mut pictures = Pictures::new(offer.control, offer.decoder_path.as_deref())?;
    let mut socket = Socket::open(shared, addr, offer.certificate_sha256, startup)?;
    shared.deadline()?;
    // The pinned TLS handshake has finished. No early data can contain the proof.
    socket.send(offer.proof.as_ref())?;
    drop(offer);
    let mut rate = 0;
    let mut timeout = Some(startup);
    let mut buf = [0; 16384];
    let mut commands = Zeroizing::new(Vec::new());
    loop {
        let until = shared.deadline()?;
        let until = timeout.map_or(until, |t| t.min(until));
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if pictures.ready() && !socket.pending() {
            commands.clear();
            write_commands(shared, &mut commands, &mut rate, pictures.has_video())?;
            if !commands.is_empty() {
                socket.send(&commands)?;
            }
        }
        let progress = socket.pump()?;
        let n = socket.read(&mut buf)?;
        if n == 0 {
            if !progress {
                socket.wait(until)?;
            }
            continue;
        }
        let mut bytes = &buf[..n];
        while !bytes.is_empty() {
            if rate == 0 && pictures.ready() {
                return Err(invalid());
            }
            if let Some(frame) = pictures.read(&mut bytes)? {
                publish(shared, sink, &mut socket, frame)?;
                timeout = None;
            }
        }
        if pictures.incomplete() {
            timeout.get_or_insert_with(|| Instant::now() + PARTIAL);
        }
    }
}

fn publish(shared: &Shared, sink: &FrameSink, socket: &mut Socket, picture: Picture) -> io::Result<()> {
    let Picture {
        width,
        height,
        seq,
        pixels,
    } = picture;
    shared.deadline()?;
    {
        let mut state = shared.lock();
        if state.size.is_some_and(|dims| dims != (width, height)) {
            // Old coordinates, including a held button, cannot cross a display change.
            state.stop();
            return Err(invalid());
        }
    }
    if !sink(width, height, pixels) {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    shared.deadline()?;
    socket.send(format!("ack {seq}\n").as_bytes())?;
    shared.lock().size = Some((width, height));
    Ok(())
}

fn write_commands(shared: &Shared, bytes: &mut Vec<u8>, sent_rate: &mut u32, video: bool) -> io::Result<()> {
    let command = {
        let mut state = shared.lock();
        if !state.active(Instant::now()) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if *sent_rate != state.rate {
            if *sent_rate == 0 && !video {
                bytes.extend_from_slice(b"format jpeg\n");
            }
            *sent_rate = state.rate;
            writeln!(bytes, "rate {sent_rate}")?;
        }
        state.inputs.pop_front()
    };
    if let Some(command) = command {
        protocol::encode_input(bytes, &command)?;
    }
    Ok(())
}
