use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::Key;
use horizon_core::repo_clone::flow::{
    CloneStep, HOME_CLONE_CANCELLING_NOTICE, HOME_CLONE_CONNECTION_LOST_NOTICE, HOME_CLONE_RECONNECT_DONE_NOTICE,
    HOME_TOO_OLD_CLONE_NOTICE,
};
use horizon_core::sync::{
    RepoCloneJobEvent, RepoCloneRefusalReason, RepoSearchListing, SyncRepoCloneDestinationState,
    SyncRepoCloneErrorKind, SyncRepoClonePhase,
};

use super::super::clone_step_driver::DEST_CHECK_DEBOUNCE;
use super::super::local::{DirPicker, DirPickerAction};
use super::home_clone::{
    FakeHomeCloner, SimpleHomeLister, enter_pasted_clone_step, key_press, new_home_picker, run_frame,
};

#[test]
fn home_picker_clone_step_probe_states_and_destination_edit() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok(
        "/home/demo/github/billing-api",
        SyncRepoCloneDestinationState::EmptyFolder,
    );
    cloner.push_probe_ok(
        "/home/demo/code/other",
        SyncRepoCloneDestinationState::ExistingOtherRepo,
    );
    cloner.push_probe_ok("/home/demo/code/occupied", SyncRepoCloneDestinationState::Occupied);
    cloner.push_probe_ok("/home/demo/code/bad", SyncRepoCloneDestinationState::InvalidPath);
    cloner.push_probe_ok("/home/demo/code/same", SyncRepoCloneDestinationState::ExistingSameRepo);

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);

    // Initial probe with empty destination fills `~/github/billing-api` and shows EmptyFolder text.
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    assert_eq!(cloner.probe_calls.len(), 1);
    assert_eq!(cloner.probe_calls[0].destination, None);
    assert!(texts.iter().any(|t| t == "Folder exists and is empty. Ready to clone."));

    // Edit destination with `~` -> debounced re-probe sends expanded home path.
    let edits = [
        (
            "~/code/other",
            "/home/demo/code/other",
            "Folder already holds another repository. Choose a different folder.",
        ),
        (
            "~/code/occupied",
            "/home/demo/code/occupied",
            "Folder already exists and is not empty. Choose a different folder.",
        ),
        ("~/code/bad", "/home/demo/code/bad", "Folder name is not valid."),
        (
            "~/code/same",
            "/home/demo/code/same",
            "This repository is already cloned here. Open the existing folder instead.",
        ),
    ];
    let mut now = t0 + Duration::from_millis(40);
    for (input, expanded, expected_text) in edits {
        picker
            .home_browse
            .as_mut()
            .unwrap()
            .clone_step_mut()
            .unwrap()
            .set_destination_input_for_test(input, now);
        now += DEST_CHECK_DEBOUNCE;
        let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
        now += Duration::from_millis(10);
        let (_, texts) = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
        assert_eq!(
            cloner.probe_calls.last().unwrap().destination.as_deref(),
            Some(expanded)
        );
        assert!(
            texts.iter().any(|t| t == expected_text),
            "expected {expected_text:?} in {texts:?}"
        );
    }

    // ExistingSameRepo offers "Open existing folder" and Enter opens workspace at that path.
    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        now + Duration::from_millis(10),
        vec![key_press(Key::Enter)],
    );
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected Selected(Some) for ExistingSameRepo");
    };
    assert_eq!(path, PathBuf::from("/home/demo/code/same"));
}

