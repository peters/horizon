use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use egui::{Context, CornerRadius, Pos2, Sense, Vec2};
use horizon_core::dir_search::{self, Checkout, CheckoutSearch, CheckoutSearchEvent, CheckoutSearchResult};
use horizon_core::recent_folders::{
    FolderCandidate, RecentFolderSnapshot, build_workspace_picker_sections, current_unix_secs, is_workspace_path_query,
};
use horizon_core::repo_clone::CloneSource;
use horizon_core::{PresetConfig, WorkspaceId, lexical_folder_identity};

use super::chrome::WORKSPACE_PICKER_WIDTH;
use super::clone_step::{CloneStepController, CloneStepOutcome};
use super::github::{
    GitHubCacheSnapshot, GitHubCacheUpdates, GitHubPickerState, WorkspaceRow, WorkspaceSection,
    build_workspace_sections,
};
use super::home::{HomeBrowseState, HomeFolderLister, HomePickerOutcome};
use super::home_clone::HomeRepoCloner;
use super::rows::{render_section_header, render_workspace_footer, render_workspace_row};
use super::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState, split_path_display};
use crate::theme;

const DEBOUNCE_MS: u64 = 60;
const ROW_HEIGHT: f32 = 34.0;

pub enum DirPickerPurpose {
    WorkspaceFolder,
    HomeWorkspace {
        node_id: String,
    },
    NewWorkspace {
        canvas_pos: [f32; 2],
        preset: PresetConfig,
    },
    AddPanel {
        workspace_id: WorkspaceId,
        preset: PresetConfig,
        canvas_pos: Option<[f32; 2]>,
    },
}

pub struct DirPicker {
    pub(super) modal: PickerModalState,
    pub(super) results: Vec<PathBuf>,
    selected_purpose: Option<DirPickerPurpose>,
    agent_fallback: bool,
    pub(super) search_rx: Option<mpsc::Receiver<Vec<PathBuf>>>,
    last_query_sent: String,
    last_query_time: Instant,
    pub(super) initial_results_loaded: bool,
    workspace_mode: bool,
    pub(super) recents: Vec<RecentFolderSnapshot>,
    pub(super) recents_rx: Option<mpsc::Receiver<Vec<RecentFolderSnapshot>>>,
    pub(super) recents_loaded: bool,
    pub(super) checkouts: Vec<Checkout>,
    pub(super) checkout_search: Option<CheckoutSearch>,
    pub(super) completed_checkout_search: Option<CheckoutSearchResult>,
    pub(super) folder_candidates: Vec<FolderCandidate>,
    pub(super) candidate_rx: Option<mpsc::Receiver<Vec<FolderCandidate>>>,
    open_directories: Vec<PathBuf>,
    pub(super) sections: Vec<WorkspaceSection>,
    last_section_query: String,
    pub(super) github: GitHubPickerState,
    pub(super) clone_step: Option<CloneStepController>,
    pub(super) home_browse: Option<HomeBrowseState>,
    repaint_ctx: Option<Context>,
    #[cfg(test)]
    pub(super) suppress_clone_effects_for_test: bool,
    #[cfg(test)]
    pub(super) clone_git_program_for_test: Option<PathBuf>,
}

pub enum DirPickerAction {
    None,
    Selected(Option<PathBuf>, Box<DirPickerPurpose>),
    RemoteCloneDone {
        node_id: String,
        workspace_id: Option<String>,
        /// The folder of a clone that the home completed while the device was away.
        folder: Option<PathBuf>,
    },
    Cancelled,
}

impl DirPicker {
    pub fn new(purpose: DirPickerPurpose) -> Self {
        Self::with_seed(purpose, None)
    }

