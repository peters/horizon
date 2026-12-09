use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, RawInput};
use horizon_core::dir_search::HOME_TRUNCATED_NOTICE;
use horizon_core::sync::{FolderListError, FolderListHandle, FolderListWake, FolderListing, FolderListingEntry};

use super::super::home::{HOME_DEBOUNCE, HomeFolderLister, LOADING_STATUS_DELAY, home_error_message};
use super::super::local::{DirPicker, DirPickerAction, DirPickerPurpose};
use crate::test_egui::DiscardTextures;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedCall {
    node_id: String,
    path: String,
    show_hidden: bool,
}

enum FakeResponse {
    Ready(Result<FolderListing, FolderListError>),
    Deferred(SyncSender<Result<FolderListing, FolderListError>>, FolderListHandle),
}

#[derive(Default)]
struct FakeHomeLister {
    calls: Vec<RecordedCall>,
    queue: VecDeque<FakeResponse>,
    next_id: u64,
}

impl FakeHomeLister {
    fn push_ready(&mut self, result: Result<FolderListing, FolderListError>) {
        self.queue.push_back(FakeResponse::Ready(result));
    }

    fn push_deferred(&mut self) -> SyncSender<Result<FolderListing, FolderListError>> {
        self.next_id += 1;
        let (handle, tx) = FolderListHandle::pair(self.next_id);
        let tx_clone = tx.clone();
        self.queue.push_back(FakeResponse::Deferred(tx, handle));
        tx_clone
    }
}

impl HomeFolderLister for FakeHomeLister {
    fn request_folder_list(
        &mut self,
        node_id: &str,
        path: &str,
        show_hidden: bool,
        wake: Option<FolderListWake>,
    ) -> FolderListHandle {
        self.calls.push(RecordedCall {
            node_id: node_id.to_string(),
            path: path.to_string(),
            show_hidden,
        });
        match self.queue.pop_front() {
            Some(FakeResponse::Ready(result)) => {
                if let Some(wake) = wake {
                    wake();
                }
                FolderListHandle::ready(result)
            }
            Some(FakeResponse::Deferred(_tx, handle)) => handle,
            None => FolderListHandle::ready(Err(FolderListError::Unavailable)),
        }
    }
}

fn entry(name: &str, is_git_repo: bool) -> FolderListingEntry {
    FolderListingEntry {
        name: name.to_string(),
        is_git_repo,
    }
}

fn sample_home_listing() -> FolderListing {
    FolderListing {
        path: "/home/demo".to_string(),
        parent: String::new(),
        home: "/home/demo".to_string(),
        entries: vec![
            entry("Documents", false),
            entry("github", false),
            entry("parking-web", true),
        ],
        recent: vec!["/home/demo/parking-web".to_string()],
        truncated: false,
    }
}

fn sample_github_listing() -> FolderListing {
    FolderListing {
        path: "/home/demo/github".to_string(),
        parent: "/home/demo".to_string(),
        home: "/home/demo".to_string(),
        entries: vec![entry("billing-api", true), entry("notes", false)],
        recent: Vec::new(),
        truncated: false,
    }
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

fn run_frame_at(
    ctx: &egui::Context,
    picker: &mut DirPicker,
    lister: &mut FakeHomeLister,
    now: Instant,
    events: Vec<Event>,
) -> DirPickerAction {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
        events,
        ..RawInput::default()
    };
    let mut action = DirPickerAction::None;
    let _ = ctx
        .run_ui(input, |ui| {
            action = picker.show_with_home_lister_at(ui.ctx(), Some(lister), now);
        })
        .discard_textures();
    action
}

fn new_home_picker() -> DirPicker {
    DirPicker::new(DirPickerPurpose::HomeWorkspace {
        node_id: "home-node".to_string(),
    })
}

