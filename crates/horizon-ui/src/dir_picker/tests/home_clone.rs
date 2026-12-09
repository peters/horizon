use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, RawInput};
use horizon_core::repo_clone::flow::{HOME_TOO_OLD_CLONE_NOTICE, HomeRepoCloneAvailability, MAX_GITHUB_ROWS};
use horizon_core::sync::{
    FolderListError, FolderListHandle, FolderListWake, FolderListing, FolderListingEntry, RepoCloneJobEvent,
    RepoCloneProbe, RepoCloneProbeError, RepoCloneRefusalReason, RepoCloneRequest, RepoCloneWake, RepoSearchError,
    RepoSearchListing, RepoSearchRow, SyncRepoCloneDestinationState,
};

use super::super::home::{HOME_DEBOUNCE, HomeFolderLister};
use super::super::home_clone::{
    HomeRepoCloneHandle, HomeRepoCloner, HomeRepoProbeHandle, HomeRepoSearchHandle, MockRemoteCloneController,
    REPO_LOADING_RETRY_DELAY, SECTION_GITHUB,
};
use super::super::local::{DirPicker, DirPickerAction, DirPickerPurpose};
use crate::test_egui::DiscardTextures;

#[derive(Default)]
pub(super) struct SimpleHomeLister {
    listing: Option<FolderListing>,
}

impl SimpleHomeLister {
    pub(super) fn with_demo_home() -> Self {
        Self {
            listing: Some(FolderListing {
                path: "/home/demo".to_owned(),
                parent: String::new(),
                home: "/home/demo".to_owned(),
                entries: vec![FolderListingEntry {
                    name: "notes".to_owned(),
                    is_git_repo: false,
                }],
                recent: Vec::new(),
                truncated: false,
            }),
        }
    }
}

