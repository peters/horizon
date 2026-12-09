//! Remote folder browsing and GitHub repository clone controller for the
//! "New workspace on home" picker.
//!
//! Drives `SyncSubscriber::request_folder_list_with_wake` (through
//! [`HomeFolderLister`]) and `repo-clone-v1` (through [`HomeRepoCloner`]) using
//! pure models in `horizon_core`. Never touches the local filesystem.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Context, Sense};
use horizon_core::dir_search::{
    HOME_TRUNCATED_NOTICE, HomeBrowseRequest, HomeBrowseRow, HomeBrowseRowKind, HomeSubmitPath, build_home_browse_view,
    complete_home_row, home_browse_request, resolve_home_submit_path,
};
use horizon_core::recent_folders::PickerRow;
use horizon_core::repo_clone::CloneSource;
use horizon_core::repo_clone::flow::{
    HomeGitHubRepoRow, HomeRepoCloneAvailability, PastedCloneRow, home_pasted_clone_row, home_pasted_old_home_notice,
};
use horizon_core::sync::{FolderListError, FolderListHandle, FolderListWake, FolderListing, SyncSubscriber};

use super::chrome::{WORKSPACE_PICKER_WIDTH, keyboard_hint};
use super::clone_step::{CloneStepController, CloneStepOutcome};
use super::github::{WorkspaceRow, WorkspaceSection};
use super::home_clone::{HomeRepoCloner, HomeRepoSearchState};
use super::rows::{render_section_header, render_workspace_row};
use super::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState};
use crate::theme;

pub(super) const HOME_DEBOUNCE: Duration = Duration::from_millis(150);
pub(super) const LOADING_STATUS_DELAY: Duration = Duration::from_millis(300);

const HINT_TEXT: &str = "Search folders on the home, or type a path";
const LOADING_STATUS_TEXT: &str = "Loading…";
const FOOTER_ACTION_LABEL: &str = "Create workspace";

/// Abstraction over `SyncSubscriber::request_folder_list_with_wake` so the
/// picker never reaches into globals and tests can supply a stand-in.
pub trait HomeFolderLister {
    fn request_folder_list(
        &mut self,
        node_id: &str,
        path: &str,
        show_hidden: bool,
        wake: Option<FolderListWake>,
    ) -> FolderListHandle;
}

/// Live adapter that forwards folder-list requests to the active [`SyncSubscriber`].
pub struct SubscriberFolderLister<'a>(pub Option<&'a SyncSubscriber>);

