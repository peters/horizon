use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use super::*;

fn ids(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("agent-{index}")).collect()
}

#[test]
fn drain_needs_a_unit_and_stays_within_a_day() {
    assert_eq!(parse_drain("90s"), Ok(Duration::from_secs(90)));
    assert_eq!(parse_drain(" 3m "), Ok(Duration::from_mins(3)));
    assert_eq!(parse_drain("1h30m"), Ok(Duration::from_mins(90)));
    assert_eq!(parse_drain("0s"), Ok(Duration::ZERO));
    assert_eq!(parse_drain("24h"), Ok(MAX_DRAIN));
    for invalid in ["", "3", "m", "3d", "-3m", "3 m", "1.5m", "3m2"] {
        assert_eq!(parse_drain(invalid), Err(DrainError::InvalidDuration), "{invalid:?}");
    }
    assert_eq!(parse_drain("24h1s"), Err(DrainError::DrainTooLong));
    assert_eq!(parse_drain("99999999999999999999h"), Err(DrainError::InvalidDuration));
    assert_eq!(parse_drain("9999999999999999h"), Err(DrainError::DrainTooLong));
}

#[test]
fn reason_is_one_bounded_line() {
    assert_eq!(
        clean_reason("  update\n\tto main\u{1b}[31m "),
        Ok(Some("update to main [31m".into()))
    );
    assert_eq!(clean_reason(" \n "), Ok(None));
    assert_eq!(
        clean_reason(&"x".repeat(MAX_REASON_CHARS)).map(|r| r.map(|r| r.len())),
        Ok(Some(200))
    );
    assert_eq!(
        clean_reason(&"x".repeat(MAX_REASON_CHARS + 1)),
        Err(DrainError::ReasonTooLong)
    );
}

#[test]
fn agent_message_rounds_the_time_up_and_names_the_reason() {
    let notice = RestartNotice::new(1_000, Duration::from_mins(3), Some("update")).expect("notice");
    assert_eq!(
        notice.agent_message(1_000),
        "Horizon restarts in 3 min (update). Finish the current step, commit and push, do not start long jobs."
    );
    assert!(
        notice
            .agent_message(1_000 + 120_000)
            .starts_with("Horizon restarts in 1 min (update).")
    );
    assert!(
        notice
            .agent_message(1_000 + 179_500)
            .starts_with("Horizon restarts in 1 s (update).")
    );
    assert!(
        notice
            .agent_message(1_000 + 500_000)
            .starts_with("Horizon restarts now (update).")
    );
    let plain = RestartNotice::new(0, Duration::from_secs(61), None).expect("notice");
    assert!(plain.agent_message(0).starts_with("Horizon restarts in 2 min. Finish"));
    assert_eq!(
        RestartNotice::new(0, MAX_DRAIN + Duration::from_secs(1), None),
        Err(DrainError::DrainTooLong)
    );
}

#[test]
fn notice_shape_is_checked() {
    let notice = RestartNotice::new(10, Duration::from_mins(1), Some("x")).expect("notice");
    assert!(notice.is_valid());
    for broken in [
        RestartNotice {
            id: "../x".into(),
            ..notice.clone()
        },
        RestartNotice {
            deadline_ms: 9,
            ..notice.clone()
        },
        RestartNotice {
            deadline_ms: 10 + max_drain_ms() + 1,
            ..notice.clone()
        },
        RestartNotice {
            reason: Some("two\nlines".into()),
            ..notice.clone()
        },
        RestartNotice {
            reason: Some(String::new()),
            ..notice
        },
    ] {
        assert!(!broken.is_valid(), "{broken:?}");
    }
}

