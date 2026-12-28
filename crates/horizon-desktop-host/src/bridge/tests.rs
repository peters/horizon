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
