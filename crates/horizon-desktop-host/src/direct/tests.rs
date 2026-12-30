use super::*;
use std::net::Ipv4Addr;
#[test]
fn direct_endpoint_excludes_tunnel_service_and_other_interfaces() {
    assert!(socket::allowed(Ipv4Addr::new(100, 65, 0, 1)));
    for addr in [
        "127.0.0.1",
        "0.0.0.0",
        "10.0.0.1",
        "100.63.255.255",
        "100.128.0.0",
        "100.100.0.5",
        "100.100.100.100",
        "100.115.92.36",
        "100.115.93.12",
        "100.127.255.255",
    ] {
        assert!(!socket::allowed(addr.parse().unwrap()));
    }
}

use crate::bridge::Output;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::CertificateDer};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

const PROOF: [u8; 32] = [7; 32];
const TIMEOUT: Duration = Duration::from_secs(5);

fn isolated() -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)
}

fn pipe_pair() -> (Writer<UnixStream>, BufReader<UnixStream>) {
    let (a, b) = UnixStream::pair().unwrap();
    b.set_read_timeout(Some(TIMEOUT)).unwrap();
    (Writer::new(a, TIMEOUT).unwrap(), BufReader::new(b))
}

pub(super) fn receive(reader: &mut impl BufRead) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    line
}

pub(super) fn client(
    addr: SocketAddr,
    cert: CertificateDer<'static>,
) -> BufReader<StreamOwned<ClientConnection, TcpStream>> {
    client_for(addr, cert, &[])
}

fn client_for(
    addr: SocketAddr,
    cert: CertificateDer<'static>,
    protocols: &[&[u8]],
) -> BufReader<StreamOwned<ClientConnection, TcpStream>> {
    let mut roots = RootCertStore::empty();
    roots.add(cert).unwrap();
    let mut config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = protocols.iter().map(|name| name.to_vec()).collect();
    let client = ClientConnection::new(Arc::new(config), "desktop.invalid".try_into().unwrap()).unwrap();
    let sock = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    sock.set_read_timeout(Some(TIMEOUT)).unwrap();
    sock.set_write_timeout(Some(TIMEOUT)).unwrap();
    BufReader::new(StreamOwned::new(client, sock))
}

pub(super) fn send(peer: &mut BufReader<StreamOwned<ClientConnection, TcpStream>>, bytes: &[u8]) {
    peer.get_mut().write_all(bytes).unwrap();
    peer.get_mut().flush().unwrap();
}

