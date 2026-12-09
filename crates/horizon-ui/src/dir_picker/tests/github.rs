use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

use egui::{Event, Key, Modifiers, RawInput};
use horizon_core::dir_search::{Checkout, RemoteName};
use horizon_core::recent_folders::FolderCandidate;
use horizon_core::repo_clone::flow::{CloneStep, CloneStepEvent};
use horizon_core::repo_clone::{
    CloneError, CloneEvent, ClonePhase, CloneProgress, DestinationState, GhError, GhListResult, GhRepo, GhStatus,
    parse_clone_source,
};

use super::super::clone_step::CloneStepController;
use super::super::github::{GitHubCacheSnapshot, GitHubRepoCache};
use super::super::local::{DirPicker, DirPickerAction, DirPickerPurpose};
use crate::test_egui::DiscardTextures;

fn run_frame(ctx: &egui::Context, picker: &mut DirPicker, events: Vec<Event>) -> (DirPickerAction, Vec<String>) {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
        events,
        ..RawInput::default()
    };
    let mut action = DirPickerAction::None;
    let output = ctx
        .run_ui(input, |ui| {
            action = picker.show(ui.ctx());
        })
        .discard_textures();
    (action, collect_texts(&output.shapes))
}

fn settle_texts(ctx: &egui::Context, picker: &mut DirPicker) -> Vec<String> {
    let _ = run_frame(ctx, picker, Vec::new());
    run_frame(ctx, picker, Vec::new()).1
}