#[test]
fn drain_restarts_after_the_settle_time_or_at_the_deadline() {
    let drain = RestartDrain::new();
    assert_eq!(drain.observe(0, &[]), None, "no drain is pending");
    assert_eq!(drain.cancel(), Err(DrainError::NothingPending));

    let notice = RestartNotice::new(1_000, Duration::from_mins(1), None).expect("notice");
    drain.begin(notice.clone()).expect("begin");
    assert!(drain.is_pending());
    assert_eq!(drain.observe(1_000, &ids(2)), None);
    assert_eq!(drain.observe(2_000, &[]), None, "idle starts the settle time");
    assert_eq!(drain.observe(3_000, &ids(1)), None, "work resets the settle time");
    assert_eq!(drain.observe(4_000, &[]), None);
    assert_eq!(drain.status().working_agents, 0);
    assert_eq!(drain.observe(8_999, &[]), None);
    assert_eq!(drain.observe(9_000, &[]), Some(RestartCause::Drained));
    assert_eq!(drain.workers(), ids(2), "each panel that worked during the drain");
    assert_eq!(drain.observe(9_100, &[]), None, "the cause comes one time");
    assert_eq!(drain.restart_cause(), Some(RestartCause::Drained));
    assert!(drain.status().restarting);
    assert!(!drain.is_pending());
    assert_eq!(drain.cancel(), Err(DrainError::Restarting));
    assert_eq!(drain.begin(notice), Err(DrainError::Restarting));
    assert_eq!(drain.check_can_begin(), Err(DrainError::Restarting));

    let drain = RestartDrain::new();
    drain
        .begin(RestartNotice::new(0, Duration::from_secs(10), Some("busy")).expect("notice"))
        .expect("begin");
    assert_eq!(drain.observe(9_999, &ids(3)), None);
    assert_eq!(drain.observe(10_000, &ids(3)), Some(RestartCause::DeadlinePassed));

    let drain = RestartDrain::new();
    drain
        .begin(RestartNotice::new(0, Duration::ZERO, None).expect("notice"))
        .expect("begin");
    assert_eq!(
        drain.observe(0, &[]),
        Some(RestartCause::Drained),
        "a zero drain restarts at once"
    );
}

#[test]
fn cancel_and_replace_reset_the_drain() {
    let drain = RestartDrain::new();
    let first = RestartNotice::new(0, Duration::from_mins(1), Some("one")).expect("notice");
    drain.begin(first.clone()).expect("begin");
    assert_eq!(drain.observe(0, &[]), None);
    let second = RestartNotice::new(1_000, Duration::from_mins(1), Some("two")).expect("notice");
    let _ = drain.observe(500, &["early".to_owned()]);
    drain.begin(second.clone()).expect("replace");
    assert!(drain.workers().is_empty(), "a new notice forgets the earlier workers");
    assert_eq!(drain.observe(5_500, &[]), None, "a new notice starts a new settle time");
    assert_eq!(drain.status().notice, Some(second.clone()));
    assert_eq!(drain.cancel(), Ok(second));
    assert_eq!(drain.status(), DrainStatus::default());
    assert_ne!(first.id, drain.status().notice.map_or_else(String::new, |n| n.id));
}