#[test]
fn authenticated_viewer_gets_media_and_input_directly_while_ssh_carries_only_authority() {
    let stopped = AtomicBool::new(false);
    let bridge = Bridge::new(true);
    let (native, mut local) = pipe_pair();
    let (ssh, mut signals) = pipe_pair();
    let (control, endpoint) = UnixStream::pair().unwrap();
    let (mut fake_source, source) = UnixStream::pair().unwrap();
    let (tx, mut rx) = frames::channel().unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = bridge.stream(BufReader::new(source), &tx, &stopped);
        });
        let mut session = Session::new(isolated(), &bridge, native, ssh, &stopped);
        fake_source.write_all(b"READY control\n").unwrap();
        let limit = Instant::now() + TIMEOUT;
        while !session.ready {
            assert!(Instant::now() < limit);
            assert!(session.step(&endpoint, &endpoint, &mut rx).unwrap());
        }
        assert_eq!(receive(&mut signals), "READY direct-v1 control\n");
        session
            .apply(
                Command::Open {
                    id: 1,
                    control: true,
                    digest: Sha256::digest(PROOF).into(),
                },
                Instant::now(),
            )
            .unwrap();
        let invitation = session.grant.as_ref().unwrap().invitation.as_ref().unwrap();
        let addr = invitation.listener.local_addr().unwrap();
        let cert = invitation.certificate.clone();
        let digest: [u8; 32] = Sha256::digest(cert.as_ref()).into();
        assert_eq!(
            receive(&mut signals),
            control::offer(1, Ipv4Addr::LOCALHOST, digest, true)
        );

        // Close before the worker calls accept. The reset can surface at
        // accept, during socket setup or on the first read, depending on the OS.
        let reset = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
        rustix::net::sockopt::set_socket_linger(&reset, Some(Duration::ZERO)).unwrap();
        drop(reset);
        let viewer = scope.spawn(move || {
            // An unresponsive peer and a valid TLS client with a bad proof never see READY.
            let _silent = TcpStream::connect(addr).unwrap();
            let mut denied = client(addr, cert.clone());
            send(&mut denied, &[1; 32]);
            assert!(!matches!(denied.read(&mut [0;1]), Ok(n) if n>0));
            let mut peer = client(addr, cert);
            send(&mut peer, &PROOF[..12]);
            send(&mut peer, &PROOF[12..]);
            assert_eq!(receive(&mut peer), "READY control\n");
            assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err());
            send(&mut peer, b"rate 30\npointer 0 0 1\n");
            assert_eq!(receive(&mut local), "rate 30\n");
            fake_source.write_all(b"FRAME 2 2\n0123456789abcdef").unwrap();
            let jpeg = receive(&mut peer);
            let fields = jpeg.split_whitespace().collect::<Vec<_>>();
            assert_eq!((&fields[..3], fields[4]), (&["JPEG", "2", "2"][..], "1"));
            let mut image = vec![0; fields[3].parse().unwrap()];
            peer.read_exact(&mut image).unwrap();
            assert_eq!(turbojpeg::read_header(&image).unwrap().width, 2);
            send(&mut peer, b"ack 1\npointer 1 1 1\npointer 1 1 0\nrate 0\n");
            // First local input is the acknowledged click, never the pre-image click.
            assert_eq!(receive(&mut local), "pointer 1 1 1\n");
            assert_eq!(receive(&mut local), "pointer 1 1 0\n");
            assert_eq!(receive(&mut local), "rate 0\n");
            fake_source.write_all(b"PAUSED\n").unwrap();
            assert_eq!(receive(&mut peer), "PAUSED\n");
            send(&mut peer, b"rate 30\n");
            assert_eq!(receive(&mut local), "rate 30\n");
            let au = b"\x00\x00\x01\x67\x42\x00\x00\x01\x68\x01\x00\x00\x01\x65";
            fake_source.write_all(b"H264 2 2 14\n").unwrap();
            fake_source.write_all(au).unwrap();
            assert_eq!(receive(&mut peer), "H264 2 2 14 2\n");
            let mut got = [0; 14];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(&got, au);
            send(&mut peer, b"ack 2\n");
            let mut control = control;
            control.write_all(b"RENEW 1\n").unwrap();
            assert_eq!(receive(&mut signals), "RENEWED 1\n");
            control.write_all(b"CLOSE 1\n").unwrap();
            assert_eq!(receive(&mut signals), "CLOSED 1\n");
            assert_eq!(receive(&mut local), "rate 0\n");
            assert!(!matches!(peer.read(&mut [0;1]), Ok(n) if n>0));
        });
        while session.grant.is_some() && !viewer.is_finished() {
            assert!(Instant::now() < limit);
            if !session.step(&endpoint, &endpoint, &mut rx).unwrap() {
                break;
            }
        }
        viewer.join().unwrap();
        assert!(session.grant.is_none());
    });
}

#[test]
fn only_an_unattended_desktop_ends_when_no_viewer_is_left() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut watch = Watch {
        limit: Some(Duration::from_secs(120)),
        last: start,
    };
    for (granted, seconds, ends) in [
        (false, 119, false),
        (true, 300, false),
        (false, 301, false),
        (false, 419, false),
        (false, 420, true),
    ] {
        assert_eq!(watch.abandoned(granted, after(seconds)), ends);
    }
    assert_eq!(crate::Access::Attended(true).unwatched_limit(), None);
    #[cfg(target_os = "linux")]
    assert!(crate::Access::Unattended.unwatched_limit().is_some());
    let mut attended = Watch {
        limit: None,
        last: start,
    };
    assert!(!attended.abandoned(false, after(3000)));
}

#[test]
fn grants_require_exact_authority_and_a_deadline_even_for_silent_connections() {
    let stop = AtomicBool::new(false);
    let bridge = Bridge::new(false);
    let (native, _local) = pipe_pair();
    let (ssh, mut signals) = pipe_pair();
    let mut session = Session::new(isolated(), &bridge, native, ssh, &stop);
    let now = Instant::now();
    for control in [true, false] {
        session
            .apply(
                Command::Open {
                    id: 7,
                    control,
                    digest: [42; 32],
                },
                now,
            )
            .unwrap();
        if control {
            assert_eq!(receive(&mut signals), "UNAVAILABLE 7\n");
            assert!(session.grant.is_none());
        } else {
            assert!(receive(&mut signals).starts_with("OFFER 7 127.0.0.1 view "));
        }
    }
    session.apply(Command::Renew(9), now).unwrap();
    assert_eq!(receive(&mut signals), "CLOSED 9\n");
    session.apply(Command::Renew(7), now + Duration::from_secs(8)).unwrap();
    assert_eq!(receive(&mut signals), "RENEWED 7\n");
    assert!(session.grant.unwrap().expired(now + Duration::from_secs(10)));
}