    pub fn new_workspace(
        purpose: DirPickerPurpose,
        recents_rx: mpsc::Receiver<Vec<RecentFolderSnapshot>>,
        open_directories: Vec<PathBuf>,
        cached_checkouts: Vec<Checkout>,
        checkout_search: Option<CheckoutSearch>,
        github_cache: GitHubCacheSnapshot,
        repaint_ctx: Option<Context>,
    ) -> Self {
        let candidate_rx = Some(spawn_folder_candidates(String::new(), repaint_ctx.clone()));
        Self {
            modal: PickerModalState::new(String::new()),
            results: Vec::new(),
            selected_purpose: Some(purpose),
            agent_fallback: false,
            search_rx: None,
            last_query_sent: String::new(),
            last_query_time: Instant::now(),
            initial_results_loaded: false,
            workspace_mode: true,
            recents: Vec::new(),
            recents_rx: Some(recents_rx),
            recents_loaded: false,
            checkouts: cached_checkouts,
            checkout_search,
            completed_checkout_search: None,
            folder_candidates: Vec::new(),
            candidate_rx,
            open_directories,
            sections: Vec::new(),
            last_section_query: String::new(),
            github: GitHubPickerState::new(github_cache),
            clone_step: None,
            home_browse: None,
            repaint_ctx,
            #[cfg(test)]
            suppress_clone_effects_for_test: false,
            #[cfg(test)]
            clone_git_program_for_test: None,
        }
    }

    pub fn take_completed_checkout_search(&mut self) -> Option<CheckoutSearchResult> {
        self.completed_checkout_search.take()
    }

    pub fn take_github_updates(&mut self) -> GitHubCacheUpdates {
        self.github.take_updates()
    }

    pub fn with_seed(purpose: DirPickerPurpose, path: Option<&Path>) -> Self {
        let workspace_mode = matches!(
            purpose,
            DirPickerPurpose::WorkspaceFolder | DirPickerPurpose::NewWorkspace { .. }
        );
        let home_browse = match &purpose {
            DirPickerPurpose::HomeWorkspace { node_id } => Some(HomeBrowseState::new(node_id.clone())),
            _ => None,
        };
        let (query, search_rx, candidate_rx) = if home_browse.is_some() {
            (String::new(), None, None)
        } else if workspace_mode {
            let query = seed_query(path);
            let rx = spawn_folder_candidates(query.clone(), None);
            (query, None, Some(rx))
        } else {
            let query = seed_query(path);
            let rx = dir_search::spawn_lookup(query.clone());
            (query, Some(rx), None)
        };
        Self {
            modal: PickerModalState::new(query.clone()),
            results: Vec::new(),
            selected_purpose: Some(purpose),
            agent_fallback: false,
            search_rx,
            last_query_sent: query.clone(),
            last_query_time: Instant::now(),
            initial_results_loaded: false,
            workspace_mode,
            recents: Vec::new(),
            recents_rx: None,
            recents_loaded: !workspace_mode,
            checkouts: Vec::new(),
            checkout_search: None,
            completed_checkout_search: None,
            folder_candidates: Vec::new(),
            candidate_rx,
            open_directories: Vec::new(),
            sections: Vec::new(),
            last_section_query: query,
            github: GitHubPickerState::new(GitHubCacheSnapshot::default()),
            clone_step: None,
            home_browse,
            repaint_ctx: None,
            #[cfg(test)]
            suppress_clone_effects_for_test: false,
            #[cfg(test)]
            clone_git_program_for_test: None,
        }
    }

    #[cfg(test)]
    pub fn show(&mut self, ctx: &Context) -> DirPickerAction {
        self.show_with_home_services(ctx, None, None)
    }

    #[cfg(test)]
    pub(super) fn show_with_home_lister_at(
        &mut self,
        ctx: &Context,
        lister: Option<&mut dyn HomeFolderLister>,
        now: Instant,
    ) -> DirPickerAction {
        self.show_with_home_services_at(ctx, lister, None, now)
    }

    pub fn show_with_home_services(
        &mut self,
        ctx: &Context,
        lister: Option<&mut dyn HomeFolderLister>,
        cloner: Option<&mut dyn HomeRepoCloner>,
    ) -> DirPickerAction {
        self.show_with_home_services_at(ctx, lister, cloner, Instant::now())
    }

