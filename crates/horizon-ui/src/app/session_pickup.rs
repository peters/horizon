//! **Pick up where you left off**: the sessions that the agent programs of this
//! computer already keep.
//!
//! The toolbar Menu opens **Recent agent sessions** in a modal window. It reads
//! one list that `horizon_core::session_pickup` builds on a worker thread: the
//! stores of the agent programs are files of other programs, so a UI frame
//! never reads, stats or parses one of them.
//!
//! A press of `Open` makes the workspace of the folder of the session, when the
//! board has none, and opens the panel of the preset of that program with the
//! working directory of the session and the resume of exactly that session. The
//! panel holds that session id as its binding from the first frame, which is
//! the rule of `docs/session-recovery.md`.
//!
//! A row that another program has open now opens only after a second
//! confirmation: two programs in one conversation is a known hazard.

pub(in crate::app) mod rows;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use egui::{Context, RichText, TextEdit, Vec2};
use horizon_core::{
    AgentSessionKey, PanelKind, PickupFolder, PickupList, PickupProgram, PickupRow, WorkspaceId, folder_identity,
    lexical_folder_identity,
};

use self::rows::{
    FOLDER_GAP, FilteredFolder, HEADER_GAP, PickupPress, ROW_GAP, ROW_HEIGHT, filter_groups, filtered_body_height,
    folder_header_height,
};
pub(in crate::app) use self::rows::{folder_name, open_all_rows, summary_line};
use super::HorizonApp;
use super::util::ask_modal;
use crate::theme;

/// The title of the section on the first start page.
pub(in crate::app) const SECTION_TITLE: &str = "Pick up where you left off";
/// The control on the first start page that opens the full list.
pub(in crate::app) const SHOW_ALL: &str = "Show all";
/// The title of the window that holds the full list.
pub(in crate::app) const WINDOW_TITLE: &str = "Recent agent sessions";
/// The row of the toolbar Menu that opens the full list.
pub(in crate::app) const MENU_TITLE: &str = "Recent agent sessions";
/// The one-line description of the Menu row.
pub(in crate::app) const MENU_DETAIL: &str = "Open a conversation that an agent already has on this computer";
/// The line of the window when the stores answer nothing.
pub(in crate::app) const EMPTY_LINE: &str =
    "No conversation of an agent program is on this computer. Open an agent panel, and its session stands here.";
/// The line of the window when every conversation of this computer has a panel.
pub(in crate::app) const EVERY_ONE_OPEN_LINE: &str = "Every conversation of this computer is open in a panel.";
/// The line of the window when the filter matches no row.
pub(in crate::app) const NO_MATCH_LINE: &str = "No conversation matches this filter.";
/// Placeholder text of the filter field inside the window.
const FILTER_HINT: &str = "Filter by title, folder or agent…";

/// What one read of the session stores needs: the home folder that holds them,
/// the programs of the settings, the sessions that an open panel already has,
/// and the workspace folders currently on the board.
struct PickupRequest {
    home: PathBuf,
    programs: Vec<PickupProgram>,
    open_panels: HashSet<AgentSessionKey>,
    workspace_folders: Vec<(WorkspaceId, PathBuf)>,
    wake: Context,
}

struct PickupAnswer {
    list: PickupList,
    resolved_workspaces: HashMap<WorkspaceId, (PathBuf, PathBuf)>,
}

/// The pickup of this window: its list, the worker read that fills it, and the
/// modal window that shows it.
#[derive(Default)]
pub(in crate::app) struct SessionPickup {
    list: PickupList,
    resolved_workspaces: HashMap<WorkspaceId, (PathBuf, PathBuf)>,
    /// Monotonic counter incremented whenever `list` or `resolved_workspaces` updates.
    version: u64,
    /// The read that a worker runs, so no frame reads a session store.
    pending: Option<Receiver<PickupAnswer>>,
    /// Whether the first start page or Threads view already asked for its initial store read.
    asked: bool,
    /// Another read was requested while `pending` was still running.
    refresh_queued: bool,
    /// Whether the modal window of the full list shows.
    window_open: bool,
    /// Live query narrowing the rows shown in the modal window.
    filter: String,
    /// The row that waits for the second confirmation because another program
    /// has its session open now.
    confirm: Option<AgentSessionKey>,
    /// Why a press opened nothing, in the words of the window.
    notice: Option<String>,
    /// A folder that stands in for the home of the person in tests.
    stores_home: Option<PathBuf>,
}