fn key_press(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn visit(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::epaint::Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn sample_repo(owner_repo: &str, description: Option<&str>, is_private: bool, archived: bool, fork: bool) -> GhRepo {
    let source = parse_clone_source(&format!("https://github.com/{owner_repo}.git")).expect("valid sample source");
    GhRepo {
        source,
        description: description.map(str::to_owned),
        is_private,
        pushed_at: Some("2026-04-01T10:00:00Z".to_owned()),
        updated_at: None,
        size_kb: Some(128),
        archived,
        fork,
    }
}

fn sample_checkout(path: &str, name: &str, owner: &str, repo: &str) -> Checkout {
    Checkout {
        path: PathBuf::from(path),
        name: name.to_owned(),
        remote: Some(RemoteName {
            host: "github.com".to_owned(),
            owner: owner.to_owned(),
            repo: repo.to_owned(),
        }),
        branch: Some("main".to_owned()),
    }
}

fn picker_with_github(
    checkouts: Vec<Checkout>,
    folders: Vec<FolderCandidate>,
    status: Option<GhStatus>,
    list_result: Option<GhListResult>,
    suggested_root: PathBuf,
) -> DirPicker {
    let (_tx, rx) = mpsc::channel();
    let mut picker = DirPicker::new_workspace(
        DirPickerPurpose::WorkspaceFolder,
        rx,
        Vec::new(),
        checkouts,
        None,
        GitHubCacheSnapshot::default(),
        None,
    );
    picker.recents_rx = None;
    picker.candidate_rx = None;
    picker.recents_loaded = true;
    picker.initial_results_loaded = true;
    picker.folder_candidates = folders;
    picker.suppress_clone_effects_for_test = true;
    picker.github.inject_for_test(status, list_result, suggested_root);
    picker.rebuild_sections();
    picker
}

#[test]
fn github_rows_appear_for_name_query_and_not_for_empty_field() {
    let repos = vec![
        sample_repo(
            "acme/billing-api",
            Some("Invoice processing service"),
            true,
            false,
            false,
        ),
        sample_repo("acme/parking-web", Some("Parking frontend"), false, true, true),
    ];
    let mut picker = picker_with_github(
        Vec::new(),
        vec![FolderCandidate {
            path: PathBuf::from("/tmp/billing-notes"),
            is_project: false,
        }],
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );

    let ctx = egui::Context::default();
    let (_, empty_texts) = run_frame(&ctx, &mut picker, Vec::new());
    assert!(
        !empty_texts.iter().any(|text| text == "GITHUB"),
        "GITHUB section must be absent on an empty field: {empty_texts:?}"
    );

    picker.set_query_for_test("billing");
    let (_, query_texts) = run_frame(&ctx, &mut picker, Vec::new());
    let folders_idx = query_texts
        .iter()
        .position(|text| text == "FOLDERS")
        .expect("FOLDERS header");
    let github_idx = query_texts
        .iter()
        .position(|text| text == "GITHUB")
        .expect("GITHUB header");
    assert!(
        github_idx > folders_idx,
        "GITHUB section must appear after FOLDERS: {query_texts:?}"
    );
    assert!(query_texts.iter().any(|text| text == "acme/billing-api"));
    assert!(query_texts.iter().any(|text| text == "Invoice processing service"));
    assert!(query_texts.iter().any(|text| text == "private"));
}

#[test]
fn github_omits_repositories_that_have_a_local_checkout() {
    let repos = vec![
        sample_repo("acme/parking-web", Some("Parking frontend"), false, false, false),
        sample_repo("acme/parking-mobile", Some("Mobile client"), false, false, false),
    ];
    let checkouts = vec![sample_checkout("/tmp/code/pw-site", "pw-site", "acme", "parking-web")];
    let mut picker = picker_with_github(
        checkouts,
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("parking");

    let ctx = egui::Context::default();
    let texts = settle_texts(&ctx, &mut picker);
    assert!(texts.iter().any(|text| text == "ON THIS COMPUTER"));
    assert!(texts.iter().any(|text| text == "GITHUB"));
    assert!(texts.iter().any(|text| text == "acme/parking-mobile"));
    assert!(
        !texts.iter().any(|text| text == "acme/parking-web"),
        "locally checked-out repo must be omitted from GITHUB: {texts:?}"
    );
}

#[test]
fn github_section_renders_each_status_line() {
    let cases = [
        (
            Some(GhStatus::NotInstalled),
            None,
            "Install GitHub CLI (gh) to list your repositories, or paste a Git URL.",
        ),
        (
            Some(GhStatus::NotSignedIn),
            None,
            "Sign in with `gh auth login` to list your repositories, or paste a Git URL.",
        ),
        (Some(GhStatus::Ready), None, "Loading GitHub repositories..."),
        (
            Some(GhStatus::Ready),
            Some(Err(GhError::TimedOut)),
            "Could not load GitHub repositories: request timed out",
        ),
    ];

    for (status, list_result, expected_line) in cases {
        let mut picker = picker_with_github(
            Vec::new(),
            Vec::new(),
            status,
            list_result,
            PathBuf::from("/tmp/github"),
        );
        picker.set_query_for_test("billing");

        let ctx = egui::Context::default();
        let texts = settle_texts(&ctx, &mut picker);
        assert!(texts.iter().any(|text| text == "GITHUB"));
        assert!(
            texts.iter().any(|text| text == expected_line),
            "expected status line {expected_line:?} in {texts:?}"
        );
    }
}

#[test]
fn pasted_url_row_works_when_gh_is_not_installed() {
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::NotInstalled),
        None,
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("https://github.com/acme/billing-api");

    let ctx = egui::Context::default();
    let texts = settle_texts(&ctx, &mut picker);
    assert!(
        texts.iter().any(|text| text == "Clone acme/billing-api"),
        "pasted URL row must show even when gh is not installed: {texts:?}"
    );

    let (action, confirm_texts) = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(matches!(action, DirPickerAction::None));
    assert!(picker.clone_step.is_some());
    let (_, next_texts) = run_frame(&ctx, &mut picker, Vec::new());
    let combined: Vec<&str> = confirm_texts
        .iter()
        .chain(next_texts.iter())
        .map(String::as_str)
        .collect();
    assert!(
        combined.contains(&"Clone acme/billing-api"),
        "expected confirm title after Enter on pasted row: {combined:?}"
    );
}

#[test]
fn enter_on_github_row_shows_confirm_with_default_destination() {
    let repos = vec![sample_repo(
        "acme/billing-api",
        Some("Billing service"),
        false,
        false,
        false,
    )];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let (action, _) = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(matches!(action, DirPickerAction::None));

    let controller = picker.clone_step.as_ref().expect("entered clone step");
    assert_eq!(
        controller.step(),
        &CloneStep::Confirm {
            source: parse_clone_source("https://github.com/acme/billing-api.git").expect("source"),
            destination: PathBuf::from("/tmp/github/billing-api"),
            destination_state: horizon_core::repo_clone::flow::DestinationCheckState::Checking,
        }
    );

    let (_, texts) = run_frame(&ctx, &mut picker, Vec::new());
    assert!(texts.iter().any(|text| text == "Clone acme/billing-api"));
    assert!(texts.iter().any(|text| text == "/tmp/github/billing-api"));
}

#[test]
fn a_typed_folder_name_is_a_folder_in_the_suggested_clone_folder() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");
    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);

    let home = horizon_core::dir_search::expand_tilde("~");
    for (typed, expected) in [
        ("accesspad", PathBuf::from("/tmp/github/accesspad")),
        ("team/accesspad", PathBuf::from("/tmp/github/team/accesspad")),
        ("~/work/accesspad", home.join("work/accesspad")),
        ("/srv/accesspad", PathBuf::from("/srv/accesspad")),
    ] {
        let controller = picker.clone_step.as_mut().expect("in confirm");
        controller.set_destination_input_for_test(typed, Instant::now());
        let CloneStep::Confirm { destination, .. } = controller.step() else {
            panic!("expected Confirm after editing {typed:?}");
        };
        assert_eq!(destination, &expected, "typed {typed:?}");
    }
}