#[test]
fn home_picker_debounces_three_fast_path_changes_into_one_request() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    lister.push_ready(Ok(sample_github_listing()));

    let t0 = Instant::now();
    // Initial open sends the home folder request immediately.
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    assert_eq!(lister.calls.len(), 1);
    assert_eq!(lister.calls[0].path, "");

    // Three fast query changes within the 150 ms debounce window trigger zero extra requests yet.
    picker.modal.set_query("/home/demo/a/");
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    picker.modal.set_query("/home/demo/ab/");
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(60),
        Vec::new(),
    );
    picker.modal.set_query("/home/demo/github/");
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(90),
        Vec::new(),
    );
    assert_eq!(lister.calls.len(), 1);

    // After 150 ms from the last keystroke, exactly one request fires for the final path.
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(90) + HOME_DEBOUNCE,
        Vec::new(),
    );
    assert_eq!(lister.calls.len(), 2);
    assert_eq!(lister.calls[1].path, "/home/demo/github");
    assert!(!lister.calls[1].show_hidden);
}

#[test]
fn home_picker_ignores_superseded_silently_and_keeps_last_listing_while_loading() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    let tx_superseded = lister.push_deferred();
    let tx_next = lister.push_deferred();

    let t0 = Instant::now();
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    assert_eq!(picker.home_browse.as_ref().unwrap().rows().len(), 3);

    // Navigate to a subfolder: request stays in flight.
    picker.modal.set_query("~/github/");
    let t1 = t0 + Duration::from_millis(20);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t1, Vec::new());
    let t_send = t1 + HOME_DEBOUNCE;
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t_send, Vec::new());
    assert_eq!(lister.calls.len(), 2);

    // Old listing stays on screen while the next folder loads; no Loading status before 300 ms.
    let home = picker.home_browse.as_ref().unwrap();
    assert_eq!(home.rows().len(), 3);
    assert_eq!(home.status_for_test(t_send + Duration::from_millis(100)), None);
    assert_eq!(home.status_for_test(t_send + LOADING_STATUS_DELAY), Some("Loading…"));

    // Superseded result arrives: silent, old listing remains, no error shown.
    tx_superseded.send(Err(FolderListError::Superseded)).unwrap();
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t_send + Duration::from_millis(320),
        Vec::new(),
    );
    let home = picker.home_browse.as_ref().unwrap();
    assert_eq!(home.rows().len(), 3);
    assert_eq!(home.empty_message_for_test(), "No folders found");

    // Next request arrives and replaces the listing.
    picker.modal.set_query("~/github/.");
    let t2 = t_send + Duration::from_millis(330);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t2, Vec::new());
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t2 + HOME_DEBOUNCE, Vec::new());
    tx_next.send(Ok(sample_github_listing())).unwrap();
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t2 + HOME_DEBOUNCE + Duration::from_millis(10),
        Vec::new(),
    );
    assert!(lister.calls[2].show_hidden);
}

#[test]
fn home_picker_shows_exact_error_texts_and_keeps_typed_path_usable() {
    let cases = [
        (
            FolderListError::HomeOffline,
            "The home is offline. Type an absolute path, or try again.",
        ),
        (
            FolderListError::HomeTooOld,
            "This home cannot list its folders. Type an absolute path.",
        ),
        (FolderListError::RoleDenied, "This device can view and approve only."),
        (FolderListError::NotFound, "No such folder on the home."),
        (FolderListError::NotADirectory, "No such folder on the home."),
        (FolderListError::Denied, "The home does not allow this folder."),
        (FolderListError::TimedOut, "The home did not answer. Try again."),
        (FolderListError::Unavailable, "The home did not answer. Try again."),
        (FolderListError::Invalid, "The home did not answer. Try again."),
    ];

    for (err, expected) in cases {
        assert_eq!(home_error_message(err), Some(expected));

        let ctx = egui::Context::default();
        let mut picker = new_home_picker();
        let mut lister = FakeHomeLister::default();
        lister.push_ready(Err(err));

        let t0 = Instant::now();
        let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
        assert_eq!(picker.home_browse.as_ref().unwrap().empty_message_for_test(), expected);

        // Typing an absolute path and pressing Enter still creates the workspace.
        picker.modal.set_query("/srv/custom-app");
        let action = run_frame_at(
            &ctx,
            &mut picker,
            &mut lister,
            t0 + Duration::from_millis(10),
            vec![key_press(Key::Enter)],
        );
        let DirPickerAction::Selected(Some(path), purpose) = action else {
            panic!("expected Selected(Some) for error {err:?}");
        };
        assert_eq!(path, PathBuf::from("/srv/custom-app"));
        assert!(matches!(*purpose, DirPickerPurpose::HomeWorkspace { node_id } if node_id == "home-node"));
    }
}