    pub(super) fn show_with_home_services_at(
        &mut self,
        ctx: &Context,
        lister: Option<&mut dyn HomeFolderLister>,
        cloner: Option<&mut dyn HomeRepoCloner>,
        now: Instant,
    ) -> DirPickerAction {
        if self.workspace_mode {
            return self.show_workspace_picker(ctx);
        }

        if let Some(mut home_browse) = self.home_browse.take() {
            let heading = self.heading();
            let outcome = home_browse.show(ctx, heading, &mut self.modal, lister, cloner, now);
            self.home_browse = Some(home_browse);
            return match outcome {
                HomePickerOutcome::None => DirPickerAction::None,
                HomePickerOutcome::Cancelled => DirPickerAction::Cancelled,
                HomePickerOutcome::Selected(path) => self.select(path),
                HomePickerOutcome::RemoteCloneDone { workspace_id, folder } => {
                    let node_id = match self.take_purpose() {
                        Some(DirPickerPurpose::HomeWorkspace { node_id }) => node_id,
                        _ => String::new(),
                    };
                    DirPickerAction::RemoteCloneDone {
                        node_id,
                        workspace_id,
                        folder,
                    }
                }
            };
        }

        self.update_search();
        let message = if self.initial_results_loaded {
            "No directories found"
        } else {
            "Searching..."
        };
        let action = self.modal.show(
            ctx,
            &PickerModalConfig {
                id_source: "dir_picker",
                heading: self.heading(),
                hint_text: "Type a path or search...",
                status_text: None,
                empty_state: PickerEmptyState {
                    message,
                    color: theme::FG_DIM(),
                },
                footer_action_label: Some("Skip (use default)"),
            },
            &self.results,
            |ui, width, index, path, is_selected| render_result_row(ui, width, index, path.as_path(), is_selected),
        );

        match action {
            PickerModalAction::None => DirPickerAction::None,
            PickerModalAction::Cancelled => DirPickerAction::Cancelled,
            PickerModalAction::Submit => self.confirm_selection(),
            PickerModalAction::CompleteSelection => {
                self.complete_selection();
                DirPickerAction::None
            }
            PickerModalAction::ClickedRow(index) => self.select(Some(self.results[index].clone())),
            PickerModalAction::FooterAction => self.select(None),
        }
    }

    /// Cancels a clone that this picker runs and waits at most `timeout` for
    /// the job to stop `git` and remove a folder that it created. Returns
    /// `false` when that did not finish in time. For application exit only:
    /// it blocks the caller.
    pub fn cancel_clone_and_wait(&mut self, timeout: Duration) -> bool {
        self.clone_step
            .take()
            .is_none_or(|mut controller| controller.cancel_job_and_wait(timeout))
    }

    fn show_workspace_picker(&mut self, ctx: &Context) -> DirPickerAction {
        let (github_changed, arrived_root) = self.github.poll();
        if let Some(root) = arrived_root
            && let Some(controller) = self.clone_step.as_mut()
        {
            controller.update_suggested_root_if_unedited(self.github.last_clone_root(), &root);
        }

        if let Some(mut controller) = self.clone_step.take() {
            let outcome = controller.show(ctx, &self.modal);
            return match outcome {
                CloneStepOutcome::Stay => {
                    self.clone_step = Some(controller);
                    DirPickerAction::None
                }
                CloneStepOutcome::BackToList => {
                    self.modal.request_focus_on_query();
                    DirPickerAction::None
                }
                CloneStepOutcome::ClosePicker
                | CloneStepOutcome::RemoteCloneDone { .. }
                | CloneStepOutcome::OpenFinishedRemoteClone(_) => DirPickerAction::Cancelled,
                CloneStepOutcome::OpenWorkspace(path) => {
                    self.github.record_completed_clone(&path);
                    self.select(Some(path))
                }
            };
        }

        self.update_workspace_search(ctx, github_changed);
        let message = if self.initial_results_loaded || self.recents_loaded {
            "No folders found"
        } else {
            "Searching..."
        };
        let has_results = self.section_row_count() > 0;
        let action = self.modal.show_sections(
            ctx,
            &PickerModalConfig {
                id_source: "dir_picker",
                heading: self.heading(),
                hint_text: "Search folders, or type a path",
                status_text: None,
                empty_state: PickerEmptyState {
                    message,
                    color: theme::FG_DIM(),
                },
                footer_action_label: Some("Empty workspace"),
            },
            &self.sections,
            WORKSPACE_PICKER_WIDTH,
            true,
            render_section_header,
            render_workspace_row,
            |ui| {
                if render_workspace_footer(ui, has_results) {
                    PickerModalAction::FooterAction
                } else {
                    PickerModalAction::None
                }
            },
            36.0,
        );

        match action {
            PickerModalAction::None => DirPickerAction::None,
            PickerModalAction::Cancelled => DirPickerAction::Cancelled,
            PickerModalAction::Submit => self.confirm_selection_with_ctx(Some(ctx)),
            PickerModalAction::CompleteSelection => {
                self.complete_selection();
                DirPickerAction::None
            }
            PickerModalAction::ClickedRow(index) => self.activate_workspace_row(index, Some(ctx)),
            PickerModalAction::FooterAction => self.select(None),
        }
    }