#[test]
fn blocked_destination_disables_confirm_and_shows_reason() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);

    let controller = picker.clone_step.as_mut().expect("in confirm");
    controller.push_event_for_test(CloneStepEvent::DestinationChecked {
        path: PathBuf::from("/tmp/github/billing-api"),
        result: Ok(DestinationState::Occupied),
    });

    let (_, texts) = run_frame(&ctx, &mut picker, Vec::new());
    assert!(
        texts
            .iter()
            .any(|text| text == "Folder already exists and is not empty. Choose a different folder."),
        "expected occupied reason in {texts:?}"
    );

    // Pressing Enter while blocked must stay in Confirm and not start cloning.
    let (action, _) = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(matches!(action, DirPickerAction::None));
    assert!(matches!(
        picker.clone_step.as_ref().map(CloneStepController::step),
        Some(CloneStep::Confirm { .. })
    ));
}

#[test]
fn clone_progress_to_done_returns_destination_as_picked_folder() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);

    let dest = PathBuf::from("/tmp/github/billing-api");
    picker
        .clone_step
        .as_mut()
        .expect("in confirm")
        .push_event_for_test(CloneStepEvent::DestinationChecked {
            path: dest.clone(),
            result: Ok(DestinationState::Free),
        });

    let (action, _) = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(matches!(action, DirPickerAction::None));
    assert!(matches!(
        picker.clone_step.as_ref().map(CloneStepController::step),
        Some(CloneStep::Cloning { .. })
    ));

    picker
        .clone_step
        .as_mut()
        .expect("cloning")
        .push_event_for_test(CloneStepEvent::Clone(CloneEvent::Progress(CloneProgress {
            phase: ClonePhase::ReceivingObjects,
            percent: Some(42),
        })));
    let (_, progress_texts) = run_frame(&ctx, &mut picker, Vec::new());
    assert!(progress_texts.iter().any(|text| text == "Receiving objects 42%"));

    picker
        .clone_step
        .as_mut()
        .expect("cloning")
        .push_event_for_test(CloneStepEvent::Clone(CloneEvent::Done(dest.clone())));
    let (action, _) = run_frame(&ctx, &mut picker, Vec::new());
    let DirPickerAction::Selected(Some(selected_path), _) = action else {
        panic!("expected Done clone to return destination as picked folder");
    };
    assert_eq!(selected_path, dest);
    assert_eq!(picker.take_github_updates().completed_clone_destination, Some(dest));
}

