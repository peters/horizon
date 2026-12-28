//! Test the production viewer using only a temporary loopback peer.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

const TIMEOUT: Duration = Duration::from_secs(5);
const PROOF: [u8; 32] = [3; 32];
type Endpoint = BufReader<StreamOwned<ServerConnection, TcpStream>>;

struct Target {
    listener: TcpListener,
    config: Arc<ServerConfig>,
    pin: [u8; 32],
}

impl Target {
    fn new() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let identity = rcgen::generate_simple_self_signed(vec!["desktop.invalid".to_owned()]).unwrap();
        let cert = identity.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let pin = Sha256::digest(cert.as_ref()).into();
        let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
        config.send_tls13_tickets = 0;
        Self {
            listener,
            config: Arc::new(config),
            pin,
        }
    }

    fn offer(&self) -> DirectOffer {
        DirectOffer {
            ipv4: Ipv4Addr::LOCALHOST,
            certificate_sha256: self.pin,
            proof: Zeroizing::new(PROOF),
            control: true,
            decoder_path: None,
            deadline: Instant::now() + TIMEOUT,
        }
    }

    fn accept(self) -> Endpoint {
        let (socket, _) = self.listener.accept().unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        socket.set_nodelay(true).unwrap();
        let server = ServerConnection::new(self.config).unwrap();
        BufReader::new(StreamOwned::new(server, socket))
    }
}

fn line(peer: &mut Endpoint) -> String {
    let mut next = String::new();
    assert!(peer.read_line(&mut next).unwrap() > 0);
    next
}

#[test]
fn sync_direct_desktop_viewer_checks_the_pin_before_sending_a_proof() {
    let target = Target::new();
    let addr = target.listener.local_addr().unwrap();
    let mut offer = target.offer();
    let shared = Shared::new(true, 30, offer.deadline);
    let sink: FrameSink = Arc::new(|_, _, _| panic!("unexpected frame"));
    // The production address check must never permit the test endpoint.
    assert!(stream::run(&shared, target.offer(), &sink).is_err());
    offer.certificate_sha256[0] ^= 1;
    let worker = std::thread::spawn(move || {
        let mut peer = target.accept();
        assert!(!matches!(peer.read(&mut [0;32]),Ok(n) if n>0));
    });
    let result = stream::receive(&shared, offer, addr, &sink);
    worker.join().unwrap();
    assert!(result.is_err());
}

#[test]
fn sync_direct_desktop_wakes_on_input_and_preserves_every_button_edge() {
    let target = Target::new();
    let addr = target.listener.local_addr().unwrap();
    let offer = target.offer();
    let viewer = DirectViewer(Arc::new(Shared::new(true, 30, offer.deadline)));
    let (render, display) = mpsc::channel();
    let (ack, ready) = mpsc::channel();
    let sink: FrameSink = Arc::new(move |w, h, bytes| render.send((w, h, bytes.len())).is_ok());
    let shared = Arc::clone(&viewer.0);
    let receiver_task = std::thread::spawn(move || stream::receive(&shared, offer, addr, &sink));
    let server = std::thread::spawn(move || {
        let mut peer = target.accept();
        let mut proof = [0; 32];
        peer.read_exact(&mut proof).unwrap();
        assert_eq!(proof, PROOF);
        peer.get_mut().write_all(b"READY control\n").unwrap();
        peer.get_mut().flush().unwrap();
        assert_eq!(line(&mut peer), "format jpeg\n");
        assert_eq!(line(&mut peer), "rate 30\n");
        let jpeg = turbojpeg::compress(
            turbojpeg::Image {
                pixels: &[42; 8 * 2 * 3][..],
                width: 8,
                height: 2,
                pitch: 24,
                format: turbojpeg::PixelFormat::RGB,
            },
            90,
            turbojpeg::Subsamp::None,
        )
        .unwrap();
        writeln!(peer.get_mut(), "JPEG 8 2 {} 1", jpeg.len()).unwrap();
        peer.get_mut().write_all(&jpeg).unwrap();
        peer.get_mut().flush().unwrap();
        assert_eq!(line(&mut peer), "ack 1\n");
        ack.send(()).unwrap();
        // Reading the command does not need another image to wake the client.
        for event in [
            "pointer 1 0 1\n",
            "pointer 3 0 1\n",
            "pointer 5 0 0\n",
            "pointer 7 0 0\n",
        ] {
            assert_eq!(line(&mut peer), event);
        }
        // An old sequence number must not reuse the previous image.
        writeln!(peer.get_mut(), "JPEG 8 2 {} 1", jpeg.len()).unwrap();
        peer.get_mut().flush().unwrap();
        assert!(!matches!(peer.read(&mut [0;1]),Ok(n) if n>0));
    });
    assert_eq!(display.recv_timeout(TIMEOUT).unwrap(), (8, 2, 64));
    ready.recv_timeout(TIMEOUT).unwrap();
    {
        let mut state = viewer.0.lock();
        for (x, button_mask) in [(1, 1), (2, 1), (3, 1), (5, 0), (6, 0), (7, 0)] {
            assert!(state.queue(DeviceInputCommand::Pointer { x, y: 0, button_mask }));
        }
    }
    viewer.0.notify();
    assert_eq!(
        receiver_task.join().unwrap().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    server.join().unwrap();
    assert!(display.try_recv().is_err());
}
