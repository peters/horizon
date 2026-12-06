//! `horizon home restart`: argument parsing, the control socket operations
//! and the output texts.

use std::sync::Arc;
use std::time::Duration;

use horizon_core::restart_drain::{NoticeStore, RestartCause, RestartDrain, RestartNotice};

use super::super::HomeCommand;
use super::super::ipc::{ControlIpcError, ControlRequest, ControlResponse, ControlServer, send_control_request};
use super::super::restart::{RestartArgs, RestartView, format_requested, format_status};
use super::{parse_home, private_home, start_test_home_service};
use crate::app::headless::HeadlessStopHandle;

#[test]
fn restart_needs_exactly_one_of_drain_cancel_and_status() {
    assert_eq!(
        parse_home(&["restart", "--drain", "3m", "--reason", "update to main"]).map(|(command, _)| command),
        Ok(HomeCommand::Restart(RestartArgs::Drain {
            drain: Duration::from_secs(180),
            reason: Some("update to main".into()),
        }))
    );
    assert_eq!(
        parse_home(&["restart", "--reason", "-dash first", "--drain", "0s"]).map(|(command, _)| command),
        Ok(HomeCommand::Restart(RestartArgs::Drain {
            drain: Duration::ZERO,
            reason: Some("-dash first".into()),
        }))
    );
    assert_eq!(
        parse_home(&["restart", "--cancel"]).map(|(command, _)| command),
        Ok(HomeCommand::Restart(RestartArgs::Cancel))
    );
    assert_eq!(
        parse_home(&["restart", "--status"]).map(|(command, _)| command),
        Ok(HomeCommand::Restart(RestartArgs::Status))
    );
    for bad in [
        &["restart"][..],
        &["restart", "--drain"],
        &["restart", "--drain", "3"],
        &["restart", "--drain", "25h"],
        &["restart", "--drain", "3m", "--cancel"],
        &["restart", "--cancel", "--status"],
        &["restart", "--cancel", "--reason", "x"],
        &["restart", "--reason", "x"],
        &["restart", "--drain", "3m", "extra"],
        &["stop", "--drain", "3m"],
    ] {
        assert!(parse_home(bad).is_err(), "{bad:?}");
    }
    for alone in [
        &["restart", "--reason", "x"][..],
        &["restart", "--cancel", "--reason", "x"],
    ] {
        assert_eq!(
            parse_home(alone).map(|(command, _)| command),
            Err("--reason requires --drain".to_owned()),
            "{alone:?}"
        );
    }
    let long = "x".repeat(201);
    assert!(parse_home(&["restart", "--drain", "1m", "--reason", &long]).is_err());
}

#[test]
fn control_socket_starts_reports_and_cancels_a_drain() {
    let temp = tempfile::tempdir().expect("temp");
    let home = private_home(&temp);
    let service = start_test_home_service(&home);
    let stop = HeadlessStopHandle::new();
    let drain = RestartDrain::new();
    let mut server =
        ControlServer::bind(&home, Arc::clone(&service), stop.clone(), drain.clone()).expect("bind control socket");
    let notices = NoticeStore::new(home.root());

    let Ok(ControlResponse::Restart(idle)) = send_control_request(&home, &ControlRequest::RestartStatus) else {
        panic!("expected a restart status");
    };
    assert_eq!(idle.notice, None);
    assert!(!idle.restarting);
    assert!(matches!(
        send_control_request(&home, &ControlRequest::RestartCancel),
        Err(ControlIpcError::Remote(message)) if message == "no restart is pending"
    ));

    let Ok(ControlResponse::Restart(started)) = send_control_request(
        &home,
        &ControlRequest::RestartDrain {
            drain_ms: 180_000,
            reason: Some(" update\nto main ".into()),
        },
    ) else {
        panic!("expected the started drain");
    };
    let notice = started.notice.clone().expect("notice");
    assert_eq!(notice.reason.as_deref(), Some("update to main"));
    assert_eq!(notice.deadline_ms - notice.requested_at_ms, 180_000);
    assert_eq!(notices.read().expect("read notice"), Some(notice.clone()));
    assert!(drain.is_pending());

    let _ = drain.observe(notice.requested_at_ms, &["agent-a".to_owned(), "agent-b".to_owned()]);
    let Ok(ControlResponse::Restart(status)) = send_control_request(&home, &ControlRequest::RestartStatus) else {
        panic!("expected a restart status");
    };
    assert_eq!(status.notice, Some(notice.clone()));
    assert_eq!(status.working_agents, 2);

    assert!(matches!(
        send_control_request(
            &home,
            &ControlRequest::RestartDrain {
                drain_ms: 25 * 60 * 60 * 1000,
                reason: None,
            },
        ),
        Err(ControlIpcError::Remote(_))
    ));

    let Ok(ControlResponse::RestartCancelled(cancelled)) = send_control_request(&home, &ControlRequest::RestartCancel)
    else {
        panic!("expected the cancelled drain");
    };
    assert_eq!(cancelled, notice);
    assert_eq!(notices.read().expect("read cleared"), None);
    assert!(!drain.is_pending());

    let Ok(ControlResponse::Restart(again)) = send_control_request(
        &home,
        &ControlRequest::RestartDrain {
            drain_ms: 0,
            reason: None,
        },
    ) else {
        panic!("expected the second drain");
    };
    let second = again.notice.expect("second notice");
    assert_ne!(second.id, notice.id);
    assert_eq!(drain.observe(second.deadline_ms, &[]), Some(RestartCause::Drained));
    for request in [
        ControlRequest::RestartCancel,
        ControlRequest::RestartDrain {
            drain_ms: 1_000,
            reason: None,
        },
    ] {
        assert!(matches!(
            send_control_request(&home, &request),
            Err(ControlIpcError::Remote(message)) if message == "the home is restarting now"
        ));
    }
    let Ok(ControlResponse::Restart(restarting)) = send_control_request(&home, &ControlRequest::RestartStatus) else {
        panic!("expected a restart status");
    };
    assert!(restarting.restarting);
    assert!(
        !stop.is_stopped(),
        "the control socket never stops the loop for a drain"
    );

    server.shutdown();
}

#[test]
fn output_names_the_time_left_the_reason_and_the_working_agents() {
    let notice = RestartNotice {
        id: "notice-1".into(),
        requested_at_ms: 0,
        deadline_ms: 180_000,
        reason: Some("update".into()),
    };
    let view = |notice: Option<RestartNotice>, restarting: bool| RestartView {
        notice,
        working_agents: 2,
        restarting,
        now_ms: 30_000,
    };
    assert_eq!(
        format_requested(&view(Some(notice.clone()), false)),
        "Horizon home restarts in 3 min (update), or earlier when no agent panel works.\n\
         Agent panels that work now: 2.\n\
         Each agent gets the notice at its next tool call or prompt.\n\
         Cancel with: horizon home restart --cancel\n"
    );
    assert_eq!(
        format_status(&view(Some(notice.clone()), false)),
        "A restart is pending: Horizon home restarts in 3 min (update), or earlier when no agent panel works.\n\
         Agent panels that work now: 2.\n"
    );
    let due = RestartNotice {
        deadline_ms: 30_000,
        ..notice.clone()
    };
    assert_eq!(
        format_status(&view(Some(due), false)),
        "A restart is pending: Horizon home restarts now (update).\nAgent panels that work now: 2.\n",
        "no time left: no earlier restart to promise"
    );
    assert_eq!(format_status(&view(None, false)), "No restart is pending.\n");
    assert_eq!(format_status(&view(None, true)), "Horizon home restarts now.\n");
}