impl HomeFolderLister for SimpleHomeLister {
    fn request_folder_list(
        &mut self,
        _node_id: &str,
        _path: &str,
        _show_hidden: bool,
        wake: Option<FolderListWake>,
    ) -> FolderListHandle {
        if let Some(wake) = wake {
            wake();
        }
        match &self.listing {
            Some(listing) => FolderListHandle::ready(Ok(listing.clone())),
            None => FolderListHandle::ready(Err(FolderListError::HomeTooOld)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RecordedProbe {
    pub(super) source: String,
    pub(super) destination: Option<String>,
}

pub(super) struct FakeHomeCloner {
    availability: HomeRepoCloneAvailability,
    pub(super) search_calls: Vec<String>,
    search_queue: VecDeque<HomeRepoSearchHandle>,
    pub(super) probe_calls: Vec<RecordedProbe>,
    probe_queue: VecDeque<HomeRepoProbeHandle>,
    pub(super) clone_calls: Vec<RepoCloneRequest>,
    clone_queue: VecDeque<HomeRepoCloneHandle>,
}

impl FakeHomeCloner {
    pub(super) fn available() -> Self {
        Self {
            availability: HomeRepoCloneAvailability::Available,
            search_calls: Vec::new(),
            search_queue: VecDeque::new(),
            probe_calls: Vec::new(),
            probe_queue: VecDeque::new(),
            clone_calls: Vec::new(),
            clone_queue: VecDeque::new(),
        }
    }

    fn with_availability(availability: HomeRepoCloneAvailability) -> Self {
        Self {
            availability,
            ..Self::available()
        }
    }

    pub(super) fn set_availability(&mut self, availability: HomeRepoCloneAvailability) {
        self.availability = availability;
    }

    pub(super) fn push_search(&mut self, result: Result<RepoSearchListing, RepoSearchError>) {
        self.search_queue.push_back(HomeRepoSearchHandle::ready(result));
    }

    pub(super) fn push_probe_ok(&mut self, dest: &str, state: SyncRepoCloneDestinationState) {
        self.probe_queue
            .push_back(HomeRepoProbeHandle::ready(Ok(RepoCloneProbe {
                host: "github.com".to_owned(),
                name_with_owner: "acme/billing-api".to_owned(),
                destination: dest.to_owned(),
                destination_state: state,
            })));
    }

    pub(super) fn push_clone_mock(&mut self, destination: &str) -> MockRemoteCloneController {
        let (handle, ctrl) = HomeRepoCloneHandle::mock_pair(destination);
        self.clone_queue.push_back(handle);
        ctrl
    }
}

impl HomeRepoCloner for FakeHomeCloner {
    fn availability(&self, _node_id: &str) -> HomeRepoCloneAvailability {
        self.availability
    }

    fn request_repo_search(
        &mut self,
        _node_id: &str,
        query: &str,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoSearchHandle {
        self.search_calls.push(query.to_owned());
        if let Some(wake) = wake {
            wake();
        }
        self.search_queue.pop_front().unwrap_or_else(|| {
            HomeRepoSearchHandle::ready(Ok(RepoSearchListing {
                rows: Vec::new(),
                truncated: false,
            }))
        })
    }

    fn request_repo_clone_probe(
        &mut self,
        _node_id: &str,
        source: &str,
        destination: Option<&str>,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoProbeHandle {
        self.probe_calls.push(RecordedProbe {
            source: source.to_owned(),
            destination: destination.map(str::to_owned),
        });
        if let Some(wake) = wake {
            wake();
        }
        self.probe_queue
            .pop_front()
            .unwrap_or_else(|| HomeRepoProbeHandle::ready(Err(RepoCloneProbeError::Unavailable)))
    }

    fn start_repo_clone(
        &mut self,
        _node_id: &str,
        request: RepoCloneRequest,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoCloneHandle {
        let dest = request.destination.clone();
        self.clone_calls.push(request);
        if let Some(wake) = wake {
            wake();
        }
        self.clone_queue.pop_front().unwrap_or_else(|| {
            HomeRepoCloneHandle::ready(
                dest,
                RepoCloneJobEvent::Refused {
                    refusal: RepoCloneRefusalReason::Unavailable,
                    destination_state: None,
                },
            )
        })
    }
}

pub(super) fn new_home_picker() -> DirPicker {
    DirPicker::new(DirPickerPurpose::HomeWorkspace {
        node_id: "home-node".to_owned(),
    })
}

pub(super) fn key_press(key: Key) -> Event {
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
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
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

pub(super) fn run_frame(
    ctx: &egui::Context,
    picker: &mut DirPicker,
    lister: &mut SimpleHomeLister,
    cloner: &mut FakeHomeCloner,
    now: Instant,
    events: Vec<Event>,
) -> (DirPickerAction, Vec<String>) {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
        events,
        ..RawInput::default()
    };
    let mut action = DirPickerAction::None;
    let output = ctx
        .run_ui(input, |ui| {
            action = picker.show_with_home_services_at(ui.ctx(), Some(lister), Some(cloner), now);
        })
        .discard_textures();
    (action, collect_texts(&output.shapes))
}

pub(super) fn enter_pasted_clone_step(
    ctx: &egui::Context,
    picker: &mut DirPicker,
    lister: &mut SimpleHomeLister,
    cloner: &mut FakeHomeCloner,
    t0: Instant,
) {
    let _ = run_frame(ctx, picker, lister, cloner, t0, Vec::new());
    picker.modal.set_query("https://github.com/acme/billing-api");
    let _ = run_frame(ctx, picker, lister, cloner, t0 + Duration::from_millis(10), Vec::new());
    let (action, _) = run_frame(
        ctx,
        picker,
        lister,
        cloner,
        t0 + Duration::from_millis(20),
        vec![key_press(Key::Enter)],
    );
    assert!(matches!(action, DirPickerAction::None));
    assert!(picker.home_browse.as_ref().unwrap().clone_step().is_some());
}

#[test]
fn home_picker_github_section_status_lines_for_each_search_error() {
    let cases = [
        (
            RepoSearchError::GhMissing,
            "Install GitHub CLI (gh) on the home to list repositories, or paste a Git URL.",
        ),
        (
            RepoSearchError::GhSignedOut,
            "Sign in with `gh auth login` on the home to list repositories, or paste a Git URL.",
        ),
        (
            RepoSearchError::GhFailed,
            "Could not load GitHub repositories on the home.",
        ),
        (RepoSearchError::Loading, "Loading GitHub repositories on the home..."),
    ];

    for (err, expected) in cases {
        let ctx = egui::Context::default();
        let mut picker = new_home_picker();
        let mut lister = SimpleHomeLister::with_demo_home();
        let mut cloner = FakeHomeCloner::available();
        cloner.push_search(Err(err));

        let t0 = Instant::now();
        let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
        let (_, texts) = run_frame(
            &ctx,
            &mut picker,
            &mut lister,
            &mut cloner,
            t0 + Duration::from_millis(5),
            Vec::new(),
        );
        let github_section = picker
            .home_browse
            .as_ref()
            .unwrap()
            .sections()
            .iter()
            .find(|s| s.label == Some(SECTION_GITHUB))
            .expect("GITHUB section");
        assert_eq!(github_section.status_line.as_deref(), Some(expected));
        assert!(
            texts.iter().any(|t| t == expected),
            "expected {expected:?} in {texts:?}"
        );
    }
}

#[test]
fn home_picker_github_loading_retries_after_delay_then_caps_empty_query_rows() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Err(RepoSearchError::Loading));
    let rows: Vec<RepoSearchRow> = (0..12)
        .map(|i| RepoSearchRow {
            name_with_owner: format!("acme/repo-{i}"),
            description: format!("Desc {i}"),
            is_private: i == 0,
            is_fork: false,
            local_path: None,
        })
        .collect();
    cloner.push_search(Ok(RepoSearchListing { rows, truncated: false }));

    let t0 = Instant::now();
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
    assert_eq!(cloner.search_calls.len(), 1);

    // Before the retry delay, no second search fires (no busy loop).
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(100),
        Vec::new(),
    );
    assert_eq!(cloner.search_calls.len(), 1);

    // After REPO_LOADING_RETRY_DELAY, the retry fires and populates at most MAX_GITHUB_ROWS.
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + REPO_LOADING_RETRY_DELAY,
        Vec::new(),
    );
    assert_eq!(cloner.search_calls.len(), 2);
    let github_section = picker
        .home_browse
        .as_ref()
        .unwrap()
        .sections()
        .iter()
        .find(|s| s.label == Some(SECTION_GITHUB))
        .expect("GITHUB section");
    assert_eq!(github_section.rows.len(), MAX_GITHUB_ROWS);
    assert_eq!(github_section.status_line, None);
}

#[test]
fn home_picker_github_row_with_local_path_opens_workspace_without_clone() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Ok(RepoSearchListing {
        rows: vec![RepoSearchRow {
            name_with_owner: "acme/parking-web".to_owned(),
            description: "Parking web".to_owned(),
            is_private: true,
            is_fork: false,
            local_path: Some("/home/demo/github/parking-web".to_owned()),
        }],
        truncated: false,
    }));

    let t0 = Instant::now();
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(5),
        Vec::new(),
    );
    assert!(texts.iter().any(|t| t == "~/github/parking-web"));

