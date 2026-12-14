use super::*;
use crate::mobile_build::tests::apk_project;
use crate::remote_browser_credential::FakeCredentialStore;

fn proposal() -> (tempfile::TempDir, Board, WorkspaceId, CredentialWorkbench, Desk) {
    let (dir, build) = apk_project();
    let mut board = Board::new();
    let id = board.create_workspace("weather");
    board.workspace_mut(id).expect("workspace").cwd = Some(dir.path().to_path_buf());
    let credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
    let check = Check {
        platform: Platform::Android,
        phone: Phone {
            name: "Demo 3".into(),
            version: "17".into(),
        },
        accessibility_id: "start".into(),
    };
    let mut entry = Entry::new(Owner::resolve(&board, id, &credentials).expect("owner"));
    entry.apply(Ok(Reply::Proposed(build, check)));
    (
        dir,
        board,
        id,
        credentials,
        Desk {
            entry: Some(entry),
            ..Default::default()
        },
    )
}

#[test]
fn mobile_test_async_inspection_uses_the_project_without_an_account() {
    let (_dir, board, id, credentials, mut desk) = proposal();
    let expected = desk.review().expect("proposal").status.build.clone();
    desk.entry = None;
    let command = Command::Inspect {
        platform: Platform::Android,
    };
    assert_eq!(desk.request(&board, id, &credentials, command).phase, Phase::Checking);
    for _ in 0..500 {
        if desk.poll(&board, &credentials) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = desk.request(&board, id, &credentials, Command::Status {});
    assert_eq!(result.phase, Phase::Inspected);
    assert_eq!(result.build, expected);
    assert!(!desk.working());
    assert!(desk.review().is_none());
}

#[test]
fn mobile_test_proposal_is_private_to_the_selected_project_and_cannot_approve_itself() {
    let (dir, mut board, id, credentials, mut desk) = proposal();
    let other = board.create_workspace("another");
    board.workspace_mut(other).expect("workspace").cwd = Some(dir.path().to_path_buf());
    let ticket = desk.review().expect("proposal").ticket.clone();
    let waiting = desk.request(&board, id, &credentials, Command::Status {});
    assert_eq!(waiting.phase, Phase::AwaitingApproval);
    assert!(!serde_json::to_string(&waiting).expect("report").contains(&ticket));
    assert!(serde_json::from_str::<Command>(r#"{"action":"allow"}"#).is_err());
    assert_eq!(
        desk.request(&board, other, &credentials, Command::Status {}),
        Status::new(Phase::Busy)
    );
    assert_eq!(
        desk.request(
            &board,
            id,
            &credentials,
            Command::Inspect {
                platform: Platform::Ios
            }
        )
        .phase,
        Phase::Busy
    );
    assert_eq!(
        desk.decide(&board, &credentials, "different", Decision::Allow),
        Err(Problem::Changed)
    );
    desk.decide(&board, &credentials, &ticket, Decision::Decline)
        .expect("decline");
    assert_eq!(
        desk.decide(&board, &credentials, &ticket, Decision::Allow),
        Err(Problem::Changed)
    );
    assert_eq!(
        desk.request(&board, id, &credentials, Command::Status {}).phase,
        Phase::Declined
    );
    assert!(!desk.working());
}

#[test]
fn mobile_test_expired_or_moved_project_cannot_run() {
    for changed in [true, false] {
        let (_dir, mut board, id, credentials, mut desk) = proposal();
        let ticket = desk.review().expect("proposal").ticket.clone();
        if changed {
            board.workspace_mut(id).expect("project").local_id.push('1');
        } else {
            desk.entry.as_mut().expect("entry").changed -= Duration::from_secs(301);
        }
        assert_eq!(
            desk.decide(&board, &credentials, &ticket, Decision::Allow),
            Err(Problem::Changed)
        );
        assert!(desk.review().is_none());
        assert!(!desk.working());
    }
}

#[test]
fn mobile_test_withdrawal_invalidates_a_pending_decision_and_stops_a_running_job() {
    use crate::remote_browser_credential::test_access::TestScope;
    let (_dir, board, _id, mut credentials, mut desk) = proposal();
    let ticket = desk.review().expect("proposal").ticket.clone();
    credentials.disconnect_tests(TestScope::Apps);
    assert_eq!(
        desk.decide(&board, &credentials, &ticket, Decision::Allow),
        Err(Problem::Changed)
    );
    assert!(desk.review().is_none());

    for released in [true, false] {
        let (_dir, board, _id, mut credentials, mut desk) = proposal();
        let canceled = Arc::new(AtomicBool::new(false));
        let (sender, answers) = mpsc::channel();
        let entry = desk.entry.as_mut().expect("proposal");
        entry.view.status.phase = Phase::Running;
        entry.task = Some(Task {
            canceled: canceled.clone(),
            answers,
        });
        credentials.disconnect_tests(TestScope::Apps);
        desk.poll(&board, &credentials);
        assert!(canceled.load(Ordering::Acquire));
        assert_eq!(desk.review().expect("stopping").status.phase, Phase::Stopping);
        if released {
            let result = ResultAndUpload {
                upload: None,
                evidence: Evidence {
                    outcome: Outcome::Canceled,
                    transfer: Transfer::Uploaded,
                    release: Release::Confirmed,
                    duration_seconds: Some(21),
                    problem: Some(Problem::Canceled),
                },
            };
            assert!(sender.send(Ok(Reply::Ran(result))).is_ok());
        }
        drop(sender);
        assert!(desk.poll(&board, &credentials));
        assert!(!desk.working());
        if released {
            assert!(desk.review().is_none());
        } else {
            assert!(desk.review().expect("uncertain").status.uncertain());
        }
    }
}

#[test]
fn mobile_test_lost_worker_keeps_a_release_warning_until_user_acknowledgment() {
    let (_dir, board, id, credentials, mut desk) = proposal();
    let entry = desk.entry.as_mut().expect("entry");
    entry.view.status.phase = Phase::Running;
    entry.apply(Err(Problem::Unknown));
    let view = desk.review().expect("warning").clone();
    assert_eq!(view.status.phase, Phase::Finished);
    assert!(view.status.uncertain());
    assert_eq!(
        desk.request(
            &board,
            id,
            &credentials,
            Command::Inspect {
                platform: Platform::Ios
            }
        )
        .phase,
        Phase::Busy
    );
    desk.decide(&board, &credentials, &view.ticket, Decision::Acknowledge)
        .expect("acknowledged");
    assert_eq!(
        desk.request(&board, id, &credentials, Command::Status {}).phase,
        Phase::Idle
    );
}