#[test]
fn home_picker_retries_timed_out_on_enter_and_on_next_key() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Err(FolderListError::TimedOut));
    lister.push_ready(Ok(sample_home_listing()));

    let t0 = Instant::now();
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    assert_eq!(lister.calls.len(), 1);
    assert_eq!(
        picker.home_browse.as_ref().unwrap().empty_message_for_test(),
        "The home did not answer. Try again."
    );

    // Enter with empty text retries instead of closing.
    let action = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(20),
        vec![key_press(Key::Enter)],
    );
    assert!(matches!(action, DirPickerAction::None));
    assert_eq!(lister.calls.len(), 2);
    assert_eq!(picker.home_browse.as_ref().unwrap().rows().len(), 3);

    // Unavailable retries on the next key after debounce.
    let mut picker2 = new_home_picker();
    let mut lister2 = FakeHomeLister::default();
    lister2.push_ready(Err(FolderListError::Unavailable));
    lister2.push_ready(Ok(sample_home_listing()));

    let _ = run_frame_at(&ctx, &mut picker2, &mut lister2, t0, Vec::new());
    assert_eq!(lister2.calls.len(), 1);
    picker2.modal.set_query("p");
    let _ = run_frame_at(
        &ctx,
        &mut picker2,
        &mut lister2,
        t0 + Duration::from_millis(10),
        Vec::new(),
    );
    let _ = run_frame_at(
        &ctx,
        &mut picker2,
        &mut lister2,
        t0 + Duration::from_millis(10) + HOME_DEBOUNCE,
        Vec::new(),
    );
    assert_eq!(lister2.calls.len(), 2);
}

#[test]
fn home_picker_enter_on_row_gives_absolute_path_and_enter_on_empty_gives_none() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));

    let t0 = Instant::now();
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());

    // First row is RECENT `parking-web` -> Enter returns its absolute path.
    let action = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(10),
        vec![key_press(Key::Enter)],
    );
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected Selected(Some)");
    };
    assert_eq!(path, PathBuf::from("/home/demo/parking-web"));

    // Empty listing + empty field -> Enter returns None (home's default folder).
    let mut empty_picker = new_home_picker();
    let mut empty_lister = FakeHomeLister::default();
    empty_lister.push_ready(Ok(FolderListing {
        path: "/home/demo".to_string(),
        parent: String::new(),
        home: "/home/demo".to_string(),
        entries: Vec::new(),
        recent: Vec::new(),
        truncated: false,
    }));
    let _ = run_frame_at(&ctx, &mut empty_picker, &mut empty_lister, t0, Vec::new());
    let action = run_frame_at(
        &ctx,
        &mut empty_picker,
        &mut empty_lister,
        t0 + Duration::from_millis(10),
        vec![key_press(Key::Enter)],
    );
    let DirPickerAction::Selected(None, purpose) = action else {
        panic!("expected Selected(None)");
    };
    assert!(matches!(*purpose, DirPickerPurpose::HomeWorkspace { node_id } if node_id == "home-node"));
}

fn selected_path(action: DirPickerAction) -> PathBuf {
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected Selected(Some)");
    };
    path
}