    // Row 0 is `notes` in FOLDERS; row 1 is `acme/parking-web` in GITHUB.
    let _ = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(10),
        vec![key_press(Key::ArrowDown)],
    );
    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(20),
        vec![key_press(Key::Enter)],
    );
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected Selected(Some) for existing home checkout");
    };
    assert_eq!(path, PathBuf::from("/home/demo/github/parking-web"));
    assert!(cloner.probe_calls.is_empty());
    assert!(cloner.clone_calls.is_empty());
}

#[test]
fn home_picker_pasted_url_works_without_gh() {
    let ctx = egui::Context::default();
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::available();
    cloner.push_search(Err(RepoSearchError::GhMissing));
    cloner.push_probe_ok("/home/demo/github/billing-api", SyncRepoCloneDestinationState::Free);

    let t0 = Instant::now();
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
    picker.modal.set_query("https://github.com/acme/billing-api");
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(10),
        Vec::new(),
    );
    assert!(texts.iter().any(|t| t == "Clone acme/billing-api to the home"));

    let (action, _) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(20),
        vec![key_press(Key::Enter)],
    );
    assert!(matches!(action, DirPickerAction::None));
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + Duration::from_millis(30),
        Vec::new(),
    );
    assert!(texts.iter().any(|t| t == "Clone acme/billing-api"));
    assert_eq!(
        picker
            .home_browse
            .as_ref()
            .unwrap()
            .clone_step()
            .unwrap()
            .destination_input(),
        "~/github/billing-api"
    );
}

#[test]
fn home_picker_not_available_cases_keep_folder_browsing_and_gate_old_home_notice() {
    let ctx = egui::Context::default();
    let t0 = Instant::now();

    // Case 1: View and approve (RoleDenied) -> no GITHUB section, no clone row, no old-home notice.
    let mut picker = new_home_picker();
    let mut lister = SimpleHomeLister::with_demo_home();
    let mut cloner = FakeHomeCloner::with_availability(HomeRepoCloneAvailability::RoleDenied);
    let _ = run_frame(&ctx, &mut picker, &mut lister, &mut cloner, t0, Vec::new());
    assert!(cloner.search_calls.is_empty());
    assert!(
        picker
            .home_browse
            .as_ref()
            .unwrap()
            .sections()
            .iter()
            .all(|s| s.label != Some(SECTION_GITHUB))
    );
    assert_eq!(picker.home_browse.as_ref().unwrap().rows().len(), 1);
    picker.modal.set_query("https://github.com/acme/billing-api");
    let (_, texts) = run_frame(
        &ctx,
        &mut picker,
        &mut lister,
        &mut cloner,
        t0 + HOME_DEBOUNCE,
        Vec::new(),
    );
    assert!(!texts.iter().any(|t| t == HOME_TOO_OLD_CLONE_NOTICE));
    assert!(!texts.iter().any(|t| t.contains("Clone acme/billing-api")));

    // Case 2: Old home or hub (OldHomeOrHub) -> no GITHUB section, no clone row, pasted URL shows dim notice.
    let mut picker2 = new_home_picker();
    let mut cloner2 = FakeHomeCloner::with_availability(HomeRepoCloneAvailability::OldHomeOrHub);
    let _ = run_frame(&ctx, &mut picker2, &mut lister, &mut cloner2, t0, Vec::new());
    assert!(cloner2.search_calls.is_empty());
    assert!(
        picker2
            .home_browse
            .as_ref()
            .unwrap()
            .sections()
            .iter()
            .all(|s| s.label != Some(SECTION_GITHUB))
    );
    assert_eq!(picker2.home_browse.as_ref().unwrap().rows().len(), 1);
    picker2.modal.set_query("https://github.com/acme/billing-api");
    let (_, texts) = run_frame(
        &ctx,
        &mut picker2,
        &mut lister,
        &mut cloner2,
        t0 + Duration::from_millis(10),
        Vec::new(),
    );
    assert!(texts.iter().any(|t| t == HOME_TOO_OLD_CLONE_NOTICE));
    assert!(!texts.iter().any(|t| t.contains("Clone acme/billing-api")));
}