#[test]
fn store_round_trips_a_private_notice_and_delivers_once_per_session() {
    let temp = tempfile::tempdir().expect("temp");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let store = NoticeStore::new(temp.path());
    assert_eq!(store.read().expect("read missing"), None);
    store.clear().expect("clear missing");

    let notice = RestartNotice::new(5, Duration::from_secs(90), Some("update")).expect("notice");
    store.write(&notice).expect("write");
    let path = temp.path().join("restart-drain/notice.json");
    let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(store.read().expect("read"), Some(notice.clone()));

    assert!(store.claim_delivery(&notice.id, "session-a").expect("first"));
    assert!(!store.claim_delivery(&notice.id, "session-a").expect("second"));
    assert!(store.claim_delivery(&notice.id, "session-b").expect("other session"));
    assert!(store.claim_delivery(&notice.id, "").is_err());

    let replacement = RestartNotice::new(6, Duration::from_secs(90), None).expect("notice");
    store.write(&replacement).expect("replace");
    assert!(
        store.claim_delivery(&replacement.id, "session-a").expect("new notice"),
        "a new notice reaches the session again"
    );

    store.clear().expect("clear");
    assert_eq!(store.read().expect("read cleared"), None);
    let left: Vec<_> = std::fs::read_dir(temp.path().join("restart-drain"))
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn store_refuses_unsafe_or_broken_notices() {
    let temp = tempfile::tempdir().expect("temp");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let store = NoticeStore::new(temp.path());
    let notice = RestartNotice::new(5, Duration::from_secs(90), None).expect("notice");
    store.write(&notice).expect("write");
    let path = temp.path().join("restart-drain/notice.json");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    assert!(store.read().is_err(), "a readable notice is refused");

    std::fs::remove_file(&path).expect("remove");
    let target = temp.path().join("elsewhere.json");
    std::fs::write(&target, serde_json::to_vec(&notice).expect("json")).expect("target");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    std::os::unix::fs::symlink(&target, &path).expect("symlink");
    assert!(store.read().is_err(), "a symbolic link is refused");

    std::fs::remove_file(&path).expect("remove link");
    store.write(&notice).expect("write");
    std::fs::write(&path, b"{\"id\":\"x\"}").expect("broken");
    assert!(store.read().is_err(), "a broken notice is refused");

    std::fs::set_permissions(
        temp.path().join("restart-drain"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod dir");
    assert!(store.read().is_err(), "an open folder is refused");
}

#[test]
fn drain_keeps_only_valid_bounded_worker_ids() {
    let drain = RestartDrain::new();
    drain
        .begin(RestartNotice::new(0, Duration::from_mins(1), None).expect("notice"))
        .expect("begin");
    let _ = drain.observe(0, &["../escape".to_owned(), String::new(), "ok_1".to_owned()]);
    assert_eq!(drain.workers(), vec!["ok_1".to_owned()]);
    let _ = drain.observe(1, &ids(MAX_WAKE_PANELS + 10));
    assert_eq!(drain.workers().len(), MAX_WAKE_PANELS);
}

#[test]
fn deadline_records_the_agents_that_still_work() {
    let drain = RestartDrain::new();
    drain
        .begin(RestartNotice::new(0, Duration::from_mins(1), None).expect("notice"))
        .expect("begin");
    let _ = drain.observe(1_000, &["short".to_owned(), "long".to_owned()]);
    let _ = drain.observe(2_000, &["long".to_owned()]);
    assert!(drain.still_working().is_empty(), "nothing is recorded before the end");
    assert_eq!(
        drain.observe(60_000, &["long".to_owned(), "../escape".to_owned()]),
        Some(RestartCause::DeadlinePassed)
    );
    assert_eq!(drain.workers(), vec!["long".to_owned(), "short".to_owned()]);
    assert_eq!(drain.still_working(), vec!["long".to_owned()]);

    let drained = RestartDrain::new();
    drained
        .begin(RestartNotice::new(0, Duration::from_mins(1), None).expect("notice"))
        .expect("begin");
    let _ = drained.observe(1_000, &["short".to_owned()]);
    let _ = drained.observe(2_000, &[]);
    assert_eq!(drained.observe(8_000, &[]), Some(RestartCause::Drained));
    assert!(drained.still_working().is_empty());
}

#[test]
fn wake_list_is_taken_once_and_checked() {
    let temp = tempfile::tempdir().expect("temp");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let store = NoticeStore::new(temp.path());
    assert_eq!(store.take_wake().expect("missing"), None);

    let wake = WakeList {
        restarted_at_ms: 1_000,
        panels: vec!["agent-1".into(), "agent_2".into()],
        still_working: vec!["agent_2".into()],
    };
    store.write_wake(&wake).expect("write");
    store.clear().expect("clear keeps the wake list");
    assert_eq!(store.take_wake().expect("take"), Some(wake.clone()));
    assert_eq!(store.take_wake().expect("second take"), None, "one start uses the list");

    assert!(wake.is_fresh(1_000));
    assert!(wake.is_fresh(1_000 + 30 * 60 * 1000));
    assert!(
        !wake.is_fresh(1_000 + 30 * 60 * 1000 + 1),
        "a slow restart wakes nobody"
    );
    assert!(!wake.is_fresh(999), "a list from the future is not used");

    let broken = WakeList {
        restarted_at_ms: 1,
        panels: vec!["a/b".into()],
        still_working: Vec::new(),
    };
    store.write_wake(&broken).expect("write broken");
    assert!(store.take_wake().is_err());
    assert_eq!(
        store.take_wake().expect("removed"),
        None,
        "a broken list is removed too"
    );
    assert!(
        !WakeList {
            restarted_at_ms: 1,
            panels: ids(MAX_WAKE_PANELS + 1),
            still_working: Vec::new(),
        }
        .is_valid()
    );
    assert!(
        !WakeList {
            restarted_at_ms: 1,
            panels: vec!["a".into()],
            still_working: vec!["b".into()],
        }
        .is_valid(),
        "a panel that still works is one of the panels"
    );
    let earlier: WakeList =
        serde_json::from_str(r#"{"restarted_at_ms":1,"panels":["a"]}"#).expect("a list of an earlier build");
    assert!(earlier.still_working.is_empty());
}
