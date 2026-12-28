use std::io::{BufReader, Read};
use std::os::unix::net::UnixStream;

use super::*;

fn output() -> (Writer<UnixStream>, BufReader<UnixStream>) {
    let (writer, reader) = UnixStream::pair().unwrap();
    reader.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    (
        Writer::new(writer, Duration::from_secs(1)).unwrap(),
        BufReader::new(reader),
    )
}

#[test]
fn only_complete_current_images_enable_control() {
    let bridge = Bridge::new(true);
    let stopped = AtomicBool::new(false);
    let (viewer, mut stream) = output();
    let now = Instant::now();
    {
        let mut state = bridge.state().unwrap();
        assert!(state.command(Command::Rate(30), true, now).is_err());
        state.ready = true;
        assert!(state.command(Command::Rate(0), true, now).unwrap());
        assert!(state.command(Command::Rate(30), true, now).unwrap());
        assert!(!state.command(Command::Text, true, now).unwrap());
    }
    let raw = b"READY control\nFRAME 1 1\nABCDPAUSED\nFRAME 1 1\n\xff\0\0\xff";
    // The test stream ends abruptly after one fresh image.
    assert!(bridge.stream(&raw[..], &viewer, &stopped).is_err());
    drop(viewer);
    let mut header = String::new();
    for _ in 0..3 {
        stream.read_line(&mut header).unwrap();
    }
    let size: usize = header
        .strip_prefix("READY control\nPAUSED\nJPEG 1 1 ")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut jpeg = Vec::new();
    stream.read_to_end(&mut jpeg).unwrap();
    assert_eq!(jpeg.len(), size);
    assert_eq!(turbojpeg::read_header(&jpeg).unwrap().subsamp, turbojpeg::Subsamp::None);
    let rgb = turbojpeg::decompress(&jpeg, turbojpeg::PixelFormat::RGB).unwrap();
    assert_eq!((rgb.width, rgb.height), (1, 1));
    assert!(rgb.pixels[0] > 245 && rgb.pixels[1] < 10 && rgb.pixels[2] < 10);
    let mut state = bridge.state().unwrap();
    assert!(!state.command(Command::Text, false, now).unwrap());
    assert!(state.command(Command::Text, true, now).unwrap());
    assert!(state.command(Command::Rate(0), true, now).unwrap());
    assert!(!state.command(Command::Text, true, now).unwrap());
}

#[test]
fn idle_release_preserves_demand_and_viewer_pause_count() {
    let bridge = Bridge::new(true);
    let stopped = AtomicBool::new(false);
    let now = Instant::now();
    {
        let mut state = bridge.state().unwrap();
        state.ready = true;
        state.rate = 15;
        state.delivered = true;
        assert!(state.command(Command::Key(65, true), true, now).unwrap());
        assert!(state.command(Command::Pointer(1), true, now).unwrap());
        assert_eq!(state.release_idle(now).unwrap(), None);
        assert_eq!(state.release_idle(now + HOLD_TIMEOUT).unwrap(), Some(15));
        assert!(state.keys.is_empty());
        assert_eq!(state.buttons, 0);
        assert!(!state.delivered);
        assert!(state.command(Command::Rate(0), true, now).unwrap());
        assert!(state.command(Command::Rate(0), true, now).unwrap());
    }
    let (viewer, mut stream) = output();
    let raw = b"READY control\nPAUSED\nPAUSED\nPAUSED\nPAUSED\n";
    assert!(bridge.stream(&raw[..], &viewer, &stopped).is_err());
    drop(viewer);
    let mut received = String::new();
    stream.read_to_string(&mut received).unwrap();
    assert_eq!(received, "READY control\nPAUSED\nPAUSED\n");
}

