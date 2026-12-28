//! The grant pins one short-lived leaf. TLS still authenticates the signature
//! over the handshake. No early data, resumption, root store or DNS lookup.
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use mio::{Events, Interest, Poll, Token, Waker, net::TcpStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme};
use sha2::{Digest, Sha256};

use super::{Shared, invalid};

#[derive(Debug)]
struct Pin {
    digest: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let digest: [u8; 32] = Sha256::digest(leaf.as_ref()).into();
        if chain.is_empty() && digest == self.digest {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("desktop connections require TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn client(digest: [u8; 32]) -> io::Result<ClientConnection> {
    let provider = aws_lc_rs::default_provider();
    let pin = Pin {
        digest,
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| invalid())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pin))
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::disabled();
    let server = ServerName::try_from("desktop.invalid").map_err(|_| invalid())?;
    let mut tls = ClientConnection::new(Arc::new(config), server).map_err(|_| invalid())?;
    tls.set_buffer_limit(Some(64 * 1024));
    Ok(tls)
}

const SOCKET: Token = Token(0);
const WAKE: Token = Token(1);

pub(super) struct Socket {
    poll: Poll,
    events: Events,
    tcp: TcpStream,
    tls: ClientConnection,
    _wake: Arc<Waker>,
}

fn available(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
        Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
        other => other,
    }
}

impl Socket {
    pub fn open(shared: &Shared, addr: SocketAddr, pin: [u8; 32], deadline: Instant) -> io::Result<Self> {
        shared.deadline()?;
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
        shared.waker.set(Arc::downgrade(&waker)).map_err(|_| invalid())?;
        let mut tcp = TcpStream::connect(addr)?;
        poll.registry()
            .register(&mut tcp, SOCKET, Interest::READABLE | Interest::WRITABLE)?;
        let mut socket = Self {
            poll,
            events: Events::with_capacity(8),
            tcp,
            tls: client(pin)?,
            _wake: waker,
        };
        loop {
            socket.wait(shared.deadline()?.min(deadline))?;
            if !socket.events.iter().any(|e| e.token() == SOCKET) {
                continue;
            }
            if let Some(err) = socket.tcp.take_error()? {
                return Err(err);
            }
            if socket.tcp.peer_addr()? != addr {
                return Err(invalid());
            }
            break;
        }
        socket.tcp.set_nodelay(true)?;
        while socket.tls.is_handshaking() {
            let until = shared.deadline()?.min(deadline);
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if !socket.pump()? {
                socket.wait(until)?;
            }
        }
        Ok(socket)
    }

    pub fn wait(&mut self, deadline: Instant) -> io::Result<()> {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        match self.poll.poll(&mut self.events, Some(timeout)) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(()),
            other => other,
        }
    }

    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.tls.writer().write_all(bytes)
    }

    pub fn pending(&self) -> bool {
        self.tls.wants_write()
    }

    pub fn pump(&mut self) -> io::Result<bool> {
        let wrote = self.pending() && available(self.tls.write_tls(&mut self.tcp))? > 0;
        if self.tls.wants_read() && available(self.tls.read_tls(&mut self.tcp))? > 0 {
            let state = self.tls.process_new_packets().map_err(|_| invalid())?;
            if state.peer_has_closed() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            return Ok(true);
        }
        Ok(wrote)
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        available(self.tls.reader().read(buf))
    }
}
