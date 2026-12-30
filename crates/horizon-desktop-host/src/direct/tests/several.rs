//! Several viewers of one desktop at the same time.
use super::*;

const KEY_FRAME: &[u8] = b"H264 2 2 14\n\x00\x00\x01\x67\x42\x00\x00\x01\x68\x01\x00\x00\x01\x65";
const NEXT_FRAME: &[u8] = b"H264 2 2 6\n\x00\x00\x01\x41\x9a\x02";
type Viewer = BufReader<StreamOwned<ClientConnection, TcpStream>>;

/// The session runs on this thread between the steps of the test. The viewers block, so
/// each of their reads runs on its own thread while the session steps.
struct Lab<'a> {
    session: session::Session<'a, UnixStream, UnixStream>,
    frames: Frames,
    endpoint: UnixStream,
    _control: UnixStream,
    source: UnixStream,
    local: BufReader<UnixStream>,
    signals: BufReader<UnixStream>,
}

impl Lab<'_> {
    fn during<T: Send>(&mut self, work: impl FnOnce() -> T + Send) -> T {
        let limit = Instant::now() + TIMEOUT;
        thread::scope(|scope| {
            let work = scope.spawn(work);
            while !work.is_finished() {
                assert!(Instant::now() < limit, "the session gave no answer");
                assert!(
                    self.session
                        .step(&self.endpoint, &self.endpoint, &mut self.frames)
                        .unwrap()
                );
            }
            work.join().unwrap()
        })
    }

    fn native(&mut self) -> String {
        let mut local = self.local.get_ref().try_clone().map(BufReader::new).unwrap();
        // One byte at a time: a second reader of the socket must not lose bytes.
        self.during(move || {
            let mut line = Vec::new();
            while !line.ends_with(b"\n") {
                let mut byte = [0];
                local.get_mut().read_exact(&mut byte).unwrap();
                line.extend(byte);
            }
            String::from_utf8(line).unwrap()
        })
    }

    fn invite(&mut self, id: u64, control: bool, proof: [u8; 32]) -> (SocketAddr, CertificateDer<'static>) {
        let digest = Sha256::digest(proof).into();
        self.session
            .apply(Command::Open { id, control, digest }, Instant::now())
            .unwrap();
        assert!(receive(&mut self.signals).starts_with(&format!("OFFER {id} ")));
        let door = self.session.door.as_ref().unwrap();
        (door.listener.local_addr().unwrap(), door.certificate.clone())
    }

    fn join(&mut self, id: u64, control: bool) -> Viewer {
        let proof = [u8::try_from(id).unwrap(); 32];
        let (addr, cert) = self.invite(id, control, proof);
        self.enter(addr, cert, proof, control)
    }

    fn enter(&mut self, addr: SocketAddr, cert: CertificateDer<'static>, proof: [u8; 32], control: bool) -> Viewer {
        self.during(move || {
            let mut viewer = client(addr, cert);
            send(&mut viewer, &proof);
            assert_eq!(receive(&mut viewer), format!("READY {}\n", mode(control)));
            viewer
        })
    }

    fn say(&mut self, viewer: &mut Viewer, bytes: &[u8]) {
        self.during(|| send(viewer, bytes));
    }

    fn picture(&mut self, viewer: &mut Viewer) -> String {
        self.during(|| {
            let header = receive(viewer);
            let size = header.split(' ').nth(3).unwrap().parse().unwrap();
            viewer.read_exact(&mut vec![0; size]).unwrap();
            header
        })
    }

    /// Step long enough that everything on the way has arrived.
    fn settle(&mut self) {
        self.during(|| thread::sleep(Duration::from_millis(120)));
    }

    fn silent(&mut self) -> bool {
        self.settle();
        let local = self.local.get_ref();
        local.set_nonblocking(true).unwrap();
        let nothing = matches!((&*local).read(&mut [0; 1]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        local.set_nonblocking(false).unwrap();
        nothing
    }
}

fn with_lab(control: bool, test: impl FnOnce(&mut Lab<'_>)) {
    let stopped = AtomicBool::new(false);
    let bridge = Bridge::new(control);
    let (native, local) = pipe_pair();
    let (ssh, signals) = pipe_pair();
    let (keep, endpoint) = UnixStream::pair().unwrap();
    let (mut source, output) = UnixStream::pair().unwrap();
    let (tx, frames) = frames::channel().unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = bridge.stream(BufReader::new(output), &tx, &stopped);
        });
        writeln!(source, "READY {}", mode(control)).unwrap();
        let mut lab = Lab {
            session: session::Session::new(isolated(), &bridge, native, ssh, &stopped),
            frames,
            endpoint,
            _control: keep,
            source,
            local,
            signals,
        };
        while !lab.session.ready {
            assert!(lab.session.step(&lab.endpoint, &lab.endpoint, &mut lab.frames).unwrap());
        }
        receive(&mut lab.signals);
        test(&mut lab);
        stopped.store(true, Ordering::Release);
    });
}