#[test]
fn home_picker_enter_on_a_typed_path_keeps_the_path_until_the_person_chooses_a_row() {
    let ctx = egui::Context::default();
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);

    // After Tab the field holds `~/github/` and the parent row is first. Enter confirms the typed folder.
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    lister.push_ready(Ok(sample_github_listing()));
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(10), vec![key_press(Key::ArrowDown)]);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(15), vec![key_press(Key::ArrowDown)]);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(20), vec![key_press(Key::Tab)]);
    assert_eq!(picker.home_browse.as_ref().unwrap().rows()[0].name, "..");
    let mut enter_picker_lister = FakeHomeLister::default();
    let action = run_frame_at(
        &ctx,
        &mut picker,
        &mut enter_picker_lister,
        at(30),
        vec![key_press(Key::Enter)],
    );
    assert_eq!(selected_path(action), PathBuf::from("/home/demo/github"));

    // The same state, but the person moves to a row first: Enter confirms that row.
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    lister.push_ready(Ok(sample_github_listing()));
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(10), vec![key_press(Key::ArrowDown)]);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(15), vec![key_press(Key::ArrowDown)]);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(20), vec![key_press(Key::Tab)]);
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, at(25), vec![key_press(Key::ArrowDown)]);
    let action = run_frame_at(&ctx, &mut picker, &mut lister, at(30), vec![key_press(Key::Enter)]);
    assert_eq!(selected_path(action), PathBuf::from("/home/demo/github/billing-api"));

    // A typed absolute path and Enter inside the debounce: the old list still shows, the typed path wins.
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        at(10),
        vec![Event::Text("/srv/app".to_string())],
    );
    let action = run_frame_at(&ctx, &mut picker, &mut lister, at(20), vec![key_press(Key::Enter)]);
    assert_eq!(selected_path(action), PathBuf::from("/srv/app"));
    assert_eq!(lister.calls.len(), 1, "no list request left the debounce");
}

#[test]
fn home_picker_tab_completes_and_lists_next_folder() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    lister.push_ready(Ok(sample_home_listing()));
    lister.push_ready(Ok(sample_github_listing()));

    let t0 = Instant::now();
    let _ = run_frame_at(&ctx, &mut picker, &mut lister, t0, Vec::new());

    // Move selection down twice to `github` (row 0 = parking-web in RECENT, row 1 = Documents, row 2 = github).
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(10),
        vec![key_press(Key::ArrowDown)],
    );
    let _ = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(15),
        vec![key_press(Key::ArrowDown)],
    );
    assert_eq!(picker.modal.selected_index(), 2);

    // Tab completes `~/github/` and immediately requests `/home/demo/github`.
    let action = run_frame_at(
        &ctx,
        &mut picker,
        &mut lister,
        t0 + Duration::from_millis(20),
        vec![key_press(Key::Tab)],
    );
    assert!(matches!(action, DirPickerAction::None));
    assert_eq!(picker.modal.query(), "~/github/");
    assert_eq!(lister.calls.len(), 2);
    assert_eq!(lister.calls[1].path, "/home/demo/github");

    let rows = picker.home_browse.as_ref().unwrap().rows();
    assert_eq!(rows[0].name, "..");
    assert_eq!(rows[0].path, "/home/demo");
    assert_eq!(rows[1].name, "billing-api");
    assert_eq!(rows[1].path, "/home/demo/github/billing-api");
}

#[test]
fn home_picker_shows_non_selectable_truncated_notice() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = FakeHomeLister::default();
    let mut listing = sample_home_listing();
    listing.truncated = true;
    lister.push_ready(Ok(listing));

    let _ = run_frame_at(&ctx, &mut picker, &mut lister, Instant::now(), Vec::new());
    let home = picker.home_browse.as_ref().unwrap();
    let last_section = home.sections().last().expect("truncated section");
    assert_eq!(last_section.label, None);
    assert!(last_section.rows.is_empty());
    assert_eq!(last_section.status_line.as_deref(), Some(HOME_TRUNCATED_NOTICE));
}