#[test]
fn home_picker_clone_step_keeps_the_typed_folder_and_refuses_an_empty_field() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
    // The home answers with another spelling of the typed folder.
    cloner.push_probe_ok("/home/demo/Code/app", SyncRepoCloneDestinationState::Occupied);

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
    let mut now = t0 + Duration::from_millis(30);
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
    assert_eq!(cloner.probe_calls.len(), 1);

    let mut edit = |picker: &mut DirPicker, cloner: &mut FakeHomeCloner, input: &str, now: &mut Instant| {
        picker
            .home_browse
            .as_mut()
            .unwrap()
            .clone_step_mut()
            .unwrap()
            .set_destination_input_for_test(input, *now);
        *now += DEST_CHECK_DEBOUNCE;
        let _ = run_frame(&ctx, picker, &mut lister, cloner, *now, Vec::new());
        *now += Duration::from_millis(10);
        run_frame(&ctx, picker, &mut lister, cloner, *now, Vec::new()).1
    };

    let texts = edit(&mut picker, &mut cloner, "~/code/app", &mut now);
    assert_eq!(cloner.probe_calls.len(), 2);
    assert!(
        texts
            .iter()
            .any(|t| t == "Folder already exists and is not empty. Choose a different folder."),
        "the reply must apply to the typed folder: {texts:?}"
    );

    // An emptied field names no folder: no probe, no suggestion, no clone.
    let texts = edit(&mut picker, &mut cloner, "", &mut now);
    assert_eq!(cloner.probe_calls.len(), 2);
    assert!(texts.iter().any(|t| t == "Folder name is not valid."), "{texts:?}");
    let step = picker.home_browse.as_ref().unwrap().clone_step().unwrap();
    assert_eq!(step.destination_input(), "");
    now += Duration::from_millis(10);
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        now,
        vec![key_press(Key::Enter)],
    );
    assert!(cloner.clone_calls.is_empty());
}

#[test]
fn home_picker_clone_step_resolves_a_typed_name_in_the_suggested_folder() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
    cloner.push_probe_ok("/home/demo/github/accesspad", SyncRepoCloneDestinationState::Free);
    cloner.push_probe_ok(
        "/home/demo/github/finter/accesspad",
        SyncRepoCloneDestinationState::Free,
    );

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
    let mut now = t0 + Duration::from_millis(30);
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
    assert_eq!(cloner.probe_calls.len(), 1, "the home suggests the first folder");

    for (typed, sent) in [
        ("accesspad", "/home/demo/github/accesspad"),
        ("finter/accesspad", "/home/demo/github/finter/accesspad"),
    ] {
        picker
            .home_browse
            .as_mut()
            .unwrap()
            .clone_step_mut()
            .unwrap()
            .set_destination_input_for_test(typed, now);
        now += DEST_CHECK_DEBOUNCE;
        let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
        now += Duration::from_millis(10);
        let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, now, Vec::new());
        assert_eq!(
            cloner.probe_calls.last().unwrap().destination.as_deref(),
            Some(sent),
            "typed {typed:?}"
        );
    }
}

#[test]
fn home_picker_clone_start_progress_and_done_with_and_without_workspace_id() {
    for ws_id in [Some("ws-42".to_owned()), None] {
        let ctx = egui::Context::default();
        let mut picker = new_home_picker();
        let mut lister = SimpleHomeLister::with_demo_home();
        let mut cloner = FakeHomeCloner::available();
        cloner.push_search(Ok(RepoSearchListing {
            rows: Vec::new(),
            truncated: false,
        }));
        cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
        let ctrl = cloner.push_clone_mock("/home/demo/github/billing-api");

        let t0 = Instant::now();
        enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
        let _ = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(30),
            Vec::new(),
        );

        // Enter starts the clone on the home.
        let (action, _) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(40),
            vec![key_press(Key::Enter)],
        );
        assert!(matches!(action, DirPickerAction::None));
        assert_eq!(cloner.clone_calls.len(), 1);
        assert_eq!(cloner.clone_calls[0].destination, "/home/demo/github/billing-api");

        // Progress with phase, percent, and stalled.
        ctrl.push(RepoCloneJobEvent::Progress {
            phase: Some(SyncRepoClonePhase::ReceivingObjects),
            percent: Some(55),
            stalled: false,
        });
        let (_, texts) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(50),
            Vec::new(),
        );
        assert!(texts.iter().any(|t| t == "Receiving objects 55%"));

        ctrl.push(RepoCloneJobEvent::Progress {
            phase: Some(SyncRepoClonePhase::ReceivingObjects),
            percent: Some(55),
            stalled: true,
        });
        let (_, texts) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(60),
            Vec::new(),
        );
        assert!(
            texts
                .iter()
                .any(|t| t == "Receiving objects 55% (waiting for remote...)")
        );

        // Done with or without workspace_id closes the picker.
        ctrl.push(RepoCloneJobEvent::Done {
            destination: "/home/demo/github/billing-api".to_owned(),
            workspace_id: ws_id.clone(),
        });
        let (action, _) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(70),
            Vec::new(),
        );
        assert!(matches!(
            action,
            DirPickerAction::RemoteCloneDone { node_id, workspace_id, folder: None }
                if node_id == "home-node" && workspace_id == ws_id
        ));
    }
}