#[test]
fn frame_channel_orders_markers_and_refuses_malformed_video() {
    let stopped = AtomicBool::new(false);
    let (output, mut frames) = frames::channel().unwrap();
    output.paused(&stopped).unwrap();
    assert!(matches!(frames.next().unwrap(), Frame::Paused));
    assert!(crate::protocol::read_event(&mut &b"H264 12 12 524289\n"[..], &mut Vec::new()).is_err());
    assert!(crate::protocol::read_event(&mut &b"H264 12 12 4\nxxxx"[..], &mut Vec::new()).is_err());
}

#[test]
fn jpeg_only_viewer_cannot_send_input_and_the_next_viewer_can_select_video() {
    let stop = AtomicBool::new(false);
    // Even when the local picker permits control the viewer can hold a lesser grant.
    let bridge = Bridge::new(true);
    let (native, mut adapter) = pipe_pair();
    let (ssh, mut signals) = pipe_pair();
    let (_control, endpoint) = UnixStream::pair().unwrap();
    thread::scope(|scope| {
        let (mut fake, source) = UnixStream::pair().unwrap();
        let (producer, mut frames) = frames::channel().unwrap();
        let bridge_ref = &bridge;
        let stop_ref = &stop;
        scope.spawn(move || {
            let _ = bridge_ref.stream(BufReader::new(source), &producer, stop_ref);
        });
        fake.write_all(b"READY control\n").unwrap();
        let limit = Instant::now() + TIMEOUT;
        let mut session = Session::new(isolated(), &bridge, native, ssh, &stop);
        while !session.ready {
            assert!(Instant::now() < limit);
            assert!(session.step(&endpoint, &endpoint, &mut frames).unwrap());
        }
        assert_eq!(receive(&mut signals), "READY direct-v1 control\n");
        for id in 1..=2 {
            session
                .apply(
                    Command::Open {
                        id,
                        control: false,
                        digest: Sha256::digest(PROOF).into(),
                    },
                    Instant::now(),
                )
                .unwrap();
            assert!(receive(&mut signals).starts_with(&format!("OFFER {id} 127.0.0.1 view ")));
            let invitation = session.grant.as_ref().unwrap().invitation.as_ref().unwrap();
            let address = invitation.listener.local_addr().unwrap();
            let cert = invitation.certificate.clone();
            let local = &mut adapter;
            let source = &mut fake;
            thread::scope(|watch| {
                let viewer=watch.spawn(move || {
                    // Only the second viewer knows the statistics. The first must never get a line of them.
                    let protocols: &[&[u8]] = if id==1 { &[] } else { &[socket::STATS_PROTOCOL] };
                    let mut peer=client_for(address,cert,protocols);
                    send(&mut peer,&PROOF);
                    assert_eq!(receive(&mut peer),"READY view\n");
                    if id==1 {
                        send(&mut peer,b"format jpeg\nrate 30\n");
                        assert_eq!(receive(local),"format jpeg\n");
                        assert_eq!(receive(local),"rate 30\n");
                        source.write_all(b"FRAME 2 2\n0123456789abcdef").unwrap();
                        let header=receive(&mut peer);
                        assert!(header.starts_with("JPEG 2 2 ") && header.ends_with(" 1\n"));
                        let size=header.split_whitespace().nth(3).unwrap().parse::<usize>().unwrap();
                        peer.read_exact(&mut vec![0;size]).unwrap();
                        send(&mut peer,b"ack 1\npointer 1 1 1\n");
                        // The denied click closes this grant. Only the pause reaches the adapter.
                        assert_eq!(receive(local),"rate 0\n");
                        assert_eq!(receive(local),"format video\n");
                    } else {
                        send(&mut peer,b"rate 30\n");
                        assert_eq!(receive(local),"rate 30\n");
                        // The old barrier is still pending. No new picture may cross it.
                        source.write_all(b"FRAME 2 2\n0123456789abcdefPAUSED\nH264 2 2 14\n\x00\x00\x01\x67\x42\x00\x00\x01\x68\x01\x00\x00\x01\x65").unwrap();
                        assert_eq!(receive(&mut peer),"H264 2 2 14 1\n");
                        peer.read_exact(&mut [0;14]).unwrap();
                        send(&mut peer,b"ack 1\n");
                        let stats=receive(&mut peer);
                        let delay=stats.strip_prefix("STATS 30 ").unwrap().trim_end();
                        assert!(delay.parse::<u64>().unwrap() < 5000, "{stats}");
                        send(&mut peer,b"format jpeg\n");
                        assert_eq!(receive(local),"rate 0\n");
                    }
                    assert!(!matches!(peer.read(&mut [0;1]), Ok(n) if n>0));
                });
                while session.grant.is_some() && !viewer.is_finished() {
                    assert!(Instant::now() < limit);
                    assert!(session.step(&endpoint, &endpoint, &mut frames).unwrap());
                }
                viewer.join().unwrap();
            });
            assert!(session.grant.is_none());
            assert_eq!(receive(&mut signals), format!("CLOSED {id}\n"));
        }
    });
}
