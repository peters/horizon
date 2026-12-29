use std::io::Write;
use std::os::unix::net::UnixStream;

use super::*;

fn args(line: &str) -> Option<Mode> {
    parse(&line.split_whitespace().map(OsString::from).collect::<Vec<_>>())
}

#[test]
fn explicit_desktop_modes_only() {
    assert_eq!(args("--personal"), Some(Mode::Personal));
    assert_eq!(args("--personal-serve"), Some(Mode::PersonalServe));
    assert_eq!(args("--direct"), Some(Mode::Direct { control: false }));
    assert_eq!(args("--direct --control"), Some(Mode::Direct { control: true }));
    #[cfg(target_os = "linux")]
    assert_eq!(args("--managed-direct-session"), Some(Mode::ManagedDirect));
    #[cfg(target_os = "linux")]
    assert_eq!(args("--unattended-direct"), Some(Mode::Unattended));
    #[cfg(not(target_os = "linux"))]
    for flag in ["--managed-direct-session", "--unattended-direct"] {
        assert_eq!(args(flag), None);
    }
    for command in [
        "--personal --control",
        "--personal --personal-serve",
        "--personal-serve --control",
        "--personal-serve --managed-session",
        "--personal-serve --stdio",
        "--personal --listen",
        "--direct --stdio",
        "--direct --video",
        "--direct --listen",
        "--direct --control --control",
        "--managed-direct-session --control",
        "--managed-session --direct",
        "--unattended-direct --control",
        "--unattended-direct --direct",
        "--direct --unattended-direct",
        "--unattended",
    ] {
        assert_eq!(args(command), None);
    }
    assert_eq!(args("--stdio"), Some(Mode::Stdio { control: false }));
    assert_eq!(args("--stdio --control"), Some(Mode::Stdio { control: true }));
    assert_eq!(args("--help"), Some(Mode::Help));
    assert_eq!(args("-h"), Some(Mode::Help));
    for command in [
        "",
        "--control",
        "--stdio --stdio",
        "--stdio --control --control",
        "--stdio --other",
    ] {
        assert_eq!(args(command), None);
    }
}

#[test]
fn control_preferences_require_one_exact_flag() {
    for flag in ["--remember-control", "--forget-control"] {
        for extra in [
            "--control",
            "--stdio",
            "--stdio --control",
            "--remember-control",
            "--forget-control",
            "--help",
        ] {
            assert_eq!(args(&format!("{flag} {extra}")), None);
            assert_eq!(args(&format!("{extra} {flag}")), None);
        }
        assert_eq!(args(&format!("{flag}=yes")), None);
        assert_eq!(parse(&[OsString::from(format!("{flag} "))]), None);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(args(flag), None);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_preferences_dispatch_only_the_selected_setting() {
    use std::ffi::OsStr;

    for flag in ["--remember-control", "--forget-control"] {
        let Some(Mode::Preference(preference)) = args(flag) else {
            panic!("expected local preference mode");
        };
        let command = preference.command();
        assert_eq!(command.get_program(), OsStr::new("/usr/bin/python3"));
        let mut argv = command.get_args();
        for expected in ["-I", "-B", "-c"] {
            assert_eq!(argv.next(), Some(OsStr::new(expected)));
        }
        assert!(argv.next().is_some_and(|script| !script.is_empty()));
        assert_eq!(argv.next(), Some(OsStr::new(flag)));
        assert_eq!(argv.next(), None);
    }
}

#[test]
fn disconnected_or_preloaded_input_does_not_pass_preflight() {
    let (reader, mut peer) = UnixStream::pair().unwrap();
    let (writer, _receiver) = UnixStream::pair().unwrap();
    let status = || pipe::status(&reader, &writer, Duration::ZERO).unwrap();
    assert!(matches!(status(), Status::Idle));
    peer.write_all(b"rate 30\n").unwrap();
    assert!(matches!(status(), Status::Data));
    drop(peer);
    assert!(!matches!(status(), Status::Idle));
}

#[test]
fn stalled_or_cancelled_writes_are_bounded() {
    let (writer, _receiver) = UnixStream::pair().unwrap();
    let viewer = Writer::new(writer, Duration::from_millis(100)).unwrap();
    assert!(viewer.send(b"READY view\n", &AtomicBool::new(true)).is_err());
    assert!(viewer.send(&vec![0; 4 * 1024 * 1024], &AtomicBool::new(false)).is_err());
}

#[test]
fn commands_are_strict_and_bounded() {
    use protocol::{Command, parse};
    assert_eq!(parse(b"pointer 3839 2159 127").unwrap(), Command::Pointer(127));
    assert_eq!(parse(b"scroll 0 0 -32 32").unwrap(), Command::Scroll);
    assert_eq!(parse(b"key 65505 0").unwrap(), Command::Key(65505, false));
    assert_eq!(parse(b"text c3b80a73746f70").unwrap(), Command::Text);
    assert_eq!(parse(b"rate 60").unwrap(), Command::Rate(60));
    assert_eq!(
        parse(format!("text {}", "41".repeat(4096)).as_bytes()).unwrap(),
        Command::Text
    );
    for line in [
        "",
        "rate 61",
        "rate +1",
        "rate 000",
        "pointer 0 0 128",
        "pointer 3840 0 1",
        "scroll 1 1 0 -33",
        "key 0 0",
        "key 2147483648 1",
        "key 97 2",
        "text ",
        "text a",
        "text ff",
        "text 00",
        "text c28f",
        "stop\nrate 30",
        "stop ",
        &format!("text {}", "41".repeat(4097)),
    ] {
        assert!(parse(line.as_bytes()).is_err());
    }
}

#[test]
fn exact_consent_and_bounded_native_frames() {
    assert!(protocol::handshake(&mut &b"READY view\n"[..], true).is_err());
    assert!(protocol::handshake(&mut &b"READY control\n"[..], false).is_err());
    let mut pixels = Vec::new();
    for data in [
        "FRAME 0 1\n",
        "FRAME 1 1\na",
        "FRAME 3841 1\n",
        "FRAME 1 2161\n",
        "PAUSED",
        "FRAME 1 1 1\n",
        &"x".repeat(66),
    ] {
        assert!(protocol::read_event(&mut data.as_bytes(), &mut pixels).is_err());
    }
}