impl HomeFolderLister for SubscriberFolderLister<'_> {
    fn request_folder_list(
        &mut self,
        node_id: &str,
        path: &str,
        show_hidden: bool,
        wake: Option<FolderListWake>,
    ) -> FolderListHandle {
        if let Some(subscriber) = self.0 {
            subscriber.request_folder_list_with_wake(node_id, path, show_hidden, wake)
        } else {
            if let Some(wake) = wake {
                wake();
            }
            FolderListHandle::ready(Err(FolderListError::HomeOffline))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HomeRowEntry {
    Folder(HomeBrowseRow),
    GitHubRepo(HomeGitHubRepoRow),
    PastedClone(PastedCloneRow),
}

enum EnterAction {
    Row(Box<HomeRowEntry>),
    ListNotCurrent,
    TypedText,
}

fn is_typed_path(query: &str) -> bool {
    let trimmed = query.trim();
    trimmed.starts_with('/') || trimmed == "~" || trimmed.starts_with("~/")
}

pub(super) enum HomePickerOutcome {
    None,
    Cancelled,
    Selected(Option<PathBuf>),
    RemoteCloneDone {
        workspace_id: Option<String>,
        /// The folder of a clone that the home completed while the device was away.
        folder: Option<PathBuf>,
    },
}

struct InFlightRequest {
    handle: FolderListHandle,
    started_at: Instant,
}

pub(super) struct HomeBrowseState {
    node_id: String,
    known_home: Option<String>,
    home_recent: Vec<String>,
    last_listing: Option<FolderListing>,
    in_flight: Option<InFlightRequest>,
    pending_request: Option<(HomeBrowseRequest, Instant)>,
    last_sent: Option<HomeBrowseRequest>,
    last_query: String,
    error: Option<FolderListError>,
    folder_rows: Vec<HomeBrowseRow>,
    entries: Vec<HomeRowEntry>,
    sections: Vec<WorkspaceSection>,
    repo_search: HomeRepoSearchState,
    clone_step: Option<CloneStepController>,
    /// The person moved the selection after the last change of the text. Only then does Enter on a typed
    /// path take the row; a default selection never overrides a typed path.
    row_chosen: bool,
    /// The selection that this picker last set or saw, to detect a move by the person.
    seen_selected: usize,
}

impl HomeBrowseState {
    pub(super) fn new(node_id: String) -> Self {
        let repo_search = HomeRepoSearchState::new(node_id.clone());
        Self {
            node_id,
            known_home: None,
            home_recent: Vec::new(),
            last_listing: None,
            in_flight: None,
            pending_request: None,
            last_sent: None,
            last_query: String::new(),
            error: None,
            folder_rows: Vec::new(),
            entries: Vec::new(),
            sections: Vec::new(),
            repo_search,
            clone_step: None,
            row_chosen: false,
            seen_selected: 0,
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        heading: &'static str,
        modal: &mut PickerModalState,
        mut lister: Option<&mut dyn HomeFolderLister>,
        mut cloner: Option<&mut dyn HomeRepoCloner>,
        now: Instant,
    ) -> HomePickerOutcome {
        if let Some(mut controller) = self.clone_step.take() {
            let outcome = controller.show_remote(ctx, modal, cloner, now);
            return match outcome {
                CloneStepOutcome::Stay => {
                    self.clone_step = Some(controller);
                    HomePickerOutcome::None
                }
                CloneStepOutcome::BackToList => {
                    modal.request_focus_on_query();
                    HomePickerOutcome::None
                }
                CloneStepOutcome::ClosePicker => HomePickerOutcome::Cancelled,
                CloneStepOutcome::OpenWorkspace(path) => HomePickerOutcome::Selected(Some(path)),
                CloneStepOutcome::RemoteCloneDone { workspace_id } => HomePickerOutcome::RemoteCloneDone {
                    workspace_id,
                    folder: None,
                },
                CloneStepOutcome::OpenFinishedRemoteClone(path) => HomePickerOutcome::RemoteCloneDone {
                    workspace_id: None,
                    folder: Some(path),
                },
            };
        }

        self.update(ctx, modal, now, &mut lister, &mut cloner);

        let has_results = !self.entries.is_empty();
        let status_text = self.loading_status(now);
        let empty_message = self.empty_state_message(lister.is_some());

        let action = modal.show_sections(
            ctx,
            &PickerModalConfig {
                id_source: "dir_picker",
                heading,
                hint_text: HINT_TEXT,
                status_text,
                empty_state: PickerEmptyState {
                    message: empty_message,
                    color: theme::FG_DIM(),
                },
                footer_action_label: Some(FOOTER_ACTION_LABEL),
            },
            &self.sections,
            WORKSPACE_PICKER_WIDTH,
            false,
            render_section_header,
            render_workspace_row,
            |ui| {
                if render_home_workspace_footer(ui, has_results) {
                    PickerModalAction::FooterAction
                } else {
                    PickerModalAction::None
                }
            },
            36.0,
        );

        if matches!(action, PickerModalAction::None) {
            self.sync_query_change(ctx, modal, now);
        }

        match action {
            PickerModalAction::None => HomePickerOutcome::None,
            PickerModalAction::Cancelled => HomePickerOutcome::Cancelled,
            PickerModalAction::CompleteSelection => {
                self.complete_selection(ctx, modal, now, &mut lister);
                HomePickerOutcome::None
            }
            PickerModalAction::ClickedRow(index) => self
                .entries
                .get(index)
                .cloned()
                .map_or(HomePickerOutcome::None, |entry| self.activate_entry(entry, now)),
            PickerModalAction::Submit => self.confirm_selection(ctx, modal, now, &mut lister),
            PickerModalAction::FooterAction => self.confirm_typed_text(modal.query()),
        }
    }

    pub(super) fn confirm_without_ctx(&self, modal: &PickerModalState) -> HomePickerOutcome {
        match self.action_for_enter(modal) {
            EnterAction::Row(entry) => match *entry {
                HomeRowEntry::Folder(row) => HomePickerOutcome::Selected(Some(PathBuf::from(row.path))),
                HomeRowEntry::GitHubRepo(repo) => repo.local_path.map_or(HomePickerOutcome::None, |p| {
                    HomePickerOutcome::Selected(Some(PathBuf::from(p)))
                }),
                HomeRowEntry::PastedClone(_) => HomePickerOutcome::None,
            },
            EnterAction::ListNotCurrent => HomePickerOutcome::None,
            EnterAction::TypedText => self.confirm_typed_text(modal.query()),
        }
    }

    fn activate_entry(&mut self, entry: HomeRowEntry, now: Instant) -> HomePickerOutcome {
        match entry {
            HomeRowEntry::Folder(row) => HomePickerOutcome::Selected(Some(PathBuf::from(row.path))),
            HomeRowEntry::GitHubRepo(repo) => {
                if let Some(local_path) = repo.local_path {
                    HomePickerOutcome::Selected(Some(PathBuf::from(local_path)))
                } else {
                    self.enter_clone_step(repo.source, now);
                    HomePickerOutcome::None
                }
            }
            HomeRowEntry::PastedClone(pasted) => {
                self.enter_clone_step(pasted.source, now);
                HomePickerOutcome::None
            }
        }
    }

    fn enter_clone_step(&mut self, source: CloneSource, now: Instant) {
        self.clone_step = Some(CloneStepController::start_remote(
            source,
            self.node_id.clone(),
            self.known_home.clone(),
            now,
        ));
    }

    fn action_for_enter(&self, modal: &PickerModalState) -> EnterAction {
        let chosen = self.row_chosen || modal.selected_index() != self.seen_selected;
        let entry = self.entries.get(modal.selected_index()).cloned();
        if chosen && let Some(entry) = entry {
            return EnterAction::Row(Box::new(entry));
        }
        if is_typed_path(modal.query()) {
            return EnterAction::TypedText;
        }
        let Some(entry) = entry else {
            return EnterAction::TypedText;
        };
        match &entry {
            HomeRowEntry::PastedClone(_) => EnterAction::Row(Box::new(entry)),
            HomeRowEntry::GitHubRepo(_) => {
                if self.repo_search.is_current_for(modal.query()) {
                    EnterAction::Row(Box::new(entry))
                } else {
                    EnterAction::ListNotCurrent
                }
            }
            HomeRowEntry::Folder(_) => {
                let target = home_browse_request(modal.query(), self.known_home.as_deref());
                let current = self.pending_request.is_none()
                    && self.in_flight.is_none()
                    && self.last_listing_matches_target(&target);
                if current {
                    EnterAction::Row(Box::new(entry))
                } else {
                    EnterAction::ListNotCurrent
                }
            }
        }
    }

    fn note_selection_move(&mut self, modal: &PickerModalState) {
        if modal.selected_index() != self.seen_selected {
            self.row_chosen = true;
            self.seen_selected = modal.selected_index();
        }
    }

    fn selection_set_by_picker(&mut self, modal: &PickerModalState, keeps_choice: bool) {
        self.row_chosen &= keeps_choice;
        self.seen_selected = modal.selected_index();
    }

    fn update(
        &mut self,
        ctx: &Context,
        modal: &mut PickerModalState,
        now: Instant,
        lister: &mut Option<&mut dyn HomeFolderLister>,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
    ) {
        self.note_selection_move(modal);
        self.poll_in_flight(ctx, modal, now);
        self.sync_query_change(ctx, modal, now);

        let current_target = home_browse_request(modal.query(), self.known_home.as_deref());
        if self.last_sent.as_ref() != Some(&current_target)
            && self.pending_request.is_none()
            && self.in_flight.is_none()
            && self.error.is_none()
        {
            self.pending_request = Some((current_target, now));
        }

        if let Some((_, deadline)) = &self.pending_request {
            if now >= *deadline {
                if let Some(lister) = lister.as_deref_mut()
                    && let Some((target, _)) = self.pending_request.take()
                {
                    self.send_request(ctx, lister, target, now);
                    self.poll_in_flight(ctx, modal, now);
                }
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        let is_path = is_typed_path(modal.query());
        if self
            .repo_search
            .update(ctx, modal.query(), is_path, self.known_home.as_deref(), now, cloner)
        {
            self.rebuild_view(modal, true);
        }
    }

    fn sync_query_change(&mut self, ctx: &Context, modal: &mut PickerModalState, now: Instant) {
        let query = modal.query().to_string();
        if query == self.last_query {
            return;
        }
        self.last_query = query;
        modal.reset_selected();
        self.selection_set_by_picker(modal, false);

        let is_path = is_typed_path(modal.query());
        self.repo_search.on_query_changed(ctx, modal.query(), is_path, now);

        let target = home_browse_request(modal.query(), self.known_home.as_deref());
        if is_retryable_on_key(self.error) || self.last_sent.as_ref() != Some(&target) {
            self.pending_request = Some((target.clone(), now + HOME_DEBOUNCE));
            ctx.request_repaint_after(HOME_DEBOUNCE);
            if !is_path {
                self.rebuild_view(modal, false);
            }
        } else {
            self.pending_request = None;
            if self.last_listing_matches_target(&target) || !is_path {
                self.rebuild_view(modal, false);
            }
        }
    }

    fn last_listing_matches_target(&self, target: &HomeBrowseRequest) -> bool {
        let Some(listing) = self.last_listing.as_ref() else {
            return false;
        };
        if target.path.is_empty() {
            let home = self
                .known_home
                .as_deref()
                .filter(|h| !h.is_empty())
                .or_else(|| (!listing.home.is_empty()).then_some(listing.home.as_str()));
            home.is_none_or(|h| listing.path.trim_end_matches('/') == h.trim_end_matches('/'))
        } else {
            listing.path.trim_end_matches('/') == target.path.trim_end_matches('/')
        }
    }

    fn send_request(
        &mut self,
        ctx: &Context,
        lister: &mut dyn HomeFolderLister,
        target: HomeBrowseRequest,
        now: Instant,
    ) {
        let repaint_ctx = ctx.clone();
        let wake: FolderListWake = Arc::new(move || repaint_ctx.request_repaint());
        let handle = lister.request_folder_list(&self.node_id, &target.path, target.show_hidden, Some(wake));
        self.last_sent = Some(target);
        self.in_flight = Some(InFlightRequest {
            handle,
            started_at: now,
        });
    }

    fn poll_in_flight(&mut self, ctx: &Context, modal: &mut PickerModalState, now: Instant) {
        let Some(result) = self.in_flight.as_ref().and_then(|req| req.handle.try_recv()) else {
            if let Some(req) = &self.in_flight {
                let loading_at = req.started_at + LOADING_STATUS_DELAY;
                if now < loading_at {
                    ctx.request_repaint_after(loading_at.saturating_duration_since(now));
                }
            }
            return;
        };

        self.in_flight = None;
        match result {
            Ok(listing) => {
                if !listing.home.is_empty() && self.known_home.as_deref() != Some(listing.home.as_str()) {
                    self.known_home = Some(listing.home.clone());
                    self.repo_search.reabbreviate_rows(self.known_home.as_deref());
                }
                if !listing.recent.is_empty() {
                    self.home_recent.clone_from(&listing.recent);
                }
                self.last_listing = Some(listing);
                self.error = None;
                self.rebuild_view(modal, true);
            }
            Err(FolderListError::Superseded) => {}
            Err(err) => {
                self.error = Some(err);
                self.rebuild_view(modal, false);
            }
        }
    }

    fn complete_selection(
        &mut self,
        ctx: &Context,
        modal: &mut PickerModalState,
        now: Instant,
        lister: &mut Option<&mut dyn HomeFolderLister>,
    ) {
        let Some(HomeRowEntry::Folder(row)) = self.entries.get(modal.selected_index()) else {
            return;
        };
        let completed = complete_home_row(&row.path, self.known_home.as_deref());
        modal.set_query(completed.clone());
        self.last_query = completed;
        modal.reset_selected();
        self.selection_set_by_picker(modal, false);
        let is_path = is_typed_path(modal.query());
        self.repo_search.on_query_changed(ctx, modal.query(), is_path, now);
        let target = home_browse_request(modal.query(), self.known_home.as_deref());
        self.pending_request = None;
        if let Some(lister) = lister.as_deref_mut() {
            self.send_request(ctx, lister, target, now);
            self.poll_in_flight(ctx, modal, now);
        } else {
            self.pending_request = Some((target, now));
        }
    }

    fn confirm_selection(
        &mut self,
        ctx: &Context,
        modal: &mut PickerModalState,
        now: Instant,
        lister: &mut Option<&mut dyn HomeFolderLister>,
    ) -> HomePickerOutcome {
        self.note_selection_move(modal);
        match self.action_for_enter(modal) {
            EnterAction::Row(entry) => return self.activate_entry(*entry, now),
            EnterAction::ListNotCurrent => return HomePickerOutcome::None,
            EnterAction::TypedText => {}
        }

        if is_retryable_on_enter(self.error) && !is_typed_path(modal.query()) {
            if let Some(lister) = lister.as_deref_mut() {
                let target = home_browse_request(modal.query(), self.known_home.as_deref());
                self.pending_request = None;
                self.error = None;
                self.send_request(ctx, lister, target, now);
                self.poll_in_flight(ctx, modal, now);
            }
            return HomePickerOutcome::None;
        }

        self.confirm_typed_text(modal.query())
    }

    fn confirm_typed_text(&self, query: &str) -> HomePickerOutcome {
        match resolve_home_submit_path(query, None, self.known_home.as_deref()) {
            HomeSubmitPath::Path(path) => HomePickerOutcome::Selected(Some(PathBuf::from(path))),
            HomeSubmitPath::DefaultFolder => HomePickerOutcome::Selected(None),
            HomeSubmitPath::UnexpandedTilde | HomeSubmitPath::NotAbsolute => HomePickerOutcome::None,
        }
    }

    fn rebuild_view(&mut self, modal: &mut PickerModalState, preserve_selected: bool) {
        let selected_key = preserve_selected
            .then(|| self.entries.get(modal.selected_index()).map(entry_key))
            .flatten();

        let query = modal.query();
        let is_path = is_typed_path(query);
        let avail = self.repo_search.effective_availability();

        let folder_view = if self.error.is_none() {
            Some(build_home_browse_view(
                query,
                self.last_listing.as_ref(),
                &self.home_recent,
                self.known_home.as_deref(),
            ))
        } else {
            None
        };
        let home_folder_matched = folder_view
            .as_ref()
            .is_some_and(|view| view.sections.iter().any(|s| !s.rows.is_empty()));

        let mut flat_folders = Vec::new();
        let mut flat_entries = Vec::new();
        let mut sections = Vec::new();

        // Pasted URL or owner/repo row (first), or dim notice when home/hub is too old.
        if avail == HomeRepoCloneAvailability::Available
            && let Some(pasted) = home_pasted_clone_row(query, home_folder_matched)
        {
            sections.push(WorkspaceSection {
                label: None,
                status_line: None,
                rows: vec![WorkspaceRow::PastedClone(pasted.clone())],
            });
            flat_entries.push(HomeRowEntry::PastedClone(pasted));
        } else if let Some(notice) = home_pasted_old_home_notice(query, avail, home_folder_matched) {
            sections.push(WorkspaceSection {
                label: None,
                status_line: Some(notice.to_owned()),
                rows: Vec::new(),
            });
        }

        // RECENT and FOLDERS sections.
        if let Some(view) = folder_view {
            for section in view.sections {
                let mut ui_rows = Vec::with_capacity(section.rows.len());
                for row in section.rows {
                    ui_rows.push(to_workspace_row(&row));
                    flat_folders.push(row.clone());
                    flat_entries.push(HomeRowEntry::Folder(row));
                }
                sections.push(WorkspaceSection {
                    label: section.label,
                    status_line: None,
                    rows: ui_rows,
                });
            }
            if view.truncated {
                sections.push(WorkspaceSection {
                    label: None,
                    status_line: Some(HOME_TRUNCATED_NOTICE.to_string()),
                    rows: Vec::new(),
                });
            }
        }

        // GITHUB section (last).
        if let Some((github_section, github_rows)) = self.repo_search.build_section(is_path) {
            for repo in github_rows {
                flat_entries.push(HomeRowEntry::GitHubRepo(repo));
            }
            sections.push(github_section);
        }

        self.folder_rows = flat_folders;
        self.entries = flat_entries;
        self.sections = sections;

        if let Some(target) = selected_key
            && let Some(index) = self.entries.iter().position(|e| entry_key(e) == target)
        {
            modal.set_selected_index(index);
            self.selection_set_by_picker(modal, true);
            return;
        }
        if preserve_selected {
            modal.clamp_selected(self.entries.len());
        } else {
            modal.reset_selected();
        }
        self.selection_set_by_picker(modal, false);
    }

    fn loading_status(&self, now: Instant) -> Option<&'static str> {
        self.in_flight
            .as_ref()
            .filter(|req| now.saturating_duration_since(req.started_at) >= LOADING_STATUS_DELAY)
            .map(|_| LOADING_STATUS_TEXT)
    }

    fn empty_state_message(&self, has_lister: bool) -> &'static str {
        if let Some(err) = self.error
            && let Some(msg) = home_error_message(err)
        {
            return msg;
        }
        if !has_lister && self.last_listing.is_none() {
            return "Leave the path empty to use the home's default folder.";
        }
        if self.in_flight.is_some() || self.pending_request.is_some() {
            return "";
        }
        "No folders found"
    }

    #[cfg(test)]
    pub(super) fn rows(&self) -> &[HomeBrowseRow] {
        &self.folder_rows
    }

    #[cfg(test)]
    pub(super) fn sections(&self) -> &[WorkspaceSection] {
        &self.sections
    }

    #[cfg(test)]
    pub(super) fn clone_step_mut(&mut self) -> Option<&mut CloneStepController> {
        self.clone_step.as_mut()
    }

    #[cfg(test)]
    pub(super) fn clone_step(&self) -> Option<&CloneStepController> {
        self.clone_step.as_ref()
    }

    #[cfg(test)]
    pub(super) fn status_for_test(&self, now: Instant) -> Option<&'static str> {
        self.loading_status(now)
    }

    #[cfg(test)]
    pub(super) fn empty_message_for_test(&self) -> &'static str {
        self.empty_state_message(true)
    }
}

#[derive(PartialEq, Eq)]
enum HomeEntryKey {
    Folder(String),
    GitHub(String),
    PastedClone(String),
}

fn entry_key(entry: &HomeRowEntry) -> HomeEntryKey {
    match entry {
        HomeRowEntry::Folder(row) => HomeEntryKey::Folder(row.path.clone()),
        HomeRowEntry::GitHubRepo(repo) => HomeEntryKey::GitHub(repo.owner_repo.clone()),
        HomeRowEntry::PastedClone(pasted) => HomeEntryKey::PastedClone(pasted.owner_repo.clone()),
    }
}

pub(super) fn home_error_message(err: FolderListError) -> Option<&'static str> {
    match err {
        FolderListError::HomeOffline => Some("The home is offline. Type an absolute path, or try again."),
        FolderListError::HomeTooOld => Some("This home cannot list its folders. Type an absolute path."),
        FolderListError::RoleDenied => Some("This device can view and approve only."),
        FolderListError::NotFound | FolderListError::NotADirectory => Some("No such folder on the home."),
        FolderListError::Denied => Some("The home does not allow this folder."),
        FolderListError::TimedOut | FolderListError::Unavailable | FolderListError::Invalid => {
            Some("The home did not answer. Try again.")
        }
        FolderListError::Superseded => None,
    }
}

