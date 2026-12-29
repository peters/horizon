use super::super::tests::{client, receive, send};
use super::*;
use crate::adapter;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;
use std::thread;

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let mut bytes = [0; 12];
        rustls::crypto::aws_lc_rs::default_provider()
            .secure_random
            .fill(&mut bytes)
            .unwrap();
        let path = std::env::temp_dir().join(format!("personal-test-{}", hex(&bytes)));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn mismatched_local_identity_fails_before_network_setup() {
    let dir = Directory::new();
    let store = Store::open(&dir.0).unwrap();
    let mut state = Enrollment::new(false).unwrap();
    state.identity.key = socket::Identity::generate().unwrap().key;
    store.write(&state).unwrap();
    assert!(store.read().is_err());
}

#[test]
fn private_registration_reopens_and_rejects_replaced_or_damaged_records() {
    let dir = Directory::new();
    let mut state = Enrollment::new(true).unwrap();
    let store = Store::open(&dir.0).unwrap();
    assert!(store.read().unwrap().is_none());
    assert!(Store::open(&dir.0).is_err());
    state.add([1; 32]).unwrap();
    let mut collision = [1; 32];
    collision[16] = 2;
    assert!(state.add(collision).is_err());
    for x in 2..=16 {
        state.add([x; 32]).unwrap();
    }
    assert!(state.add([17; 32]).is_err());
    store.write(&state).unwrap();
    drop(store);
    let store = Store::open(&dir.0).unwrap();
    let copy = store.read().unwrap().unwrap();
    assert!(copy.control);
    assert_eq!(copy.devices, state.devices);
    assert_eq!(copy.identity.certificate, state.identity.certificate);
    let file = dir.0.join(".horizon-desktop/personal/enabled");
    let mut buf = fs::read(&file).unwrap();
    buf.pop();
    fs::write(&file, buf).unwrap();
    assert!(store.read().is_err());
    store.write(&state).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.read().is_err());
    store.remove().unwrap();
    symlink("lock", &file).unwrap();
    assert!(store.read().is_err());
    store.remove().unwrap();
    assert!(store.read().unwrap().is_none());
}

fn fake_screen(control: bool) -> io::Result<adapter::Source> {
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        r#"
    printf 'READY %s\n' "$1"
    while IFS= read -r line;do
        case "$line" in
            "rate 0") printf 'PAUSED\n';;
            rate*) printf 'FRAME 2 2\n0123456789abcdef';;
            pointer*) printf 'FRAME 2 2\nfedcba9876543210';;
        esac
    done
    "#,
        "synthetic",
        mode(control),
    ]);
    adapter::Adapter::spawn(cmd)
}