#[test]
fn failed_state_shows_error_line_and_retry_only_when_allowed() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let dest = PathBuf::from("/tmp/github/billing-api");
    let ctx = egui::Context::default();

    // Retryable failure (Network): Retry button is shown.
    let mut retryable_picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos.clone())),
        PathBuf::from("/tmp/github"),
    );
    retryable_picker.set_query_for_test("billing");
    let _ = run_frame(&ctx, &mut retryable_picker, Vec::new());
    let _ = run_frame(&ctx, &mut retryable_picker, vec![key_press(Key::Enter)]);
    let c = retryable_picker.clone_step.as_mut().expect("in confirm");
    c.push_event_for_test(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::Free),
    });
    c.push_event_for_test(CloneStepEvent::Confirm);
    c.push_event_for_test(CloneStepEvent::Clone(CloneEvent::Failed(CloneError::Network)));
    let (_, retryable_texts) = run_frame(&ctx, &mut retryable_picker, Vec::new());
    assert!(
        retryable_texts
            .iter()
            .any(|text| text == "Could not reach the remote host. Check your network connection.")
    );
    assert!(retryable_texts.iter().any(|text| text == "Retry"));
    assert!(retryable_texts.iter().any(|text| text == "Back"));

    // Non-retryable failure (DestinationExists): Retry button is omitted.
    let mut blocked_picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    blocked_picker.set_query_for_test("billing");
    let _ = run_frame(&ctx, &mut blocked_picker, Vec::new());
    let _ = run_frame(&ctx, &mut blocked_picker, vec![key_press(Key::Enter)]);
    let c = blocked_picker.clone_step.as_mut().expect("in confirm");
    c.push_event_for_test(CloneStepEvent::DestinationChecked {
        path: dest,
        result: Ok(DestinationState::Free),
    });
    c.push_event_for_test(CloneStepEvent::Confirm);
    c.push_event_for_test(CloneStepEvent::Clone(CloneEvent::Failed(CloneError::DestinationExists)));
    let (_, blocked_texts) = run_frame(&ctx, &mut blocked_picker, Vec::new());
    assert!(
        blocked_texts
            .iter()
            .any(|text| text == "Destination folder already exists. Choose a different folder.")
    );
    assert!(
        !blocked_texts.iter().any(|text| text == "Retry"),
        "Retry must not appear for DestinationExists: {blocked_texts:?}"
    );
    assert!(blocked_texts.iter().any(|text| text == "Back"));
}

#[test]
fn escape_in_confirm_returns_to_list_with_query_kept() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(picker.clone_step.is_some());

    let (action, _) = run_frame(&ctx, &mut picker, vec![key_press(Key::Escape)]);
    assert!(matches!(action, DirPickerAction::None));
    assert!(picker.clone_step.is_none());
    assert_eq!(picker.modal.query(), "billing");
}

#[test]
fn escape_in_cloning_cancels_and_returns_to_list() {
    let repos = vec![sample_repo("acme/billing-api", None, false, false, false)];
    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(GhStatus::Ready),
        Some(Ok(repos)),
        PathBuf::from("/tmp/github"),
    );
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    let c = picker.clone_step.as_mut().expect("in confirm");
    c.push_event_for_test(CloneStepEvent::DestinationChecked {
        path: PathBuf::from("/tmp/github/billing-api"),
        result: Ok(DestinationState::Free),
    });
    c.push_event_for_test(CloneStepEvent::Confirm);
    assert!(matches!(c.step(), CloneStep::Cloning { .. }));

    let (action, _) = run_frame(&ctx, &mut picker, vec![key_press(Key::Escape)]);
    assert!(matches!(action, DirPickerAction::None));
    assert!(picker.clone_step.is_none());
    assert_eq!(picker.modal.query(), "billing");
}

#[cfg(unix)]
fn setup_fake_bare_repo_and_scripts(
    temp_root: &std::path::Path,
    real_git: &std::path::Path,
) -> (PathBuf, PathBuf, PathBuf) {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let bare = temp_root.join("billing-api.git");
    let seed = temp_root.join("seed");
    let clone_root = temp_root.join("clones");
    fs::create_dir_all(&clone_root).expect("clone root");

    assert!(
        Command::new(real_git)
            .args(["init", "--bare", "--initial-branch=main"])
            .arg(&bare)
            .status()
            .expect("init bare")
            .success()
    );
    assert!(
        Command::new(real_git)
            .arg("init")
            .arg(&seed)
            .status()
            .expect("init seed")
            .success()
    );
    fs::write(seed.join("README.md"), "# billing-api\n").expect("write readme");
    assert!(
        Command::new(real_git)
            .current_dir(&seed)
            .args(["add", "README.md"])
            .status()
            .expect("add")
            .success()
    );
    assert!(
        Command::new(real_git)
            .current_dir(&seed)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init"
            ])
            .status()
            .expect("commit")
            .success()
    );
    assert!(
        Command::new(real_git)
            .current_dir(&seed)
            .args(["push"])
            .arg(&bare)
            .arg("HEAD:refs/heads/main")
            .status()
            .expect("push")
            .success()
    );

    let fake_gh = temp_root.join("fake-gh");
    let gh_script = r#"#!/bin/sh