const fn is_retryable_on_key(err: Option<FolderListError>) -> bool {
    matches!(
        err,
        Some(
            FolderListError::TimedOut
                | FolderListError::Unavailable
                | FolderListError::Invalid
                | FolderListError::HomeOffline
        )
    )
}

const fn is_retryable_on_enter(err: Option<FolderListError>) -> bool {
    matches!(
        err,
        Some(FolderListError::TimedOut | FolderListError::Unavailable | FolderListError::Invalid)
    )
}

fn to_workspace_row(row: &HomeBrowseRow) -> WorkspaceRow {
    let path = PathBuf::from(&row.path);
    match row.kind {
        HomeBrowseRowKind::Recent => WorkspaceRow::Local(PickerRow::Recent {
            path,
            name: row.name.clone(),
            display_path: row.display_path.clone(),
            meta: String::new(),
            is_open: false,
        }),
        HomeBrowseRowKind::Folder { is_git_repo: true } => WorkspaceRow::Local(PickerRow::Checkout {
            path,
            name: row.name.clone(),
            display_path: row.display_path.clone(),
            meta: String::new(),
        }),
        HomeBrowseRowKind::Folder { is_git_repo: false } | HomeBrowseRowKind::Parent => {
            WorkspaceRow::Local(PickerRow::Folder {
                path,
                name: row.name.clone(),
                display_path: row.display_path.clone(),
                is_project: false,
            })
        }
    }
}

fn render_home_workspace_footer(ui: &mut egui::Ui, has_results: bool) -> bool {
    let mut create_clicked = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.horizontal(|ui| {
            keyboard_hint(ui, "↑↓", "select");
            keyboard_hint(ui, "↵", "open");
            if has_results {
                keyboard_hint(ui, "tab", "complete");
            }
            keyboard_hint(ui, "esc", "cancel");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(FOOTER_ACTION_LABEL)
                                .size(11.5)
                                .color(theme::FG_SOFT()),
                        )
                        .frame(false)
                        .sense(Sense::CLICK),
                    )
                    .clicked()
                {
                    create_clicked = true;
                }
            });
        });
    });
    create_clicked
}