#[test]
fn a_second_viewer_joins_with_a_complete_picture_and_the_first_continues() {
    with_lab(true, |lab| {
        let mut laptop = lab.join(1, true);
        lab.say(&mut laptop, b"rate 30\n");
        assert_eq!(lab.native(), "rate 30\n");
        lab.source.write_all(KEY_FRAME).unwrap();
        assert_eq!(lab.picture(&mut laptop), "H264 2 2 14 1\n");
        lab.say(&mut laptop, b"ack 1\n");

        let mut phone = lab.join(2, true);
        assert!(lab.silent(), "a viewer that asks for no picture changes nothing");
        lab.say(&mut phone, b"rate 24\n");
        assert_eq!(lab.native(), "rate 0\n");
        assert_eq!(lab.native(), "rate 24\n");
        // The second viewer cannot decode this one, and the capture restarts anyway.
        lab.source.write_all(NEXT_FRAME).unwrap();
        lab.source.write_all(b"PAUSED\n").unwrap();
        lab.source.write_all(KEY_FRAME).unwrap();
        assert_eq!(lab.picture(&mut phone), "H264 2 2 14 1\n");
        assert_eq!(
            lab.picture(&mut laptop),
            "H264 2 2 14 2\n",
            "no pause and no lost sequence for the first viewer"
        );
        lab.say(&mut phone, b"ack 1\n");
        lab.say(&mut laptop, b"ack 2\n");
        lab.source.write_all(NEXT_FRAME).unwrap();
        assert_eq!(lab.picture(&mut phone), "H264 2 2 6 2\n");
        assert_eq!(lab.picture(&mut laptop), "H264 2 2 6 3\n");
        lab.say(&mut phone, b"ack 2\npointer 1 1 0\n");
        assert_eq!(lab.native(), "pointer 1 1 0\n");
        lab.say(&mut laptop, b"ack 3\npointer 0 0 0\n");
        assert_eq!(lab.native(), "pointer 0 0 0\n", "both can control");

        // One viewer pauses, and later leaves. The other gets each picture.
        lab.say(&mut phone, b"rate 0\n");
        assert_eq!(lab.during(|| receive(&mut phone)), "PAUSED\n");
        assert_eq!(lab.native(), "rate 30\n");
        lab.source.write_all(NEXT_FRAME).unwrap();
        assert_eq!(lab.picture(&mut laptop), "H264 2 2 6 4\n");
        lab.session.apply(Command::Close(2), Instant::now()).unwrap();
        assert_eq!(receive(&mut lab.signals), "CLOSED 2\n");
        assert!(!lab.during(|| matches!(phone.read(&mut [0; 1]), Ok(n) if n > 0)));
        lab.session.apply(Command::Renew(1), Instant::now()).unwrap();
        assert_eq!(receive(&mut lab.signals), "RENEWED 1\n");
        assert!(lab.silent());
    });
}

#[test]
fn two_viewers_that_wait_use_one_door_and_each_proof_opens_only_its_own_grant() {
    with_lab(true, |lab| {
        let first = lab.invite(1, false, [1; 32]);
        let second = lab.invite(2, true, [2; 32]);
        assert_eq!(first, second);
        let (addr, cert) = first;
        let _phone = lab.enter(addr, cert.clone(), [2; 32], true);
        let spent = cert.clone();
        assert!(!lab.during(move || {
            let mut thief = client(addr, spent);
            send(&mut thief, &[2; 32]);
            matches!(thief.read(&mut [0; 1]), Ok(n) if n > 0)
        }));
        let _laptop = lab.enter(addr, cert, [1; 32], false);
        assert!(lab.session.door.is_none());
        assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err());
    });
}