    fn activate_workspace_row(&mut self, index: usize, ctx: Option<&Context>) -> DirPickerAction {
        match self.section_row(index).cloned() {
            Some(WorkspaceRow::Local(row)) => self.select(Some(row.path().to_path_buf())),
            Some(WorkspaceRow::GitHub(repo)) => {
                self.enter_clone_step(repo.source, ctx);
                DirPickerAction::None
            }
            Some(WorkspaceRow::HomeGitHub(_)) | None => DirPickerAction::None,
            Some(WorkspaceRow::PastedClone(pasted)) => {
                self.enter_clone_step(pasted.source, ctx);
                DirPickerAction::None
            }
        }
    }

    fn enter_clone_step(&mut self, source: CloneSource, ctx: Option<&Context>) {
        let repaint = self.repaint_ctx.clone().or_else(|| ctx.cloned());
        if !self.github.has_suggested_root() {
            self.github
                .ensure_suggested_root_started(&self.checkouts, repaint.clone());
        }
        let suggested = self.github.suggested_root_or_fallback();
        self.clone_step = Some(CloneStepController::start(
            source,
            self.github.last_clone_root(),
            &suggested,
            repaint,
            #[cfg(test)]
            self.suppress_clone_effects_for_test,
            #[cfg(test)]
            self.clone_git_program_for_test.clone(),
        ));
    }

    #[cfg(test)]
    pub(crate) const fn purpose(&self) -> Option<&DirPickerPurpose> {
        self.selected_purpose.as_ref()
    }

    #[cfg(test)]
    pub(super) fn set_query_for_test(&mut self, query: &str) {
        self.modal.set_query(query);
        self.last_section_query = query.to_string();
        self.last_query_sent = query.to_string();
        self.rebuild_sections();
    }

    pub(crate) fn explain_terminal_fallback(&mut self, target: WorkspaceId) {
        self.agent_fallback = matches!(&self.selected_purpose, Some(DirPickerPurpose::AddPanel { workspace_id, .. }) if *workspace_id == target);
    }

