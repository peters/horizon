use std::time::{Duration, Instant};

use egui::Key;
use horizon_core::repo_clone::flow::{
    HOME_CLONE_RECONNECT_DONE_NOTICE, HOME_CLONE_STILL_RUNNING_NOTICE, HomeRepoCloneAvailability,
};
use horizon_core::sync::{RepoCloneJobEvent, RepoSearchListing, RepoSearchRow, SyncRepoCloneDestinationState};

use super::super::clone_step_driver::RECONNECT_PROBE_AGAIN;
use super::super::home_clone::SECTION_GITHUB;
use super::super::local::DirPickerAction;
use super::home_clone::{
    FakeHomeCloner, SimpleHomeLister, enter_pasted_clone_step, key_press, new_home_picker, run_frame,
};

fn one_row(name: &str) -> RepoSearchListing {
    RepoSearchListing {
        rows: vec![RepoSearchRow {
            name_with_owner: name.to_owned(),
            description: String::new(),
            is_private: false,
            is_fork: false,
            local_path: None,
        }],
        truncated: false,
    }
}

#[test]
fn home_picker_github_section_searches_again_after_a_short_disconnect() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(one_row("acme/first")));
    cloner.push_search(Ok(one_row("acme/second")));
    let github_rows = |picker: &super::super::local::DirPicker| {
        picker
            .home_browse
            .as_ref()
            .and_then(|home| home.sections().iter().find(|s| s.label == Some(SECTION_GITHUB)))
            .map_or(0, |section| section.rows.len())
    };

    let t0 = Instant::now();
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(10),
        Vec::new(),
    );
    assert_eq!(cloner.search_calls.len(), 1);
    assert_eq!(github_rows(&picker), 1);

    // The connection drops: the rows go away.
    cloner.set_availability(HomeRepoCloneAvailability::Offline);
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(20),
        Vec::new(),
    );
    assert_eq!(github_rows(&picker), 0);

    // The connection comes back: the same text is searched again and its rows show.
    cloner.set_availability(HomeRepoCloneAvailability::Available);
    for step in 3..6 {
        let _ = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(step * 10),
            Vec::new(),
        );
    }
    assert_eq!(cloner.search_calls.len(), 2);
    assert_eq!(github_rows(&picker), 1);
}

#[test]
fn home_picker_reconnect_probes_again_while_the_clone_still_runs() {
    const DEST: &str = "/home/demo/github/billing-api";
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: Vec::new(),
        truncated: false,
    }));
    cloner.push_probe_ok(DEST, SyncRepoCloneDestinationState::Free);
    let ctrl = cloner.push_clone_mock(DEST);
    // After the reconnect the home still writes the folder, then the clone ends.
    cloner.push_probe_ok(DEST, SyncRepoCloneDestinationState::Occupied);
    cloner.push_probe_ok(DEST, SyncRepoCloneDestinationState::ExistingSameRepo);

    let t0 = Instant::now();
    enter_pasted_clone_step(&ctx, &mut picker, &mut lister, &mut cloner, t0);
    let mut frame = |picker: &mut _, cloner: &mut FakeHomeCloner, at: Duration, events| {
        run_frame(&ctx, picker, &mut lister, cloner, t0 + at, events)
    };
    let _ = frame(&mut picker, &mut cloner, Duration::from_millis(30), Vec::new());
    let _ = frame(
        &mut picker,
        &mut cloner,
        Duration::from_millis(40),
        vec![key_press(Key::Enter)],
    );
    ctrl.push(RepoCloneJobEvent::ConnectionLost);
    let _ = frame(&mut picker, &mut cloner, Duration::from_millis(50), Vec::new());

    ctrl.set_needs_probe(true);
    let _ = frame(&mut picker, &mut cloner, Duration::from_millis(60), Vec::new());
    let (_, texts) = frame(&mut picker, &mut cloner, Duration::from_millis(70), Vec::new());
    assert_eq!(cloner.probe_calls.len(), 2);
    assert!(texts.iter().any(|t| t == HOME_CLONE_STILL_RUNNING_NOTICE));
    assert!(
        !texts.iter().any(|t| t == "Open existing folder"),
        "a folder that the clone still writes must not be offered"
    );

    // Before the wait ends no probe goes out; after it the next probe finds the complete clone.
    let _ = frame(&mut picker, &mut cloner, Duration::from_millis(500), Vec::new());
    assert_eq!(cloner.probe_calls.len(), 2);
    let later = Duration::from_millis(70) + RECONNECT_PROBE_AGAIN;
    let _ = frame(&mut picker, &mut cloner, later, Vec::new());
    let (_, texts) = frame(&mut picker, &mut cloner, later + Duration::from_millis(10), Vec::new());
    assert_eq!(cloner.probe_calls.len(), 3);
    assert!(texts.iter().any(|t| t == HOME_CLONE_RECONNECT_DONE_NOTICE));

    let (action, _) = frame(
        &mut picker,
        &mut cloner,
        later + Duration::from_millis(20),
        vec![key_press(Key::Enter)],
    );
    assert!(matches!(
        action,
        DirPickerAction::RemoteCloneDone { workspace_id: None, folder: Some(path), .. }
            if path == std::path::Path::new(DEST)
    ));
}