impl SessionPickup {
    /// The home folder of the person: the agent programs keep their stores
    /// there (`.claude`, `.codex`, `.pi`). It is NOT the home of Horizon, which
    /// holds the state of Horizon alone and no store of another program.
    fn stores_home(&self) -> Option<PathBuf> {
        self.stores_home.clone().or_else(horizon_core::user_home_dir)
    }

    /// Whether the modal window of the full list shows.
    pub(in crate::app) fn window_open(&self) -> bool {
        self.window_open
    }

    /// Whether an initial background store read has already been requested.
    pub(in crate::app) fn already_asked(&self) -> bool {
        self.asked
    }

    /// Whether a background store read is currently in flight.
    #[cfg(test)]
    pub(in crate::app) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Monotonic version of the cached [`PickupList`] and resolved workspace folders.
    pub(in crate::app) fn version(&self) -> u64 {
        self.version
    }

    /// The latest cached [`PickupList`] read on the worker thread.
    pub(in crate::app) fn list(&self) -> &PickupList {
        &self.list
    }

    /// Worker-resolved canonical identities for workspace folders.
    pub(in crate::app) fn resolved_workspaces(&self) -> &HashMap<WorkspaceId, (PathBuf, PathBuf)> {
        &self.resolved_workspaces
    }

    /// Current non-modal failure notice from the last session-open attempt, if any.
    pub(in crate::app) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Clears any non-modal session-open notice.
    pub(in crate::app) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// The rows of the first start page: the newest session of each of at most
    /// six folders.
    #[must_use]
    pub(in crate::app) fn first_page(&self) -> Vec<PickupFolder> {
        self.list.first_page()
    }

    /// Whether the row of `kind` and `session_id` waits for a second confirmation.
    pub(in crate::app) fn is_confirmed(&self, kind: PanelKind, session_id: &str) -> bool {
        self.confirm
            .as_ref()
            .is_some_and(|key| *key == AgentSessionKey::new(kind, session_id))
    }

    fn remove_opened(&mut self, kind: PanelKind, session_id: &str) {
        self.list.remove_session(kind, session_id);
        self.version = self.version.wrapping_add(1);
        if self.is_confirmed(kind, session_id) {
            self.confirm = None;
        }
    }

    /// Starts the read of the stores on a worker thread, or queues a follow-up
    /// read when one is already running.
    fn ask(&mut self, request: PickupRequest) -> bool {
        if self.pending.is_some() {
            self.refresh_queued = true;
            return false;
        }
        self.refresh_queued = false;
        let PickupRequest {
            home,
            programs,
            open_panels,
            workspace_folders,
            wake,
        } = request;
        let now = horizon_core::current_unix_millis();
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("agent-session-pickup".to_string())
            .spawn(move || {
                let list = horizon_core::session_pickup::load(&home, &programs, &open_panels, now);
                let resolved_workspaces = workspace_folders
                    .into_iter()
                    .map(|(id, cwd)| {
                        let resolved = folder_identity(&cwd);
                        (id, (cwd, resolved))
                    })
                    .collect();
                if sender
                    .send(PickupAnswer {
                        list,
                        resolved_workspaces,
                    })
                    .is_ok()
                {
                    wake.request_repaint();
                }
            });
        match spawned {
            Ok(_) => {
                self.pending = Some(receiver);
                true
            }
            Err(error) => {
                tracing::warn!("the read of the agent sessions did not start: {error}");
                false
            }
        }
    }

    /// Applies the answer of the worker, pruning any session that opened on the
    /// board while the read ran, and answers whether the pickup changed.
    fn poll(&mut self, open_panels: &HashSet<AgentSessionKey>) -> bool {
        let Some(receiver) = self.pending.as_ref() else {
            return false;
        };
        match receiver.try_recv() {
            Ok(mut answer) => {
                self.pending = None;
                answer.list.prune_open_panels(open_panels);
                self.list = answer.list;
                self.resolved_workspaces = answer.resolved_workspaces;
                self.version = self.version.wrapping_add(1);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                tracing::warn!("the read of the agent sessions ended without an answer");
                false
            }
        }
    }
}

#[cfg(test)]
impl SessionPickup {
    /// A pickup that already holds `list`, so a test shows rows without reading
    /// the stores of this computer.
    pub(super) fn with_list(list: PickupList) -> Self {
        Self {
            list,
            version: 1,
            asked: true,
            ..Self::default()
        }
    }

    /// A pickup that reads the stores of `home` in the place of the home of the
    /// person.
    pub(super) fn reading(home: PathBuf) -> Self {
        Self {
            stores_home: Some(home),
            ..Self::default()
        }
    }
}