    pub(crate) fn heading(&self) -> &'static str {
        match &self.selected_purpose {
            Some(DirPickerPurpose::AddPanel { .. }) if self.agent_fallback => {
                "No matching agent · Choose a terminal folder"
            }
            Some(DirPickerPurpose::HomeWorkspace { .. }) => "New workspace on home",
            Some(DirPickerPurpose::WorkspaceFolder | DirPickerPurpose::NewWorkspace { .. }) => "New workspace",
            Some(DirPickerPurpose::AddPanel { .. }) | None => "Select terminal directory",
        }
    }

    fn update_search(&mut self) {
        if let Some(rx) = &self.search_rx {
            match rx.try_recv() {
                Ok(results) => {
                    self.results = results;
                    self.modal.clamp_selected(self.results.len());
                    self.search_rx = None;
                    self.initial_results_loaded = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.search_rx = None;
                }
            }
        }

        if self.modal.query() != self.last_query_sent
            && self.last_query_time.elapsed().as_millis() >= u128::from(DEBOUNCE_MS)
        {
            self.last_query_sent.clear();
            self.last_query_sent.push_str(self.modal.query());
            self.last_query_time = Instant::now();
            self.search_rx = Some(dir_search::spawn_lookup(self.modal.query().to_string()));
        }
    }

    fn update_workspace_search(&mut self, ctx: &Context, github_changed: bool) {
        let mut needs_rebuild = github_changed;

        if let Some(rx) = &self.recents_rx {
            match rx.try_recv() {
                Ok(recents) => {
                    self.recents = recents;
                    self.recents_rx = None;
                    self.recents_loaded = true;
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recents_rx = None;
                    self.recents_loaded = true;
                }
            }
        }

        if let Some(rx) = &self.candidate_rx {
            match rx.try_recv() {
                Ok(candidates) => {
                    self.folder_candidates = candidates;
                    self.candidate_rx = None;
                    self.initial_results_loaded = true;
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.candidate_rx = None;
                }
            }
        }

        while let Some(search) = &self.checkout_search {
            match search.try_recv() {
                Ok(event) => {
                    self.apply_checkout_event(event);
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.checkout_search = None;
                    break;
                }
            }
        }

        let query_changed = self.modal.query() != self.last_section_query;
        if query_changed {
            self.last_section_query.clear();
            self.last_section_query.push_str(self.modal.query());
            needs_rebuild = true;
        }

        let trimmed = self.modal.query().trim();
        if !trimmed.is_empty() && !is_workspace_path_query(trimmed, &self.checkouts, None) {
            let repaint = self.repaint_ctx.clone().unwrap_or_else(|| ctx.clone());
            self.github.ensure_github_started(&self.checkouts, Some(repaint));
        }

        if self.modal.query() != self.last_query_sent
            && self.last_query_time.elapsed().as_millis() >= u128::from(DEBOUNCE_MS)
        {
            self.last_query_sent.clear();
            self.last_query_sent.push_str(self.modal.query());
            self.last_query_time = Instant::now();
            let repaint = self.repaint_ctx.clone().unwrap_or_else(|| ctx.clone());
            self.candidate_rx = Some(spawn_folder_candidates(self.modal.query().to_string(), Some(repaint)));
        }

        if needs_rebuild {
            self.rebuild_sections_preserving_selection(!query_changed);
        }
    }

    pub(super) fn apply_checkout_event(&mut self, event: CheckoutSearchEvent) {
        match event {
            CheckoutSearchEvent::Batch(batch) => {
                for incoming in batch {
                    let id = lexical_folder_identity(&incoming.path);
                    if !self
                        .checkouts
                        .iter()
                        .any(|existing| lexical_folder_identity(&existing.path) == id)
                    {
                        self.checkouts.push(incoming);
                    }
                }
            }
            CheckoutSearchEvent::Done(result) => {
                self.checkouts.clone_from(&result.checkouts);
                self.completed_checkout_search = Some(result);
                self.checkout_search = None;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn rebuild_sections(&mut self) {
        self.rebuild_sections_preserving_selection(false);
    }

    pub(super) fn rebuild_sections_preserving_selection(&mut self, preserve_selected: bool) {
        let selected_key = preserve_selected
            .then(|| self.section_row(self.modal.selected_index()))
            .flatten()
            .map(selected_row_key);
        let local_sections = build_workspace_picker_sections(
            self.modal.query(),
            &self.recents,
            &self.checkouts,
            &self.folder_candidates,
            &self.open_directories,
            current_unix_secs(),
        );
        let home = dir_search::expand_tilde("~");
        let github_status = self.github.section_status();
        self.sections = build_workspace_sections(
            self.modal.query(),
            local_sections,
            &self.recents,
            &self.checkouts,
            self.github.repos(),
            &github_status,
            Some(home.as_path()),
        );
        if let Some(target_key) = selected_key
            && let Some(new_index) = self.find_section_row_index(&target_key)
        {
            self.modal.set_selected_index(new_index);
            return;
        }
        if preserve_selected {
            self.modal.clamp_selected(self.section_row_count());
        } else {
            self.modal.reset_selected();
        }
    }

    fn find_section_row_index(&self, target_key: &SelectedRowKey) -> Option<usize> {
        let mut flat_index = 0;
        for section in &self.sections {
            for row in &section.rows {
                if selected_row_key(row) == *target_key {
                    return Some(flat_index);
                }
                flat_index += 1;
            }
        }
        None
    }

    fn section_row_count(&self) -> usize {
        self.sections.iter().map(|section| section.rows.len()).sum()
    }

    fn section_row(&self, flat_index: usize) -> Option<&WorkspaceRow> {
        let mut remaining = flat_index;
        for section in &self.sections {
            if remaining < section.rows.len() {
                return section.rows.get(remaining);
            }
            remaining -= section.rows.len();
        }
        None
    }

    fn complete_selection(&mut self) {
        let selected_path = if self.workspace_mode {
            match self.section_row(self.modal.selected_index()) {
                Some(WorkspaceRow::Local(row)) => Some(row.path().to_path_buf()),
                Some(WorkspaceRow::GitHub(_) | WorkspaceRow::HomeGitHub(_) | WorkspaceRow::PastedClone(_)) | None => {
                    None
                }
            }
        } else {
            self.results.get(self.modal.selected_index()).cloned()
        };
        let Some(path) = selected_path else {
            return;
        };

        self.modal.set_query(format!("{}/", dir_search::abbreviate_home(&path)));
        self.last_query_time = Instant::now();
    }

    pub(super) fn confirm_selection(&mut self) -> DirPickerAction {
        self.confirm_selection_with_ctx(None)
    }

    fn confirm_selection_with_ctx(&mut self, ctx: Option<&Context>) -> DirPickerAction {
        if let Some(home) = &self.home_browse {
            return match home.confirm_without_ctx(&self.modal) {
                HomePickerOutcome::None => DirPickerAction::None,
                HomePickerOutcome::Cancelled | HomePickerOutcome::RemoteCloneDone { .. } => DirPickerAction::Cancelled,
                HomePickerOutcome::Selected(path) => self.select(path),
            };
        }

        if self.workspace_mode
            && let Some(row) = self.section_row(self.modal.selected_index()).cloned()
        {
            match row {
                WorkspaceRow::GitHub(repo) => {
                    self.enter_clone_step(repo.source, ctx);
                    return DirPickerAction::None;
                }
                WorkspaceRow::PastedClone(pasted) => {
                    self.enter_clone_step(pasted.source, ctx);
                    return DirPickerAction::None;
                }
                WorkspaceRow::Local(_) | WorkspaceRow::HomeGitHub(_) => {}
            }
        }

        let is_path_mode = !self.workspace_mode
            || self.sections.first().is_some_and(|section| section.label.is_none())
            || self.sections.is_empty();
        if is_path_mode
            && let Some(typed) = dir_search::resolve_query_path(self.modal.query()).filter(|path| path.is_dir())
        {
            return self.select(Some(typed));
        }

        if self.workspace_mode {
            if let Some(WorkspaceRow::Local(row)) = self.section_row(self.modal.selected_index()) {
                let path = row.path().to_path_buf();
                return self.select(Some(path));
            }
        } else if let Some(path) = self.results.get(self.modal.selected_index()).cloned() {
            return self.select(Some(path));
        }

        if self.modal.query().is_empty() {
            return self.select(None);
        }

        DirPickerAction::None
    }

    fn take_purpose(&mut self) -> Option<DirPickerPurpose> {
        self.selected_purpose.take()
    }

    fn select(&mut self, path: Option<PathBuf>) -> DirPickerAction {
        match self.take_purpose() {
            Some(purpose) => DirPickerAction::Selected(path, Box::new(purpose)),
            None => DirPickerAction::Cancelled,
        }
    }
}

fn spawn_folder_candidates(query: String, repaint_ctx: Option<Context>) -> mpsc::Receiver<Vec<FolderCandidate>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let candidates = dir_search::lookup(&query)
            .into_iter()
            .map(|path| {
                let is_project = has_project_marker(&path);
                FolderCandidate { path, is_project }
            })
            .collect();
        let _ = tx.send(candidates);
        if let Some(ctx) = repaint_ctx {
            ctx.request_repaint();
        }
    });
    rx
}