if [ "$1" = "auth" ]; then exit 0; fi
if [ "$1" = "config" ]; then printf 'https\n'; exit 0; fi
printf '[{"full_name":"acme/billing-api","description":"Billing API","private":false,"archived":false,"fork":false,"pushed_at":"2026-04-01T10:00:00Z"}]\n'
"#;
    fs::write(&fake_gh, gh_script).expect("write fake gh");
    fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");

    let fake_git = temp_root.join("fake-git");
    let git_script = format!(
        "#!/bin/sh\nexec \"{}\" -c \"url.{}/.insteadOf=https://github.com/acme/\" \"$@\"\n",
        real_git.display(),
        temp_root.display()
    );
    fs::write(&fake_git, git_script).expect("write fake git");
    fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755)).expect("chmod fake git");

    (clone_root, fake_gh, fake_git)
}

#[cfg(unix)]
#[test]
fn end_to_end_fake_gh_and_local_bare_repo_clone_opens_workspace() {
    use std::time::{Duration, Instant};

    use horizon_core::repo_clone::{GhClient, resolve_program};
    use tempfile::TempDir;

    let Some(real_git) = resolve_program("git") else {
        return;
    };
    let temp = TempDir::new().expect("temp dir");
    let (clone_root, fake_gh, fake_git) = setup_fake_bare_repo_and_scripts(temp.path(), &real_git);

    let client = GhClient::with_program(fake_gh);
    let status = client.probe_status();
    assert_eq!(status, GhStatus::Ready);
    let repos = client
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect("repos");
    assert_eq!(repos.len(), 1);

    let mut picker = picker_with_github(
        Vec::new(),
        Vec::new(),
        Some(status),
        Some(Ok(repos)),
        clone_root.clone(),
    );
    picker.suppress_clone_effects_for_test = false;
    picker.clone_git_program_for_test = Some(fake_git);
    picker.set_query_for_test("billing");

    let ctx = egui::Context::default();
    let _ = run_frame(&ctx, &mut picker, Vec::new());
    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    assert!(picker.clone_step.is_some());

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = run_frame(&ctx, &mut picker, Vec::new());
        if picker
            .clone_step
            .as_ref()
            .and_then(|c| c.step().confirm_action())
            .is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for destination check");
        std::thread::sleep(Duration::from_millis(10));
    }

    let _ = run_frame(&ctx, &mut picker, vec![key_press(Key::Enter)]);
    let expected_dest = clone_root.join("billing-api");
    let clone_deadline = Instant::now() + Duration::from_secs(10);
    let selected_path = loop {
        let (action, _) = run_frame(&ctx, &mut picker, Vec::new());
        if let DirPickerAction::Selected(Some(path), _) = action {
            break path;
        }
        assert!(Instant::now() < clone_deadline, "timed out waiting for clone to finish");
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(selected_path, expected_dest);
    assert!(expected_dest.join("README.md").is_file());
}

#[test]
fn a_failed_repository_list_does_not_start_the_cache_period() {
    let mut cache = GitHubRepoCache::new();

    cache.record_list(Err(GhError::TimedOut));
    assert!(!cache.is_fresh(), "a failed list must be tried again on the next open");
    assert!(!cache.snapshot().cache_fresh);

    cache.record_list(Ok(Vec::new()));
    assert!(cache.is_fresh(), "a list that loaded starts the cache period");

    cache.record_list(Err(GhError::TimedOut));
    assert!(!cache.is_fresh(), "a later failure ends the cache period");
}
