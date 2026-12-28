use super::*;
use std::ffi::OsString;
use std::fmt::Write;
use std::os::unix::net::{UnixDatagram, UnixStream};

const HEADER: &str = "horizon-managed-v1\ndesktop 1000\n";
const GRANTS: &str = "operator 2001 reader view 500\noperator 2002 support control 600\n";
const REQUEST: Request = Request {
    desktop: 1000,
    operator: 2001,
    control: false,
};

#[test]
fn separate_modes_accept_no_access_flags_or_usernames() {
    use crate::{Mode, parse};
    for (flag, mode) in [
        ("--managed-session", Mode::ManagedSession),
        ("--managed-relay", Mode::ManagedRelay),
    ] {
        assert_eq!(parse(&[OsString::from(flag)]), Some(mode));
        for other in [
            "--control",
            "--stdio",
            "--remember-control",
            "--forget-control",
            "--managed-relay",
            "--managed-session",
            "support",
        ] {
            assert_eq!(parse(&[flag.into(), other.into()]), None);
            assert_eq!(parse(&[other.into(), flag.into()]), None);
        }
    }
}

#[test]
fn socketpair_or_file_is_not_a_service_connection() {
    let (a, b) = UnixStream::pair().unwrap();
    let (datagram, _) = UnixDatagram::pair().unwrap();
    let file = std::fs::File::open("/dev/null").unwrap();
    assert!(Request::from_connection(&a, &a).is_err());
    assert!(Request::from_connection(&a, &b).is_err());
    assert!(Request::from_connection(&datagram, &datagram).is_err());
    assert!(Request::from_connection(&file, &file).is_err());
}

#[test]
fn policy_selects_exact_users_and_maximum_access() {
    let policy = format!("{HEADER}{GRANTS}");
    let test = |request| policy::authorize(policy.clone(), request, 499);
    assert_eq!(test(REQUEST).unwrap().label, "reader");
    assert!(
        test(Request {
            control: true,
            ..REQUEST
        })
        .is_err()
    );
    assert_eq!(
        test(Request {
            operator: 2002,
            control: true,
            ..REQUEST
        })
        .unwrap()
        .label,
        "support"
    );
    assert!(
        test(Request {
            operator: 2002,
            ..REQUEST
        })
        .is_ok()
    );
    assert!(
        test(Request {
            operator: 2003,
            ..REQUEST
        })
        .is_err()
    );
    assert!(
        test(Request {
            desktop: 1001,
            ..REQUEST
        })
        .is_err()
    );
    assert!(policy::authorize(policy, REQUEST, 500).is_err());
}

#[test]
fn any_change_or_expiry_invalidates_an_active_grant() {
    let policy = format!("{HEADER}{GRANTS}");
    let grant = policy::authorize(policy.clone(), REQUEST, 300).unwrap();
    assert!(grant.current(&policy, 499));
    for content in [
        "",
        HEADER,
        GRANTS,
        &policy.replace("2002", "2003"),
        &policy.replace("500", "501"),
    ] {
        assert!(!grant.current(content, 499));
    }
    assert!(!grant.current(&policy, 500));
    let now = Instant::now();
    let mut session = Session {
        request: REQUEST,
        grant,
        next_check: now + RECHECK,
        deadline: now,
    };
    assert!(session.check().is_err());
}

#[test]
fn malformed_or_ambiguous_policy_never_grants_partial_access() {
    let policy = format!("{HEADER}{GRANTS}");
    for bad in [
        policy.replace("v1", "v2"),
        policy.replace("1000", "0"),
        policy.replace("1000", "1000\ndesktop 1000"),
        policy.replace("2001", "0"),
        policy.replace("2002", "1000"),
        policy.replace("2002", "2001"),
        policy.replace("2002", "4294967295"),
        policy.replace("2002", "+2002"),
        policy.replace("support", "reader"),
        policy.replace("support", "-log"),
        policy.replace("support", "non ascii"),
        policy.replace("support", "å"),
        policy.replace("support", "too_long_an_operator_name_for_logging"),
        policy.replace("support", "control\0"),
        policy.replace("control", "sudo"),
        policy.replace("600", "600 extra"),
        policy.replace("600", "18446744073709551616"),
        policy.replace("600", "-1"),
        policy.replace("600", "0"),
        policy.replace("600", ""),
        format!("{policy}\n"),
        format!("{policy}#extra"),
    ] {
        assert!(policy::authorize(bad.clone(), REQUEST, 10).is_err(), "{bad:?}");
    }
    let mut many = String::from(HEADER);
    for id in 2001..=2064 {
        writeln!(many, "operator {id} op_{id} control 500").unwrap();
    }
    assert!(policy::authorize(many.clone(), REQUEST, 100).is_ok());
    many.push_str("operator 2065 extra view 500\n");
    assert!(policy::authorize(many, REQUEST, 100).is_err());
}

#[test]
fn managed_reply_requires_matching_native_access_and_identifies_the_protocol() {
    use std::io::{BufRead, BufReader};
    use std::sync::atomic::AtomicBool;

    for (control, mode) in [(false, "view"), (true, "control")] {
        let request = Request {
            control,
            operator: 2002,
            ..REQUEST
        };
        let grant = policy::authorize(format!("{HEADER}{GRANTS}"), request, 100).unwrap();
        let now = Instant::now();
        let session = Session {
            request,
            grant,
            next_check: now + RECHECK,
            deadline: now + RECHECK,
        };
        let bridge = crate::Bridge::for_access(&crate::Access::Managed(session));
        let stopped = AtomicBool::new(false);
        for native in ["view", "control"] {
            let (send, receive) = UnixStream::pair().unwrap();
            let writer = crate::pipe::Writer::new(send, Duration::from_secs(1)).unwrap();
            // The synthetic capture ends immediately after the handshake.
            let reply = format!("READY {native}\n");
            let _ = bridge.stream(reply.as_bytes(), &writer, &stopped);
            drop(writer);
            let mut line = String::new();
            BufReader::new(receive).read_line(&mut line).unwrap();
            if native == mode {
                assert_eq!(line, format!("READY managed-v1 {mode}\n"));
            } else {
                assert_eq!(line, "");
            }
        }
    }
}