#[test]
fn a_viewer_that_leaves_with_a_button_down_releases_it_and_a_denied_click_ends_one_viewer() {
    with_lab(true, |lab| {
        let mut laptop = lab.join(1, true);
        let mut phone = lab.join(2, false);
        lab.say(&mut laptop, b"rate 30\n");
        lab.say(&mut phone, b"rate 30\n");
        assert_eq!(lab.native(), "rate 30\n");
        lab.source.write_all(KEY_FRAME).unwrap();
        lab.picture(&mut laptop);
        lab.picture(&mut phone);
        lab.say(&mut phone, b"ack 1\n");
        lab.say(&mut laptop, b"ack 1\npointer 1 1 1\n");
        assert_eq!(lab.native(), "pointer 1 1 1\n");
        lab.session.apply(Command::Close(1), Instant::now()).unwrap();
        assert_eq!(receive(&mut lab.signals), "CLOSED 1\n");
        assert_eq!(lab.native(), "rate 0\n", "the adapter releases the button in a pause");
        assert_eq!(lab.native(), "rate 30\n");
        lab.source.write_all(b"PAUSED\n").unwrap();
        lab.source.write_all(KEY_FRAME).unwrap();
        assert_eq!(lab.picture(&mut phone), "H264 2 2 14 2\n");

        lab.say(&mut phone, b"ack 2\npointer 1 1 1\n");
        assert_eq!(lab.native(), "rate 0\n");
        assert_eq!(receive(&mut lab.signals), "CLOSED 2\n");
        assert!(!lab.session.watched());
    });
}

#[test]
fn a_viewer_without_video_moves_all_to_images_and_a_slow_one_does_not_stop_the_other() {
    with_lab(false, |lab| {
        let mut laptop = lab.join(1, false);
        lab.say(&mut laptop, b"rate 30\n");
        assert_eq!(lab.native(), "rate 30\n");
        lab.source.write_all(KEY_FRAME).unwrap();
        lab.picture(&mut laptop);
        lab.say(&mut laptop, b"ack 1\n");
        let mut tablet = lab.join(2, false);
        lab.say(&mut tablet, b"format jpeg\nrate 30\n");
        for line in ["rate 0\n", "format jpeg\n", "rate 30\n"] {
            assert_eq!(lab.native(), line);
        }
        lab.source.write_all(b"PAUSED\n").unwrap();
        // The tablet never acknowledges. After its window is full, only the laptop continues.
        for sequence in 1..=6u8 {
            let mut raw = b"FRAME 2 2\n".to_vec();
            raw.extend([sequence; 16]);
            lab.source.write_all(&raw).unwrap();
            let header = lab.picture(&mut laptop);
            assert!(header.starts_with("JPEG 2 2 "), "{header}");
            assert!(header.ends_with(&format!(" {}\n", sequence + 1)), "{header}");
            lab.say(&mut laptop, format!("ack {}\n", sequence + 1).as_bytes());
        }
        assert!(!lab.session.viewers[1].synced);
        assert_eq!(lab.session.viewers.len(), 2);
    });
}

#[test]
fn a_viewer_without_video_stays_when_it_starts_with_the_first_video_picture() {
    with_lab(false, |lab| {
        let mut laptop = lab.join(1, false);
        lab.say(&mut laptop, b"rate 30\n");
        assert_eq!(lab.native(), "rate 30\n");
        let mut tablet = lab.join(2, false);
        // No step runs here, so one step gets the request and the picture together.
        send(&mut tablet, b"format jpeg\nrate 30\n");
        lab.source.write_all(KEY_FRAME).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(lab.picture(&mut laptop), "H264 2 2 14 1\n");
        lab.say(&mut laptop, b"ack 1\n");
        for line in ["rate 0\n", "format jpeg\n", "rate 30\n"] {
            assert_eq!(lab.native(), line);
        }
        assert_eq!(
            lab.session.viewers.len(),
            2,
            "the video picture must not end the tablet"
        );

        lab.source.write_all(b"PAUSED\nFRAME 2 2\n").unwrap();
        lab.source.write_all(&[7; 16]).unwrap();
        assert!(lab.picture(&mut tablet).starts_with("JPEG 2 2 "));
        assert!(lab.picture(&mut laptop).starts_with("JPEG 2 2 "));
    });
}

#[test]
fn a_desktop_has_a_limit_of_viewers() {
    with_lab(false, |lab| {
        for id in 1..=session::MAX_VIEWERS {
            let id = u64::try_from(id).unwrap();
            lab.invite(id, false, [u8::try_from(id).unwrap(); 32]);
        }
        let open = Command::Open {
            id: 90,
            control: false,
            digest: [90; 32],
        };
        lab.session.apply(open, Instant::now()).unwrap();
        assert_eq!(receive(&mut lab.signals), "UNAVAILABLE 90\n");
    });
}