impl HorizonApp {
    pub(in crate::app) fn open_panel_session_keys(&self) -> HashSet<AgentSessionKey> {
        self.board
            .panels
            .iter()
            .filter_map(|panel| horizon_core::Panel::session_id(panel).map(|id| AgentSessionKey::new(panel.kind, id)))
            .collect()
    }

    /// Applies any finished worker read of the local agent session stores, and
    /// starts a queued follow-up read when the board changed mid-scan.
    pub(in crate::app) fn poll_session_pickup(&mut self, ctx: &Context) -> bool {
        let sidebar_needs_pickup = self.sidebar_visible
            && (self.template_config.features.sidebar_view == horizon_core::SidebarView::Threads
                || (self.template_config.features.sidebar_view == horizon_core::SidebarView::Workspaces
                    && self.template_config.features.sidebar_workspace_order
                        == horizon_core::SidebarWorkspaceOrder::ByLastActivity));
        if !self.session_pickup.asked && (self.welcome_page_visible() || sidebar_needs_pickup) {
            self.session_pickup.asked = true;
            let _ = self.request_session_pickup(ctx);
        }
        if self.session_pickup.pending.is_none() {
            if self.session_pickup.refresh_queued {
                self.request_session_pickup(ctx);
            }
            return false;
        }
        let open_panels = self.open_panel_session_keys();
        let changed = self.session_pickup.poll(&open_panels);
        if self.session_pickup.pending.is_none() && self.session_pickup.refresh_queued {
            self.request_session_pickup(ctx);
        }
        changed
    }

    /// Asks a worker thread for a read of the session stores of this computer.
    pub(in crate::app) fn request_session_pickup(&mut self, ctx: &Context) -> bool {
        self.session_pickup.asked = true;
        let Some(home) = self.session_pickup.stores_home() else {
            return false;
        };
        let request = PickupRequest {
            home,
            programs: PickupProgram::from_presets(&self.presets),
            open_panels: self.open_panel_session_keys(),
            workspace_folders: self
                .board
                .workspaces
                .iter()
                .filter_map(|workspace| workspace.cwd.as_ref().map(|cwd| (workspace.id, cwd.clone())))
                .collect(),
            wake: ctx.clone(),
        };
        self.session_pickup.ask(request)
    }

    /// Opens the modal window of the full list, starting a fresh worker read.
    pub(in crate::app) fn show_recent_agent_sessions(&mut self, ctx: &Context) {
        self.session_pickup.window_open = true;
        self.session_pickup.filter.clear();
        self.session_pickup.notice = None;
        self.session_pickup.confirm = None;
        self.request_session_pickup(ctx);
    }

    /// Closes the modal window of the full list.
    pub(in crate::app) fn close_recent_agent_sessions(&mut self) {
        self.session_pickup.window_open = false;
        self.session_pickup.filter.clear();
        self.session_pickup.confirm = None;
    }