fn assert_remote_failure_cases(cases: &[(RepoCloneJobEvent, &str)]) {
    for (event, expected) in cases {
        let ctx = egui::Context::default();
        let mut picker = new_home_picker();
        let mut lister = SimpleHomeLister::with_demo_home();
        let mut cloner = FakeHomeCloner::available();
        cloner.push_search(Ok(RepoSearchListing {
            rows: Vec::new(),
            truncated: false,
        }));
        cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
        let ctrl = cloner.push_clone_mock("/home/demo/github/billing-api");

        let t0 = Instant::now();
        enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
        let _ = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(30),
            Vec::new(),
        );
        let _ = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(40),
            vec![key_press(Key::Enter)],
        );

        ctrl.push(event.clone());
        let (action, texts) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(50),
            Vec::new(),
        );
        assert!(matches!(action, DirPickerAction::None));
        assert!(matches!(
            picker.home_browse.as_ref().unwrap().clone_step().unwrap().step(),
            CloneStep::Failed { .. }
        ));
        assert!(
            texts.iter().any(|t| t == expected),
            "expected {expected:?} in {texts:?}"
        );
    }
}

#[test]
fn home_picker_clone_failed_stays_open_with_exact_messages() {
    assert_remote_failure_cases(&[
        (
            RepoCloneJobEvent::Failed {
                error: SyncRepoCloneErrorKind::AuthRequired,
                detail: Some("secret token".to_owned()),
            },
            "Authentication failed on the home. Sign in with `gh auth login` on the home, or check its Git credentials and \
             SSH keys.",
        ),
        (
            RepoCloneJobEvent::Failed {
                error: SyncRepoCloneErrorKind::NotFound,
                detail: Some("ignored".to_owned()),
            },
            "Repository not found, or you do not have access to it.",
        ),
        (
            RepoCloneJobEvent::Failed {
                error: SyncRepoCloneErrorKind::DestinationExists,
                detail: None,
            },
            "Destination folder already exists. Choose a different folder.",
        ),
        (
            RepoCloneJobEvent::Failed {
                error: SyncRepoCloneErrorKind::Network,
                detail: None,
            },
            "The home could not reach the remote host. Check the network connection of the home.",
        ),
        (
            RepoCloneJobEvent::Failed {
                error: SyncRepoCloneErrorKind::Other,
                detail: Some("fatal: disk full\nextra".to_owned()),
            },
            "fatal: disk full extra",
        ),
    ]);
}

#[test]
fn home_picker_clone_refused_stays_open_with_exact_messages() {
    assert_remote_failure_cases(&[
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::Busy,
                destination_state: None,
            },
            "The home already runs a clone. Wait for it to finish and try again.",
        ),
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::Destination,
                destination_state: Some(SyncRepoCloneDestinationState::Occupied),
            },
            "Folder already exists and is not empty. Choose a different folder.",
        ),
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::RoleDenied,
                destination_state: None,
            },
            "This device can view and approve only.",
        ),
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::HomeTooOld,
                destination_state: None,
            },
            HOME_TOO_OLD_CLONE_NOTICE,
        ),
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::Unavailable,
                destination_state: None,
            },
            "The home cannot clone right now. Try again.",
        ),
        (
            RepoCloneJobEvent::Refused {
                refusal: RepoCloneRefusalReason::InvalidSource,
                destination_state: None,
            },
            "Repository address is not valid.",
        ),
    ]);
}