fn has_project_marker(path: &Path) -> bool {
    path.join(".git").exists() || path.join("Cargo.toml").exists() || path.join("package.json").exists()
}

fn render_result_row(ui: &mut egui::Ui, width: f32, index: usize, path: &Path, is_selected: bool) -> bool {
    let display = dir_search::abbreviate_home(path);
    let is_project = has_project_marker(path);

    let row_rect = ui.allocate_space(Vec2::new(width, ROW_HEIGHT)).1;
    let mut clicked = false;

    if is_selected {
        ui.painter_at(row_rect).rect_filled(
            row_rect,
            CornerRadius::same(8),
            theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
        );
    } else {
        let hover = ui
            .interact(row_rect, ui.make_persistent_id(("dir_hover", index)), Sense::hover())
            .hovered();
        if hover {
            ui.painter_at(row_rect).rect_filled(
                row_rect,
                CornerRadius::same(8),
                theme::alpha(theme::PANEL_BG_ALT(), 160),
            );
        }
    }

    let click = ui.interact(row_rect, ui.make_persistent_id(("dir_click", index)), Sense::click());
    if click.clicked() {
        clicked = true;
    }

    let text_y = row_rect.center().y;
    if is_project {
        ui.painter_at(row_rect)
            .circle_filled(Pos2::new(row_rect.min.x + 14.0, text_y), 3.0, theme::ACCENT());
    }

    let (dir_part, name_part) = split_path_display(&display);
    let text_x = row_rect.min.x + 26.0;

    if dir_part.is_empty() {
        ui.painter_at(row_rect).text(
            Pos2::new(text_x, text_y),
            egui::Align2::LEFT_CENTER,
            &display,
            egui::FontId::monospace(12.5),
            if is_selected { theme::FG() } else { theme::FG_SOFT() },
        );
    } else {
        let dir_end = ui.painter_at(row_rect).text(
            Pos2::new(text_x, text_y),
            egui::Align2::LEFT_CENTER,
            &dir_part,
            egui::FontId::monospace(12.5),
            theme::FG_DIM(),
        );
        ui.painter_at(row_rect).text(
            Pos2::new(dir_end.max.x, text_y),
            egui::Align2::LEFT_CENTER,
            &name_part,
            egui::FontId::monospace(12.5),
            if is_selected { theme::FG() } else { theme::FG_SOFT() },
        );
    }

    clicked
}

#[derive(PartialEq, Eq)]
enum SelectedRowKey {
    Local(PathBuf),
    GitHub(String),
    PastedClone(String),
}

fn selected_row_key(row: &WorkspaceRow) -> SelectedRowKey {
    match row {
        WorkspaceRow::Local(local) => SelectedRowKey::Local(lexical_folder_identity(local.path())),
        WorkspaceRow::GitHub(repo) => SelectedRowKey::GitHub(repo.owner_repo.clone()),
        WorkspaceRow::HomeGitHub(repo) => SelectedRowKey::GitHub(repo.owner_repo.clone()),
        WorkspaceRow::PastedClone(pasted) => SelectedRowKey::PastedClone(pasted.owner_repo.clone()),
    }
}

pub(super) fn seed_query(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };

    let mut query = dir_search::abbreviate_home(path);
    if !query.ends_with('/') {
        query.push('/');
    }
    query
}