    /// Draws the modal window of the full list, with rows grouped by folder.
    pub(in crate::app) fn render_recent_agent_sessions(&mut self, ctx: &Context) {
        if !self.session_pickup.window_open {
            return;
        }
        let id = egui::Id::unique("recent_agent_sessions");
        let mut filter = self.session_pickup.filter.clone();
        let folders = self.session_pickup.list.folders();
        let open_in_panels = self.session_pickup.list.open_in_panels;
        let is_empty = self.session_pickup.list.is_empty();
        let notice = self.session_pickup.notice.clone();
        let mut painted = None;
        let mut close = false;

        let shown = ask_modal(id)
            .frame(
                egui::Frame::popup(&ctx.global_style())
                    .corner_radius(16.0)
                    .inner_margin(18.0)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG())),
            )
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 120.0).clamp(360.0, 620.0));
                ui.label(RichText::new(WINDOW_TITLE).size(20.0).strong().color(theme::FG()));
                ui.label(
                    RichText::new(summary_line(is_empty, folders))
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                );
                ui.add_space(10.0);
                if let Some(notice) = notice {
                    ui.label(RichText::new(notice).size(12.0).color(theme::PALETTE_RED()));
                    ui.add_space(8.0);
                }
                if folders.is_empty() {
                    let empty = if open_in_panels > 0 {
                        EVERY_ONE_OPEN_LINE
                    } else {
                        EMPTY_LINE
                    };
                    ui.label(RichText::new(empty).size(12.5).color(theme::FG_SOFT()));
                    ui.add_space(8.0);
                    if ui.add(super::util::chrome_button("Close")).clicked() {
                        close = true;
                    }
                    return;
                }

                ui.add(
                    TextEdit::singleline(&mut filter)
                        .id_salt("recent_agent_sessions_filter")
                        .hint_text(FILTER_HINT)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(10.0);

                let filtered = filter_groups(folders, &filter);
                if filtered.is_empty() {
                    ui.label(RichText::new(NO_MATCH_LINE).size(12.5).color(theme::FG_SOFT()));
                    return;
                }

                let allow_open_all = filter.trim().is_empty();
                let body_height = filtered_body_height(&filtered).min((ctx.content_rect().height() - 260.0).max(160.0));
                egui::ScrollArea::vertical()
                    .id_salt("recent_agent_sessions_scroll")
                    .max_height(body_height)
                    .min_scrolled_height(body_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        painted = self.paint_pickup_groups(ui, folders, &filtered, allow_open_all);
                    });
                ui.add_space(10.0);
                ui.label(
                    RichText::new("A session that another program has open asks once more before it opens here.")
                        .size(11.5)
                        .color(theme::FG_SOFT()),
                );
            });

        if filter != self.session_pickup.filter {
            self.session_pickup.filter = filter;
        }
        if shown.should_close() {
            close = true;
        }
        if let Some(press) = painted {
            self.apply_pickup_press(ctx, &press);
        }
        if close {
            self.close_recent_agent_sessions();
        }
    }

    /// Draws the visible folder groups and their matching rows, returning any
    /// press made in this frame.
    fn paint_pickup_groups(
        &self,
        ui: &mut egui::Ui,
        folders: &[PickupFolder],
        filtered: &[FilteredFolder],
        allow_open_all: bool,
    ) -> Option<PickupPress> {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (group_idx, group) in filtered.iter().enumerate() {
            let folder = &folders[group.folder_index];
            let width = ui.available_width();
            let (header, _) = ui.allocate_exact_size(Vec2::new(width, folder_header_height()), egui::Sense::hover());
            if let Some(choice) = rows::paint_folder_header(ui, header, folder, group.folder_index, allow_open_all) {
                return Some(choice);
            }
            ui.add_space(HEADER_GAP);
            for (pos, &row_index) in group.row_indices.iter().enumerate() {
                let row = &folder.rows[row_index];
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), egui::Sense::hover());
                let confirming = self.session_pickup.is_confirmed(row.kind, &row.session_id);
                if let Some(choice) = rows::paint_row(ui, rect, group.folder_index, row_index, row, None, confirming) {
                    return Some(choice);
                }
                if pos + 1 < group.row_indices.len() {
                    ui.add_space(ROW_GAP);
                }
            }
            ui.add_space(if group_idx + 1 < filtered.len() {
                FOLDER_GAP
            } else {
                2.0
            });
        }
        None
    }

    /// Handles a pickup press made on the first start page, surfacing any
    /// non-modal notice in the quiet notice pill/sidebar.
    pub(in crate::app) fn apply_welcome_pickup_press(&mut self, ctx: &Context, press: &PickupPress) {
        self.apply_pickup_press(ctx, press);
        if !self.session_pickup.window_open
            && let Some(notice) = self.session_pickup.notice.clone()
        {
            self.set_welcome_notice(ctx, notice);
        }
    }

    /// Opens the rows that the person pressed.
    pub(in crate::app) fn apply_pickup_press(&mut self, ctx: &Context, press: &PickupPress) {
        let folders = self.session_pickup.list.folders().to_vec();
        match press {
            PickupPress::ShowAll => self.show_recent_agent_sessions(ctx),
            PickupPress::Open { folder, row } => {
                let Some(folder) = folders.get(*folder) else {
                    return;
                };
                let Some(row) = folder.rows.get(*row) else {
                    return;
                };
                if !row.state.opens() {
                    self.session_pickup.notice = Some(format!(
                        "This session does not open: {}.",
                        row.state.says().unwrap_or("the state of the session is unknown")
                    ));
                    return;
                }
                if row.state.asks_first() && !self.session_pickup.is_confirmed(row.kind, &row.session_id) {
                    self.session_pickup.confirm = Some(AgentSessionKey::new(row.kind, row.session_id.clone()));
                    self.session_pickup.notice = Some(format!(
                        "{} has this conversation open now. Press Open anyway to open it here as well.",
                        row.kind.display_name()
                    ));
                    return;
                }
                let already_open = self.existing_agent_session_panel(row.kind, &row.session_id).is_some();
                let folder_path = folder.path.clone();
                if self.open_agent_session(ctx, &folder_path, row) || already_open {
                    self.session_pickup.notice = None;
                    self.close_recent_agent_sessions();
                }
            }
            PickupPress::OpenAll { folder } => {
                let Some(folder) = folders.get(*folder) else {
                    return;
                };
                let folder_path = folder.path.clone();
                let mut any_opened = false;
                for row in open_all_rows(folder) {
                    any_opened |= self.open_agent_session_without_refresh(ctx, &folder_path, &row);
                }
                if any_opened {
                    self.request_session_pickup(ctx);
                }
            }
        }
    }

    /// Opens the workspace of `folder` and the panel of `row` in it, then
    /// refreshes the pickup list on a worker thread.
    pub(in crate::app) fn open_agent_session(&mut self, ctx: &Context, folder: &Path, row: &PickupRow) -> bool {
        let opened = self.open_agent_session_without_refresh(ctx, folder, row);
        if opened {
            self.request_session_pickup(ctx);
        }
        opened
    }

    fn existing_agent_session_panel(
        &self,
        kind: PanelKind,
        session_id: &str,
    ) -> Option<(WorkspaceId, horizon_core::PanelId)> {
        self.board
            .panels
            .iter()
            .find(|panel| panel.kind == kind && horizon_core::Panel::session_id(panel) == Some(session_id))
            .map(|panel| (panel.workspace_id, panel.id))
    }

    fn open_agent_session_without_refresh(&mut self, ctx: &Context, folder: &Path, row: &PickupRow) -> bool {
        if let Some((workspace_id, panel_id)) = self.existing_agent_session_panel(row.kind, &row.session_id) {
            self.reveal_new_panel(ctx, workspace_id, panel_id);
            self.session_pickup.remove_opened(row.kind, &row.session_id);
            return false;
        }
        let Some(preset) = self.pickup_preset(row.kind) else {
            self.session_pickup.notice = Some(format!(
                "The settings hold no preset of {}. Add one in Settings, Presets.",
                row.kind.display_name()
            ));
            return false;
        };
        let options = row.panel_options(folder, &preset, &self.template_config.browser);
        let workspace_id = self.ensure_workspace_of_folder(ctx, folder);
        match self.create_panel_with_options(options, workspace_id) {
            Ok(panel_id) => {
                self.reveal_new_panel(ctx, workspace_id, panel_id);
                self.session_pickup.remove_opened(row.kind, &row.session_id);
                true
            }
            Err(error) => {
                self.session_pickup.notice = Some(format!("The panel did not open: {error}"));
                false
            }
        }
    }

    /// The preset of the settings that starts `kind`, in the order of the
    /// settings.
    fn pickup_preset(&self, kind: PanelKind) -> Option<horizon_core::PresetConfig> {
        self.presets
            .iter()
            .find(|preset| preset.kind == kind && horizon_core::session_pickup::reads_sessions(kind))
            .cloned()
    }

    /// The workspace of `folder`, made with the name of the folder when the board
    /// has none, and brought into the view.
    pub(in crate::app) fn ensure_workspace_of_folder(&mut self, ctx: &Context, folder: &Path) -> WorkspaceId {
        if let Some(workspace_id) = self.workspace_of_folder(folder) {
            self.board.focus_workspace(workspace_id);
            let _ = self.focus_workspace_visible(ctx, workspace_id, false);
            return workspace_id;
        }
        let name = folder_name(folder);
        let workspace_id = self.create_workspace_visible(ctx, &name);
        let normalized = lexical_folder_identity(folder);
        if let Some(workspace) = self.board.workspace_mut(workspace_id) {
            workspace.cwd = Some(folder.to_path_buf());
        }
        self.session_pickup
            .resolved_workspaces
            .insert(workspace_id, (folder.to_path_buf(), normalized));
        self.session_pickup.version = self.session_pickup.version.wrapping_add(1);
        self.board.focus_workspace(workspace_id);
        workspace_id
    }

    /// The workspace of `folder`, when the board has one.
    ///
    /// Compares worker-resolved identities and purely lexical identities, so no
    /// file-system call runs on the UI thread.
    #[must_use]
    pub(in crate::app) fn workspace_of_folder(&self, folder: &Path) -> Option<WorkspaceId> {
        let target = lexical_folder_identity(folder);
        self.board
            .workspaces
            .iter()
            .find(|workspace| {
                workspace.cwd.as_deref().is_some_and(|cwd| {
                    lexical_folder_identity(cwd) == target
                        || self
                            .session_pickup
                            .resolved_workspaces
                            .get(&workspace.id)
                            .is_some_and(|(raw, resolved)| raw == cwd && *resolved == target)
                })
            })
            .map(|workspace| workspace.id)
    }
}
