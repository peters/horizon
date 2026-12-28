use std::io::BufRead;
use std::sync::mpsc;

use super::*;
use crate::device::attended::{AttendedDesktop, DeviceInputCommand, tests::jpeg};

#[test]
fn direct_destination_only_no_shell_arguments_or_forwarding() {
    let destination = SshConnection {
        host: "desktop.example".into(),
        user: Some("viewer".into()),
        port: Some(2222),
        ..Default::default()
    };
    for control in [true, false] {
        let command = ssh_command(&destination, control).expect("direct connection");
        assert_eq!(command.get_program(), "ssh");
        let args: Vec<_> = command.get_args().map(|arg| arg.to_str().expect("ASCII")).collect();
        for required in [
            "-T",
            "none",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "2222",
        ] {
            assert!(args.contains(&required));
        }
        assert!(!args.contains(&"-W"));
        assert_eq!(args[args.len() - 2], "viewer@desktop.example");
        let expected = if control {
            r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio --control"#
        } else {
            r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio"#
        };
        assert_eq!(args.last(), Some(&expected));
    }
    for bad in [
        SshConnection {
            host: "-oHostKeyAlias=other".into(),
            ..destination.clone()
        },
        SshConnection {
            user: Some("viewer@other".into()),
            ..destination.clone()
        },
        SshConnection {
            port: Some(0),
            ..destination.clone()
        },
        SshConnection {
            remote_command: Some("unexpected".into()),
            ..destination.clone()
        },
        SshConnection {
            identity_file: Some("key".into()),
            ..destination.clone()
        },
        SshConnection {
            proxy_jump: Some("other".into()),
            ..destination.clone()
        },
        SshConnection {
            extra_args: vec!["-L".into()],
            ..destination
        },
    ] {
        assert!(matches!(ssh_command(&bad, true), Err(Failure::Destination)));
    }
}

const WAIT: Duration = Duration::from_secs(3);

type Fixture = (
    AttendedDesktop,
    BufReader<UnixStream>,
    mpsc::Receiver<()>,
    thread::JoinHandle<()>,
);

fn fixture() -> Fixture {
    fixture_for(DesktopTarget::Attended(SshConnection::default()), true)
}

fn fixture_for(target: DesktopTarget, control: bool) -> Fixture {
    let (wake, events) = mpsc::channel();
    let session = Session::new(
        control,
        Arc::default(),
        Arc::new(move || {
            wake.send(()).expect("test event receiver");
        }),
    );
    let owner = AttendedDesktop {
        session: Arc::clone(&session),
    };
    owner.set_local_fps(20);
    let (client, peer) = UnixStream::pair().expect("test socket pair");
    peer.set_read_timeout(Some(WAIT)).expect("bounded read");
    let worker = thread::spawn(move || {
        let mut channel = Channel::new(&session, client).expect("channel");
        let result = channel.receive(&target);
        session.end(result.err());
        channel.close();
    });
    (owner, BufReader::new(peer), events, worker)
}

fn line(peer: &mut BufReader<UnixStream>) -> String {
    let mut out = String::new();
    peer.read_line(&mut out).expect("command");
    out
}

#[test]
fn dropping_during_approval_closes_stdin_without_sending_any_command() {
    let (owner, mut peer, _events, worker) = fixture();
    drop(owner);
    assert_eq!(line(&mut peer), "");
    worker.join().expect("worker exit");
}

#[test]
fn duplex_channel_waits_for_approval_and_processes_a_pause_during_a_partial_frame() {
    let (owner, mut peer, events, worker) = fixture();
    peer.get_mut().write_all(b"READY control\n").expect("approval");
    events.recv_timeout(WAIT).expect("connected");
    assert_eq!(line(&mut peer), "rate 20\n");
    let frame = jpeg(2);
    peer.get_mut().write_all(&frame).expect("first frame");
    events.recv_timeout(WAIT).expect("frame");
    let rgba = owner.latest_frame().expect("visible");
    assert_eq!((rgba.width, rgba.height), (2, 1));
    assert_eq!(rgba.rgba.len(), 8);
    assert!(rgba.rgba[0] > 240);
    assert_eq!(rgba.rgba[3], 255);
    assert!(owner.input(DeviceInputCommand::Text("ok".into())));
    assert_eq!(line(&mut peer), "text 6f6b\n");
    peer.get_mut().write_all(&frame[..32]).expect("partial record");
    owner.release_input();
    assert_eq!(line(&mut peer), "rate 0\n");
    assert_eq!(line(&mut peer), "rate 20\n");
    peer.get_mut().write_all(&frame[32..]).expect("stale record");
    peer.get_mut().write_all(b"PAUSED\n").expect("ack");
    peer.get_mut().write_all(&frame).expect("fresh record");
    events.recv_timeout(WAIT).expect("resumed frame");
    assert_eq!(owner.latest_frame().expect("visible").seq, rgba.seq + 1);
    owner.stop();
    assert_eq!(line(&mut peer), "stop\n");
    worker.join().expect("worker exit");
    assert!(owner.stopped());
    assert!(owner.error().is_none());
    assert!(
        owner
            .session
            .worker
            .get()
            .expect("registered waker")
            .upgrade()
            .is_none()
    );
}

#[test]
fn wrong_grant_ends_without_rates_and_never_echoes_remote_content() {
    let (owner, mut peer, events, worker) = fixture();
    peer.get_mut()
        .write_all(b"READY view confidential\n")
        .expect("wrong grant");
    events.recv_timeout(WAIT).expect("stopped");
    assert!(owner.stopped());
    assert!(!owner.error().expect("failure").contains("confidential"));
    assert_eq!(line(&mut peer), "");
    worker.join().expect("worker exit");
}

fn managed_target() -> DesktopTarget {
    DesktopTarget::Managed(crate::device::ManagedTargetId::parse("lab-42").unwrap())
}

#[test]
fn managed_never_accepts_attended_or_mismatched_grants() {
    for (control, reply) in [
        (false, "READY view\n"),
        (true, "READY control\n"),
        (true, "READY managed-v1 view\n"),
        (false, "READY managed-v1 control\n"),
        (true, "READY managed-v1 control confidential\n"),
    ] {
        let (owner, mut peer, events, worker) = fixture_for(managed_target(), control);
        peer.get_mut().write_all(reply.as_bytes()).unwrap();
        events.recv_timeout(WAIT).unwrap();
        assert!(owner.stopped());
        assert!(!owner.connected());
        assert_eq!(owner.error(), Some(Failure::ManagedAccess.to_string()));
        assert_eq!(line(&mut peer), "");
        worker.join().unwrap();
    }
}

#[test]
fn managed_grant_starts_only_the_requested_access_after_ready() {
    for (control, reply) in [(true, "READY managed-v1 control\n"), (false, "READY managed-v1 view\n")] {
        let (owner, mut peer, events, worker) = fixture_for(managed_target(), control);
        peer.get_mut().write_all(reply.as_bytes()).unwrap();
        events.recv_timeout(WAIT).unwrap();
        assert!(owner.connected());
        assert_eq!(line(&mut peer), "rate 20\n");
        assert!(!owner.input(DeviceInputCommand::Text("before".into())));
        peer.get_mut().write_all(&jpeg(2)).unwrap();
        events.recv_timeout(WAIT).unwrap();
        assert!(owner.latest_frame().is_some());
        assert_eq!(owner.input(DeviceInputCommand::Text("ok".into())), control);
        if control {
            assert_eq!(line(&mut peer), "text 6f6b\n");
        }
        owner.stop();
        assert_eq!(line(&mut peer), "stop\n");
        worker.join().unwrap();
    }
}