#[test]
fn only_consecutive_identical_images_at_the_same_size_are_skipped() {
    let bridge = Bridge::new(false);
    bridge.state().unwrap().rate = 15;
    let (writer, mut reader) = output();
    let mut raw = b"READY view\n".to_vec();
    let a = [0; 8];
    let b = [0, 0, 0, 0, 0, 0, 255, 0];
    for pixels in [a, a, b, b, a] {
        raw.extend_from_slice(b"FRAME 2 1\n");
        raw.extend_from_slice(&pixels);
    }
    raw.extend_from_slice(b"FRAME 1 2\n");
    raw.extend_from_slice(&a);
    assert!(bridge.stream(&raw[..], &writer, &AtomicBool::new(false)).is_err());
    drop(writer);
    let mut actual = Vec::new();
    reader.read_to_end(&mut actual).unwrap();
    let mut encoder = protocol::compressor().unwrap();
    let mut expected = b"READY view\n".to_vec();
    for (width, height, pixels) in [(2, 1, a), (2, 1, b), (2, 1, a), (1, 2, a)] {
        let jpeg = protocol::encode(&mut encoder, &pixels, width, height).unwrap();
        expected.extend_from_slice(format!("JPEG {width} {height} {}\n", jpeg.len()).as_bytes());
        expected.extend_from_slice(&jpeg);
    }
    assert_eq!(actual, expected);
}

#[test]
fn a_split_frame_keeps_its_prefix_and_does_not_consume_the_next_record() {
    let source = b"FRAME 2 1\nABCDEFGHFRAME 2 1\nABCDEFGHFRAME 2 1\nABCDEFGIPAUSED\n";
    for capacity in [1, 3, 5, 64] {
        let mut reader = BufReader::with_capacity(capacity, &source[..]);
        let mut pixels = Vec::new();
        for (repeat, value) in [(false, b"ABCDEFGH"), (true, b"ABCDEFGH"), (false, b"ABCDEFGI")] {
            assert!(matches!(
                protocol::read_event(&mut reader, &mut pixels).unwrap(),
                Event::Frame { unchanged, .. } if unchanged == repeat
            ));
            assert_eq!(pixels, value);
        }
        assert!(matches!(
            protocol::read_event(&mut reader, &mut pixels).unwrap(),
            Event::Paused
        ));
        let mut truncated = &b"FRAME 2 1\nABCDEFG"[..];
        assert!(protocol::read_event(&mut truncated, &mut pixels).is_err());
    }
}

#[test]
fn identical_picture_after_each_pause_restores_control() {
    use std::io::Write;

    let bridge = Bridge::new(true);
    bridge.state().unwrap().rate = 15;
    let (viewer, mut stream) = output();
    let (mut native, incoming) = UnixStream::pair().unwrap();
    let stopped = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| bridge.stream(BufReader::new(incoming), &viewer, &stopped));
        native.write_all(b"READY control\n").unwrap();
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        assert_eq!(line, "READY control\n");
        for pause in [None, Some(false), Some(true)] {
            if let Some(external) = pause {
                {
                    let mut state = bridge.state().unwrap();
                    state.pause(external).unwrap();
                    assert!(!state.command(Command::Text, true, Instant::now()).unwrap());
                }
                native.write_all(b"PAUSED\n").unwrap();
                if external {
                    line.clear();
                    stream.read_line(&mut line).unwrap();
                    assert_eq!(line, "PAUSED\n");
                }
            }
            native.write_all(b"FRAME 1 1\nABCD").unwrap();
            line.clear();
            stream.read_line(&mut line).unwrap();
            let size: usize = line.strip_prefix("JPEG 1 1 ").unwrap().trim().parse().unwrap();
            stream.read_exact(&mut vec![0; size]).unwrap();
        }
        drop(native);
        assert!(worker.join().unwrap().is_err());
    });
    assert!(
        bridge
            .state()
            .unwrap()
            .command(Command::Text, true, Instant::now())
            .unwrap()
    );
}

#[test]
fn commands_can_span_reads_but_never_exceed_the_line_limit() {
    let bridge = Bridge::new(false);
    bridge.state().unwrap().ready = true;
    let (native, mut adapter) = output();
    let mut line = Vec::new();
    let stopped = AtomicBool::new(false);
    let mut send = |bytes: &[u8]| bridge.input(bytes, &mut line, &native, &stopped);
    assert!(send(b"rate ").unwrap());
    assert!(send(b"30\nkey 65 1\n").unwrap());
    assert!(!send(b"stop\nrate 0\n").unwrap());
    assert!(send(&vec![b'a'; protocol::COMMAND_LIMIT + 1]).is_err());
    drop(native);
    let mut received = String::new();
    adapter.read_to_string(&mut received).unwrap();
    assert_eq!(received, "rate 30\n");
}
