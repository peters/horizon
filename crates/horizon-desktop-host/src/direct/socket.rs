//! A fresh server certificate per grant, verified by the viewer before its proof is sent.
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::{ServerConfig, ServerConnection, pki_types::PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const PORT: u16 = 33589;
const HANDSHAKE: Duration = Duration::from_secs(3);
const MAX_CANDIDATES: usize = 4;
pub(super) const PROOF_SIZE: usize = 32;

fn transport_error(_: impl std::fmt::Display) -> io::Error {
    io::Error::other("desktop transport unavailable")
}

pub(super) fn allowed(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    matches!(octets, [100, 64..=127, _, _])
        && !matches!(
            octets,
            [100, 100, 0 | 100, _] | [100, 115, 92 | 93, _] | [100, 64, 0, 0] | [100, 127, 255, 255]
        )
}

fn tunnel(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        name == "tailscale0"
    }
    #[cfg(target_os = "macos")]
    {
        name.strip_prefix("utun")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|v| v.is_ascii_digit()))
    }
}

pub(super) fn address() -> io::Result<SocketAddrV4> {
    let addresses = if_addrs::get_if_addrs()?;
    let mut ips = addresses.iter().filter_map(|interface| match interface.ip() {
        IpAddr::V4(ip) if tunnel(&interface.name) && allowed(ip) => Some(ip),
        _ => None,
    });
    let ip = ips
        .next()
        .filter(|_| ips.next().is_none())
        .ok_or(io::ErrorKind::AddrNotAvailable)?;
    Ok(SocketAddrV4::new(ip, PORT))
}

pub(super) struct Invitation {
    pub listener: TcpListener,
    pub fingerprint: [u8; 32],
    #[cfg(test)]
    pub certificate: rustls::pki_types::CertificateDer<'static>,
    config: Arc<ServerConfig>,
    proof: [u8; PROOF_SIZE],
    candidates: Vec<Peer>,
}

impl Invitation {
    pub fn bind(address: SocketAddrV4, proof: [u8; PROOF_SIZE]) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let identity =
            rcgen::generate_simple_self_signed(vec!["desktop.invalid".to_owned()]).map_err(transport_error)?;
        let cert = identity.cert.der().clone();
        #[cfg(test)]
        let certificate = cert.clone();
        let fingerprint = Sha256::digest(cert.as_ref()).into();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(transport_error)?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .map_err(transport_error)?;
        config.send_tls13_tickets = 0;
        Ok(Self {
            listener,
            fingerprint,
            #[cfg(test)]
            certificate,
            config: Arc::new(config),
            proof,
            candidates: Vec::new(),
        })
    }

    pub fn candidates(&self) -> &[Peer] {
        &self.candidates
    }

    pub fn admit(&mut self, now: Instant) -> io::Result<Option<Peer>> {
        // One handshake step per candidate. A silent or malformed peer cannot hold
        // the picker, prevent a close or consume the single successful admission.
        let mut i = 0;
        while i < self.candidates.len() {
            let peer = &mut self.candidates[i];
            match peer.authenticate(&self.proof, now) {
                Ok(true) => return Ok(Some(self.candidates.swap_remove(i))),
                Ok(false) => i += 1,
                Err(_) => {
                    self.candidates.swap_remove(i);
                }
            }
        }
        if self.candidates.len() < MAX_CANDIDATES {
            match self.listener.accept() {
                Ok((socket, addr)) => {
                    let IpAddr::V4(ip) = addr.ip() else { return Ok(None) };
                    // The peer can reset between accept and socket setup. It has not
                    // authenticated, so a failed setup must not cancel the invitation.
                    if (allowed(ip) || (cfg!(test) && ip.is_loopback()))
                        && let Ok(peer) = Peer::new(socket, Arc::clone(&self.config), now)
                    {
                        self.candidates.push(peer);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    pub fn accepting(&self) -> bool {
        self.candidates.len() < MAX_CANDIDATES
    }
}

pub(super) struct Peer {
    pub socket: TcpStream,
    tls: ServerConnection,
    deadline: Instant,
    proof: Zeroizing<[u8; PROOF_SIZE]>,
    used: usize,
}

impl Peer {
    fn new(socket: TcpStream, config: Arc<ServerConfig>, now: Instant) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        rustix::net::sockopt::set_socket_send_buffer_size(&socket, 96 * 1024)?;
        let mut tls = ServerConnection::new(config).map_err(transport_error)?;
        tls.set_buffer_limit(Some(crate::protocol::MAX_JPEG * 2 + 4096));
        Ok(Self {
            socket,
            tls,
            deadline: now + HANDSHAKE,
            proof: Zeroizing::new([0; PROOF_SIZE]),
            used: 0,
        })
    }

    fn authenticate(&mut self, digest: &[u8; PROOF_SIZE], now: Instant) -> io::Result<bool> {
        if now >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.pump()?;
        if self.tls.is_handshaking() {
            return Ok(false);
        }
        self.used += available(self.tls.reader().read(&mut self.proof[self.used..]))?;
        if self.used != PROOF_SIZE {
            return Ok(false);
        }
        let received: [u8; PROOF_SIZE] = Sha256::digest(self.proof.as_ref()).into();
        self.proof.fill(0);
        if !bool::from(digest.ct_eq(&received)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(true)
    }

    pub fn pending(&self) -> bool {
        self.tls.wants_write()
    }

    pub fn pump(&mut self) -> io::Result<()> {
        self.flush()?;
        if self.tls.wants_read() && available(self.tls.read_tls(&mut self.socket))? != 0 {
            let result = self.tls.process_new_packets().map_err(transport_error)?;
            if result.peer_has_closed() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        self.flush()
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        available(self.tls.reader().read(buf))
    }

    pub fn queue(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.tls.writer().write_all(bytes)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        while self.pending() {
            if available(self.tls.write_tls(&mut self.socket))? == 0 {
                break;
            }
        }
        Ok(())
    }
}

fn available(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(0),
        Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
        other => other,
    }
}