#[test]
fn home_picker_cancel_waits_for_cancelled_event_and_closing_picker_does_not_cancel() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
    let ctrl = cloner.push_clone_mock("/home/demo/github/billing-api");

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(40),
        vec![key_press(Key::Enter)],
    );

    // Esc requests cancel on the home and stays in Cloning until Cancelled arrives.
    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(50),
        vec![key_press(Key::Escape)],
    );
    assert!(matches!(action, DirPickerAction::None));
    assert!(ctrl.was_cancelled());
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(60),
        Vec::new(),
    );
    assert!(texts.iter().any(|t| t == HOME_CLONE_CANCELLING_NOTICE));
    assert!(picker.home_browse.as_ref().unwrap().clone_step().is_some());

    // Cancelled arrives -> returns to the list.
    ctrl.push(RepoCloneJobEvent::Cancelled);
    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(70),
        Vec::new(),
    );
    assert!(matches!(action, DirPickerAction::None));
    assert!(picker.home_browse.as_ref().unwrap().clone_step().is_none());

    // Dropping the picker while a remote clone runs must NOT cancel the remote clone.
    let mut picker2 = new_home_picker();
    let mut cloner2 = FakeHomeCloner::available();
    cloner2.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner2.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
    let ctrl2 = cloner2.push_clone_mock("/home/demo/github/billing-api");
    enter_pasted_clone_step(&ctx, &mut picker2, &mut lister, &mut cloner2, t0);
    let _ = run_frame(
        &ctx,
        &mut picker2,
        &mut lister,
        &mut cloner2,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    let _ = run_frame(
        &ctx,
        &mut picker2,
        &mut lister,
        &mut cloner2,
        t0 + Duration::from_millis(40),
        vec![key_press(Key::Enter)],
    );
    drop(picker2);
    assert!(
        !ctrl2.was_cancelled(),
        "closing the picker must never cancel a home clone"
    );
}

#[test]
fn home_picker_connection_lost_and_reconnect_needs_probe_offers_open_existing() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);
    let ctrl = cloner.push_clone_mock("/home/demo/github/billing-api");
    // Reconnect probe reply: ExistingSameRepo -> clone finished at the home!
    cloner.push_probe_ok(
        "/home/demo/github/billing-api",
        SyncRepoCloneDestinationState::ExistingSameRepo,
    );

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(40),
        vec![key_press(Key::Enter)],
    );

    // ConnectionLost shows notice and stays open.
    ctrl.push(RepoCloneJobEvent::ConnectionLost);
    let (action, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(50),
        Vec::new(),
    );
    assert!(matches!(action, DirPickerAction::None));
    assert!(texts.iter().any(|t| t == HOME_CLONE_CONNECTION_LOST_NOTICE));

    // Reconnect sets needs_probe() -> probes destination -> ExistingSameRepo offers "Open existing folder".
    ctrl.set_needs_probe(true);
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(60),
        Vec::new(),
    );
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(70),
        Vec::new(),
    );
    assert_eq!(cloner.probe_calls.len(), 2);
    assert!(texts.iter().any(|t| t == HOME_CLONE_RECONNECT_DONE_NOTICE));
    assert!(texts.iter().any(|t| t == "Open existing folder"));

    // Enter opens the existing folder on the home.
    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(80),
        vec![key_press(Key::Enter)],
    );
    // The home made the workspace of this clone: the action carries the folder, so the app selects it.
    let DirPickerAction::RemoteCloneDone {
        node_id,
        workspace_id: None,
        folder: Some(path),
    } = action
    else {
        panic!("expected RemoteCloneDone with a folder after reconnect ExistingSameRepo");
    };
    assert_eq!(node_id, "home-node");
    assert_eq!(path, PathBuf::from("/home/demo/github/billing-api"));
}