fn fixture(dir: &Directory, control: bool) -> (Host<UnixStream>, BufReader<UnixStream>) {
    let store = Store::open(&dir.0).unwrap();
    let (writer, reader) = UnixStream::pair().unwrap();
    reader.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let enrollment = store
        .read()
        .unwrap()
        .unwrap_or_else(|| Enrollment::new(control).unwrap());
    store.write(&enrollment).unwrap();
    let mut host = Host {
        store,
        enrollment: Some(enrollment),
        link: None,
        activity: Activity::Idle,
        next_check: Instant::now(),
        stopped: Arc::new(AtomicBool::new(false)),
        output: Some(Writer::new(writer, Duration::from_secs(2)).unwrap()),
        partial: vec![],
        address: || Ok(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
        capture: fake_screen,
    };
    host.listen().unwrap();
    let mut replies = BufReader::new(reader);
    assert_eq!(receive(&mut replies), format!("ON {}\n", mode(control)));
    (host, replies)
}

fn frame(reader: &mut impl std::io::BufRead, n: u8) {
    let line = receive(reader);
    assert!(line.starts_with("JPEG 2 2 ") && line.ends_with(&format!(" {n}\n")));
    let size = line.split_ascii_whitespace().nth(3).unwrap().parse::<usize>().unwrap();
    reader.read_exact(&mut vec![0; size]).unwrap();
}

#[test]
fn invitation_needs_matching_local_confirmation_then_saved_device_can_reconnect_and_be_revoked() {
    let dir = Directory::new();
    let key = [42; 32];
    let hash: DigestBytes = Sha256::digest(key).into();
    let id = device_id(&hash);
    let mut spent = [0; 32];
    for run in 0..2 {
        let (mut host, mut replies) = fixture(&dir, true);
        let listener = &host.link.as_ref().unwrap().listener;
        let addr = listener.listener.local_addr().unwrap();
        let cert = listener.certificate.clone();
        let pin = hex(&listener.fingerprint);
        let (mut ctrl, input) = UnixStream::pair().unwrap();
        thread::scope(|scope| {
            let worker = scope.spawn(move || host.serve(&input));
            if run == 0 {
                assert_eq!(receive(&mut replies), "IDLE\n");
                for approve in [false, true] {
                    ctrl.write_all(b"INVITE 4142\n").unwrap();
                    let qr = receive(&mut replies);
                    let prefix = format!("QR horizon://desktop?v=1&ip=127.0.0.1&pin={pin}&invite=");
                    let Some(token) = qr
                        .strip_prefix(&prefix)
                        .and_then(|part| part.strip_suffix("&mode=control&name=4142\n"))
                    else {
                        panic!("invalid invitation")
                    };
                    for (n, item) in spent.iter_mut().enumerate() {
                        *item = u8::from_str_radix(&token[n * 2..n * 2 + 2], 16).unwrap();
                    }
                    let mut peer = client(addr, cert.clone());
                    send(&mut peer, &spent);
                    let first = receive(&mut peer);
                    let Some(code) = first.strip_prefix("PAIR ").and_then(|s| s.strip_suffix(" control\n")) else {
                        panic!("missing challenge")
                    };
                    assert_eq!(code.len(), 6);
                    send(&mut peer, format!("SAVE {}\n", hex(&hash)).as_bytes());
                    let verify = receive(&mut replies);
                    let comparison = verify.strip_prefix("VERIFY ").and_then(|v| v.strip_suffix('\n'));
                    assert!(comparison.is_some_and(|displayed| displayed == code));
                    if approve {
                        writeln!(ctrl, "ALLOW {code}").unwrap();
                        assert_eq!(receive(&mut replies), format!("DEVICE {id}\n"));
                        assert_eq!(receive(&mut peer), "SAVED\n");
                    } else {
                        ctrl.write_all(b"ALLOW wrong\n").unwrap();
                        assert_eq!(receive(&mut replies), "ERROR INVALID\n");
                    }
                    assert_eq!(receive(&mut replies), "IDLE\n");
                }
            } else {
                assert_eq!(receive(&mut replies), format!("DEVICE {id}\n"));
                assert_eq!(receive(&mut replies), "IDLE\n");
            }
            let mut replay = client(addr, cert.clone());
            send(&mut replay, &spent);
            assert!(matches!(replay.read(&mut [0; 1]), Err(_) | Ok(0)));
            let mut viewer = client(addr, cert.clone());
            send(&mut viewer, &key);
            assert_eq!(receive(&mut replies), format!("ACTIVE {id}\n"));
            assert_eq!(receive(&mut viewer), "READY control\n");
            send(&mut viewer, b"rate 30\n");
            frame(&mut viewer, 1);
            send(&mut viewer, b"ack 1\npointer 1 1 1\n");
            frame(&mut viewer, 2);
            if run == 0 {
                ctrl.write_all(b"STOP\n").unwrap();
            } else {
                writeln!(ctrl, "REVOKE {id}").unwrap();
                assert_eq!(receive(&mut replies), format!("REMOVED {id}\n"));
            }
            assert_eq!(receive(&mut replies), "IDLE\n");
            assert!(matches!(viewer.read(&mut [0; 1]), Err(_) | Ok(0)));
            if run == 1 {
                let mut revoked = client(addr, cert);
                send(&mut revoked, &key);
                assert!(matches!(revoked.read(&mut [0; 1]), Err(_) | Ok(0)));
            }
            drop(ctrl);
            worker.join().unwrap().unwrap();
        });
    }
}

#[test]
fn a_cancelled_or_expired_offer_cannot_be_confirmed() {
    let dir = Directory::new();
    let (mut host, mut replies) = fixture(&dir, false);
    assert_eq!(receive(&mut replies), "IDLE\n");
    host.command("INVITE 41").unwrap();
    host.advance(Instant::now() + Duration::from_secs(121)).unwrap();
    assert!(receive(&mut replies).starts_with("QR "));
    assert_eq!(receive(&mut replies), "ERROR EXPIRED\n");
    assert_eq!(receive(&mut replies), "IDLE\n");
    host.command("INVITE 41").unwrap();
    host.command("CANCEL").unwrap();
    assert!(receive(&mut replies).starts_with("QR "));
    assert_eq!(receive(&mut replies), "IDLE\n");
    assert_eq!(host.enrollment.unwrap().devices, Vec::<DigestBytes>::new());
}

#[test]
fn view_rejects_input_and_never_queues_a_second_viewer_behind_the_first() {
    use std::net::TcpStream;
    let dir = Directory::new();
    let (mut host, mut replies) = fixture(&dir, false);
    assert_eq!(receive(&mut replies), "IDLE\n");
    let key = [29; 32];
    let hash: DigestBytes = Sha256::digest(key).into();
    host.enrollment.as_mut().unwrap().add(hash).unwrap();
    let listener = &host.link.as_ref().unwrap().listener;
    let addr = listener.listener.local_addr().unwrap();
    let cert = listener.certificate.clone();
    let (ctrl, input) = UnixStream::pair().unwrap();
    thread::scope(|scope| {
        let worker = scope.spawn(move || host.serve(&input));
        let mut viewer = client(addr, cert);
        send(&mut viewer, &key);
        assert_eq!(receive(&mut replies), format!("ACTIVE {}\n", device_id(&hash)));
        assert_eq!(receive(&mut viewer), "READY view\n");
        let mut extra = TcpStream::connect(addr).unwrap();
        extra.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        match extra.read(&mut [0; 1]) {
            Ok(0) => (),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => (),
            _ => panic!("a second connection was not rejected"),
        }
        send(&mut viewer, b"rate 30\n");
        frame(&mut viewer, 1);
        send(&mut viewer, b"ack 1\npointer 1 1 1\n");
        assert_eq!(receive(&mut replies), "IDLE\n");
        assert!(matches!(viewer.read(&mut [0; 1]), Err(_) | Ok(0)));
        drop(ctrl);
        worker.join().unwrap().unwrap();
    });
}

#[test]
fn losing_the_tunnel_cancels_the_invitation_and_allows_a_clean_rebind() {
    let dir = Directory::new();
    let (mut host, mut replies) = fixture(&dir, false);
    assert_eq!(receive(&mut replies), "IDLE\n");
    host.command("INVITE 41").unwrap();
    assert!(receive(&mut replies).starts_with("QR "));
    let old = host.link.as_ref().unwrap().listener.fingerprint;
    let address = host.address;
    host.address = || Err(io::ErrorKind::AddrNotAvailable.into());
    host.listen().unwrap();
    assert!(host.link.is_none());
    assert_eq!(receive(&mut replies), "ERROR NETWORK\n");
    assert_eq!(receive(&mut replies), "IDLE\n");
    host.address = address;
    host.listen().unwrap();
    assert_eq!(receive(&mut replies), "ON view\n");
    assert_eq!(receive(&mut replies), "IDLE\n");
    assert_eq!(host.link.unwrap().listener.fingerprint, old);
    assert!(matches!(host.activity, Activity::Idle));
}
