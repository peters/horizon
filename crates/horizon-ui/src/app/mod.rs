mod actions;
mod agent_updates;
mod answer_retries;
mod attention;
pub(crate) mod bootstrap;
mod browser_cleanup;
mod browser_close_requests;
mod browser_connectors;
mod browser_create_dispatch;
mod browser_create_failure;
mod browser_create_lifecycle;
mod browser_credentials_requests;
mod browser_duplicate;
mod browser_file_chooser;
mod browser_host_io;
mod browser_manifest_stamp;
mod browser_mirror_stamp;
mod browser_profile_requests;
mod browser_provider_catalog;
mod browser_provider_usage;
mod browser_recovery;
mod browser_remote_create;
mod browser_remote_credentials;
mod browser_remote_slots;
mod browser_request_claims;
mod browser_requests;
mod browser_route_requests;
mod browser_visibility_requests;
mod canvas;
mod canvas_backdrop;
mod canvas_drag;
mod canvas_gesture;
mod canvas_scroll;
#[cfg(target_os = "linux")]
mod casting;
mod conversation_attachment_stager;
mod conversation_composer;
mod detached_viewports;
mod device_mirror_status;
mod device_presentation;
mod device_request_pump;
mod device_requests;
mod device_reveal_wait;
#[cfg(test)]
mod device_tests;
mod file_drop;
mod file_drop_highlight;
mod frame_stats;
pub(crate) mod headless;
mod keep_running;
mod lifecycle;
mod machine_forwards;
mod machine_requests;
mod machine_watch;
mod minimap;
mod navigation_input;
mod notify;
mod notify_requests;
mod panel_chrome;
mod panel_restarts;
mod panel_starts;
mod panels;
mod persistence;
mod press_frame;
mod reconnect;
mod remote_hosts;
mod restart_drain;
mod restart_wake;
mod root_chrome;
mod root_viewport;
mod session;
mod session_manager;
mod session_pickup;
mod settings;
mod settings_io;
pub(crate) mod shortcut_inventory;
pub(crate) mod shortcuts;
mod sidebar;
mod ssh_upload;
mod startup_session;
mod sync;
mod sync_sim_requests;
#[cfg(test)]
mod test_support;
mod transcript_deletes;
mod undrawn;
pub(crate) mod util;
mod view;
mod view_restore;
mod welcome;
mod work_resume;
mod workspace;
mod workspace_destination;
mod yaml_highlight;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Vec2, ViewportId};
use horizon_core::{
    AgentSessionCatalog, AppShortcuts, AppearanceTheme, Board, CanvasViewState, Config, PanelId, PresetConfig,
    RemoteHostCatalog, ResolvedSession, RuntimeState, SessionLease, SessionStore, ShutdownProgress, StartupChooser,
    WindowConfig, WorkspaceId,
};

use self::browser_requests::BrowserCreateHostState;
use self::canvas::CanvasGridCache;
pub(crate) use self::device_request_pump::{
    BridgeApp, DEVICE_QUEUE_WAKE_PASS, DeviceRequestBridge, TERMINAL_WAKE_PASS, is_wake,
};
#[cfg(unix)]
pub(crate) use self::device_request_pump::{SIGNAL_SHUTDOWN_WAKE_PASS, wake_event};
pub(crate) use self::sync::AWAY_SUBSCRIBER_TIMING;
use super::command_palette::CommandPalette;
use super::command_registry::CommandEntry;
use super::dir_picker::{DirPicker, GitHubRepoCache};
use super::input;
use super::primary_selection::PrimarySelection;
use super::remote_hosts_overlay::RemoteHostsOverlay;
use super::search_overlay::SearchOverlay;
use super::terminal_widget::{TerminalGridCache, TerminalScrollState, TerminalSelectionDragState};
use super::theme;

const TOOLBAR_HEIGHT: f32 = 46.0;
const SIDEBAR_WIDTH: f32 = 210.0;
const PANEL_PADDING: f32 = horizon_core::PANEL_BODY_PADDING;
const PANEL_MIN_SIZE: [f32; 2] = [320.0, 220.0];
const WS_BG_PAD: f32 = 16.0;
const WS_TITLE_HEIGHT: f32 = 38.0;
const WS_EMPTY_SIZE: [f32; 2] = [304.0, 154.0];
const WS_LABEL_HEIGHT: f32 = 30.0;
const WS_LABEL_MIN_WIDTH: f32 = 110.0;
const WS_LABEL_MAX_WIDTH: f32 = 260.0;
const MINIMAP_MARGIN: f32 = 16.0;
const MINIMAP_PAD: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RenameEditAction {
    #[default]
    None,
    Commit,
    Cancel,
}

#[derive(Clone, Default)]
enum CanvasPanSpaceKeyState {
    #[default]
    Idle,
    Pending(Vec<input::TerminalInputEvent>),
    Consumed,
}

use self::frame_stats::FrameStats;
use self::panels::ArrangedPanelDrag;
use self::session::{StartupBootstrapFailure, StartupBootstrapOutcome};
use self::session_manager::RuntimeSessionManagerState;
use self::settings::SettingsEditor;
use self::settings_io::SettingsIo;

struct ActiveSession {
    session_id: String,
    lease: Option<SessionLease>,
    /// Answers of lease writes and removals queued on the session writer.
    lease_answers: Vec<Receiver<std::result::Result<(), String>>>,
    /// Whether the newest answer from the session writer confirmed the lease is
    /// in its file. A second start reads that file, so only then can it find
    /// and wake this window.
    lease_written: bool,
    last_lease_refresh: Option<Instant>,
    persistent: bool,
}

struct PendingSessionSwitch {
    shutdown_progress: ShutdownProgress,
    /// `None` after a timed-out browser teardown aborts the switch. The
    /// progress remains as a profile-lock guard until the driver exits.
    target: Option<ResolvedSession>,
}

struct StartupChooserState {
    chooser: StartupChooser,
    selected_session_id: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Default)]
struct DetachedCanvasInteractionState {
    is_panning: bool,
    middle_pan_active: bool,
    canvas_pan_input_claimed: bool,
    pending_space_pan_key: CanvasPanSpaceKeyState,
}

#[derive(Clone, Default)]
struct DetachedWorkspaceViewportState {
    window: WindowConfig,
    canvas_view: CanvasViewState,
    pan_target: Option<Vec2>,
    interaction: DetachedCanvasInteractionState,
    initial_fit_pending: bool,
    /// Fit the workspace into this window at the next render, as Fit Workspace does.
    pending_fit: bool,
    pending_device_reveal: Option<PanelId>,
    panel_screen_rects: HashMap<PanelId, Rect>,
    terminal_body_screen_rects: HashMap<PanelId, Rect>,
    panel_screen_order: Vec<PanelId>,
    canvas_backdrop_cache: canvas_backdrop::BackdropCache,
}

impl DetachedWorkspaceViewportState {
    fn new(window: WindowConfig) -> Self {
        Self {
            window,
            canvas_view: CanvasViewState::default(),
            pan_target: None,
            interaction: DetachedCanvasInteractionState::default(),
            initial_fit_pending: true,
            pending_fit: false,
            pending_device_reveal: None,
            panel_screen_rects: HashMap::new(),
            terminal_body_screen_rects: HashMap::new(),
            panel_screen_order: Vec::new(),
            canvas_backdrop_cache: canvas_backdrop::BackdropCache::default(),
        }
    }
}

/// Per-panel UI caches that survive across frames.
#[derive(Default)]
pub struct PanelRenderCaches {
    device_request_poll: Option<Instant>,
    pending_device_reveal: Option<device_requests::PendingDeviceReveal>,
    awaiting_device_reveals: Vec<device_reveal_wait::AwaitingDeviceReveal>,
    pub(crate) terminal_grid_cache: HashMap<PanelId, TerminalGridCache>,
    pub(crate) terminal_scroll_state: HashMap<PanelId, TerminalScrollState>,
    pub(crate) conversation_views: HashMap<PanelId, crate::conversation_view::ConversationView>,
    pub(crate) conversation_finds: HashMap<PanelId, panels::ConversationFindState>,
    pub(crate) conversation_composers: HashMap<PanelId, crate::conversation_composer::ComposerWidgetState>,
    pub(crate) conversation_image_caches: HashMap<PanelId, panels::PanelConversationImageCache>,
    pub(crate) composer_attachment_image_caches: HashMap<PanelId, panels::PanelComposerAttachmentImageCache>,
    pub(crate) conversation_frame_index: u64,
    pub(crate) browser_ui_state: HashMap<PanelId, crate::browser_widget::BrowserUiState>,
    pub(crate) device_ui_state: HashMap<PanelId, crate::device_widget::DeviceUiState>,
    pub(in crate::app) brief_galleys: panels::PanelBriefGalleyCache,
    pub(in crate::app) view_toggle_galleys: panel_chrome::ViewToggleGalleyCache,
    pub(in crate::app) head_label_widths: panel_chrome::HeadLabelWidths,
    pub(in crate::app) text_size_widths: panel_chrome::TextSizeLabelWidthCache,
    pub(in crate::app) open_text_size_menu: Option<panel_chrome::OpenTextSizeMenu>,
}

#[allow(clippy::struct_excessive_bools)]
pub struct HorizonApp {
    #[cfg(target_os = "linux")]
    casting: casting::CastState,
    board: Board,
    panels_to_close: Vec<PanelId>,
    panels_to_restart: Vec<PanelId>,
    workspace_assignments: Vec<(PanelId, WorkspaceId)>,
    workspace_creates: Vec<PanelId>,
    appearance_theme: AppearanceTheme,
    resolved_theme: theme::ResolvedTheme,
    theme_applied: bool,
    canvas_view: CanvasViewState,
    pan_target: Option<Vec2>,
    is_panning: bool,
    middle_pan_active: bool,
    canvas_pan_input_claimed: bool,
    arranged_panel_drag: Option<ArrangedPanelDrag>,
    pending_space_pan_key: CanvasPanSpaceKeyState,
    observed_keyboard_inputs: input::ObservedKeyboardInputs,
    ime_commit_normalizer: input::ImeCommitNormalizer,
    frame_keyboard_events: HashMap<ViewportId, Vec<input::FrameKeyEvent>>,
    terminal_keyboard_events: Vec<input::TerminalInputEvent>,
    panel_screen_rects: HashMap<PanelId, Rect>,
    #[cfg(target_os = "linux")]
    panel_cast_slots: HashMap<PanelId, panel_chrome::CastButtonSlot>,
    terminal_body_screen_rects: HashMap<PanelId, Rect>,
    panel_screen_order: Vec<PanelId>,
    panel_render_order: Vec<(PanelId, usize)>,
    workspace_colors: Vec<(WorkspaceId, Color32)>,
    primary_selection: PrimarySelection,
    clipboard_images: crate::clipboard_image::ClipboardImages,
    pasted_path_checker: crate::pasted_path_check::PastedPathChecker,
    deferred_paste_input: HashMap<PanelId, Vec<input::TerminalInputEvent>>,
    terminal_selection_drag: TerminalSelectionDragState,
    panel_render_caches: PanelRenderCaches,
    /// The Device requests a claim took, and the answers the host owes for
    /// them. It lives here, not in the render caches: a session switch resets
    /// those, but the answers to the old board's requests must still be
    /// written, and an answer that is in flight must not lose its count.
    pub(in crate::app) device_claim: device_requests::claim::DeviceClaimState,
    /// Claimed `machine` MCP requests, background catalog/file jobs, and pending answers.
    pub(in crate::app) machine_claim: machine_requests::MachineClaimState,
    /// Claimed `browser_profile` MCP requests, background profile jobs, and pending answers.
    pub(in crate::app) browser_profile_claim: browser_profile_requests::BrowserProfileClaimState,
    pub(in crate::app) browser_route_claim: browser_route_requests::BrowserRouteClaimState,
    pub(in crate::app) browser_credentials_claim: browser_credentials_requests::BrowserCredentialsClaimState,
    pub(in crate::app) sync_sim_claim: sync_sim_requests::SyncSimClaimState,
    pub(in crate::app) notify_claim: notify_requests::NotifyClaimState,
    canvas_grid_cache: CanvasGridCache,
    canvas_backdrop_cache: canvas_backdrop::BackdropCache,
    frame_stats: FrameStats,
    /// Shared callback asking this window for frames or undrawn passes on terminal events.
    output_wake: horizon_core::OutputWake,
    /// Frame tracking for `App::logic` passes that run when the window draws no frame.
    undrawn: undrawn::Undrawn,
    notifications: notify::Notifications,
    workspace_screen_rects: Vec<(WorkspaceId, Rect)>,
    fullscreen_panel: Option<PanelId>,
    held_navigation_keys: Vec<horizon_core::ShortcutBinding>,
    sidebar_visible: bool,
    sidebar_drag_workspace: Option<WorkspaceId>,
    /// Cached sidebar status rows, refreshed at most once a second.
    sidebar_list: sidebar::ListCache,
    /// Per-run sidebar chrome state (workspace fold expansion and cached caption counts).
    sidebar_chrome: sidebar::SidebarChrome,
    /// Attention states of the agent panels, polled off the UI thread.
    attention: attention::AttentionState,
    minimap_visible: bool,
    hud_visible: bool,
    renaming_workspace: Option<WorkspaceId>,
    rename_buffer: String,
    renaming_panel: Option<PanelId>,
    panel_rename_buffer: String,
    details_drawer: panels::DetailsDrawerState,
    pub(in crate::app) session_store: SessionStore,
    active_session: Option<ActiveSession>,
    startup_chooser: Option<StartupChooserState>,
    config_path: PathBuf,
    transcript_root: Option<PathBuf>,
    template_config: Config,
    shortcuts: AppShortcuts,
    presets: Vec<PresetConfig>,
    window_config: WindowConfig,
    detached_workspaces: BTreeMap<String, DetachedWorkspaceViewportState>,
    pending_detached_reattach: BTreeSet<String>,
    pending_detached_window_position_restore: BTreeSet<String>,
    session_catalog: AgentSessionCatalog,
    session_pickup: session_pickup::SessionPickup,
    welcome: welcome::WelcomeCache,
    startup_receiver: Option<Receiver<StartupBootstrapOutcome>>,
    pending_startup_runtime_state: Option<RuntimeState>,
    pending_startup_runtime_state_changed: bool,
    startup_bootstrap_failure: Option<StartupBootstrapFailure>,
    session_catalog_refresh: session::SessionCatalogRefreshState,
    saved_session_deletion: panels::SavedSessionDeletionState,
    remote_hosts_overlay: Option<RemoteHostsOverlay>,
    remote_hosts_catalog: RemoteHostCatalog,
    remote_hosts_refresh_rx: Option<Receiver<horizon_core::Result<RemoteHostCatalog>>>,
    remote_hosts_refresh_in_flight: bool,
    remote_hosts_last_refresh: Option<Instant>,
    allowed_desktops: remote_hosts::AllowedDesktops,
    machine_forwards: machine_forwards::MachinePortForwardsController,
    machine_watch: machine_watch::MachineWatchController,
    sync: sync::SyncController,
    device_mirror_status: device_mirror_status::DeviceMirrorSnapshot,
    reconnects: reconnect::ReconnectWaits,
    panel_restarts: panel_restarts::PanelRestarts,
    panel_starts: panel_starts::PanelStarts,
    pub(in crate::app) session_kills: Vec<horizon_core::SessionKill>,
    last_panel_output_at: Option<Instant>,
    browser_create_host: BrowserCreateHostState,
    settings: Option<SettingsEditor>,
    remote_desktop: settings::RemoteDesktop,
    /// Saves and reloads of the settings, which never run on the UI thread.
    settings_io: SettingsIo,
    /// A reload is in flight, so the window does not ask for another one.
    /// Identifier of the in-flight reload request, so only one reload runs at a
    /// time and replies clear the matching request.
    pending_reload_request: Option<u64>,
    /// Session-only and OS-store provider credentials for remote browser targets.
    remote_browser_credentials: horizon_core::remote_browser_credential::CredentialWorkbench,
    /// Local named-secret store worker and presence cache for Settings and agent launches.
    named_secrets: horizon_core::named_secrets::NamedSecretWorkbench,
    session_manager: Option<RuntimeSessionManagerState>,
    canvas_gesture: canvas_gesture::CanvasGesture,
    press_frame: press_frame::PressFrame,
    pending_preset_pick: Option<(Option<WorkspaceId>, [f32; 2], std::time::Instant)>,
    dir_picker: Option<DirPicker>,
    recent_folders: horizon_core::recent_folders::RecentFoldersWorker,
    checkout_cache: horizon_core::dir_search::CheckoutCache,
    github_repo_cache: GitHubRepoCache,
    command_palette: Option<CommandPalette>,
    search_overlay: Option<SearchOverlay>,
    action_commands_cache: Vec<CommandEntry>,
    runtime_dirty_since: Option<Instant>,
    startup_workspace_organization_pending: bool,
    startup_selection_restored: bool,
    initial_pan_done: bool,
    view_restore: view_restore::ViewRestoreState,
    root_viewport_stabilizer: Option<root_viewport::RootViewportStabilizer>,
    macos_zoom: Option<(Rect, bool)>,
    file_hover_positions: HashMap<ViewportId, Pos2>,
    file_drop_highlight: Option<file_drop::FileDropHighlight>,
    ssh_upload_flow: Option<ssh_upload::SshUploadFlow>,
    ssh_upload_destinations: HashMap<String, String>,
    config_last_mtime: Option<std::time::SystemTime>,
    config_last_check: Option<Instant>,
    shutdown_progress: Option<ShutdownProgress>,
    pending_session_switch: Option<PendingSessionSwitch>,
    exit_cleanup_complete: bool,
    /// When the exit stops waiting for the session writer.
    exit_save_deadline: Option<Instant>,
    /// Transcripts whose delete runs on the coordination worker, so a panel
    /// that comes back with the same local id keeps its own.
    transcript_deletes: transcript_deletes::PendingTranscriptDeletes,
    /// State for main-window close confirmation and hidden keep-running mode.
    keep_running: keep_running::KeepRunning,
    /// Background worker for reading, claiming, and answering window-wake files.
    window_wake: keep_running::WindowWakeWorker,
    /// Workspace awaiting over-window confirmation before closing all its panels.
    pending_close_workspace_panels: Option<WorkspaceId>,
    /// The planned restart of a windowless home, when `horizon home run` hosts this app.
    restart_drain: Option<restart_drain::RestartDrainLink>,
    /// The agent panels that a windowless home wakes after a planned restart.
    restart_wake: Option<restart_wake::RestartWake>,
    /// The panels of the wake list whose relaunched Claude program may carry
    /// the wake prompt as its seed. Each start takes its panel out.
    restart_seed_wake: Option<restart_wake::SeedWake>,
    /// Delayed trailing Enter writes for local prompt approvals and replies.
    pending_prompt_submits: Vec<(PanelId, Instant, Vec<u8>)>,
    /// The restarts of idle agent panels whose agent program was updated.
    agent_updates: agent_updates::AgentUpdateRestarts,
    /// Shared background worker for conversation document builds (starts lazily on first request).
    conversation_worker: horizon_core::ConversationWorker,
    /// Shared background worker for conversation find match counting (starts lazily on first request).
    conversation_find_worker: horizon_core::ConversationFindWorker,
    /// Shared background worker for conversation image probing, decoding, and asset open checks
    /// (starts lazily on first embed request).
    conversation_image_worker: horizon_core::conversation_assets::ConversationImageWorker,
    /// Opener invoked on the image worker thread after a clicked embed passes asset resolution.
    conversation_embed_opener: panels::ConversationEmbedOpener,
    /// Cached repaint hook handed to panel conversation sources so new documents wake the UI.
    conversation_repaint_hook: Option<horizon_core::RepaintHook>,
    /// Delayed trailing Enter writes for conversation composer submissions.
    delayed_composer_writes: horizon_core::DelayedTerminalWrites,
    /// Per-panel drain pacing state for the shared home message queue.
    home_queue_drains: conversation_composer::HomeQueueDrainer,
    /// The agents that take their waiting messages between two steps.
    message_pickups: conversation_composer::MessagePickups,
    /// Per-panel Stop restored-prompt recovery state shared with `horizon-core`.
    stop_prompt_recoveries: std::collections::HashMap<PanelId, horizon_core::StopPromptRecovery>,
    /// Panels whose agent got the command of **Clear context** and has no result yet.
    pending_clears: std::collections::HashMap<PanelId, conversation_composer::PendingClear>,
    /// Off-UI-thread attachment validator for dropped and picked composer files.
    composer_attachments: conversation_composer::ComposerAttachmentStager,
    /// Active in-app file picker modal opened by a panel's conversation composer.
    composer_file_picker: Option<conversation_composer::ComposerFilePicker>,
}

fn resolve_shortcuts(config: &Config) -> AppShortcuts {
    match config.shortcuts.resolve() {
        Ok(shortcuts) => shortcuts,
        Err(error) => {
            tracing::error!("invalid shortcut config loaded at runtime: {error}");
            AppShortcuts::default()
        }
    }
}

/// Emit a structured warning when a UI frame, panel creation, or runtime
/// snapshot exceeds this latency threshold so main-thread stalls pinpoint their
/// phase in logs with zero fast-path allocations.
pub(super) const SLOW_OPERATION_WARN_THRESHOLD: Duration = Duration::from_millis(100);

impl HorizonApp {
    #[profiling::function]
    fn update_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let now = Instant::now();
        self.frame_stats.record_frame(now, ctx.requested_repaint_last_pass());
        self.remote_browser_credentials.poll();
        if self.remote_browser_credentials.is_busy() {
            // Worker answers arrive off-thread; keep frames coming until the
            // store has opened and every probe or write has reported.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.named_secrets.poll();
        if self.named_secrets.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.settings.is_some() {
            self.named_secrets.refresh_if_stale();
        }
        if let Some(delay) = self.frame_stats.idle_refresh_after(now) {
            ctx.request_repaint_after(delay);
        }
        self.exit_on_close_request(ctx);
        self.poll_window_wake(ctx, false);
        // Also while the board is torn down, so every claimed request is
        // answered; a finished job wakes this context to apply its outcome.
        self.browser_create_host.io.wake_with(ctx);
        self.apply_browser_host_io();
        self.apply_settings_io();
        self.remote_desktop.poll(ctx);

        if self.shutdown_progress.is_some() {
            self.render_shutdown_overlay(ui);
            self.poll_shutdown_progress();
            return;
        }

        let switching_session = self.poll_session_switch(ctx);
        if switching_session {
            self.refresh_active_session_lease();
            self.poll_lease_answers();
            self.render_session_switch_overlay(ui);
            return;
        }

        if !self.prepare_frame(ui) {
            return;
        }

        if self.startup_chooser.is_some() {
            self.render_startup_chooser(ui);
            return;
        }

        let block_root_interaction = self.root_viewport_stabilization_blocks_interaction();
        let viewport = self.poll_root_viewport_stabilizer(ctx);
        if block_root_interaction {
            self.suppress_root_viewport_interaction(ctx);
        }

        let frame_start = Instant::now();
        let (workspace_count_before, panel_count_before) = (self.board.workspaces.len(), self.board.panels.len());
        self.undrawn.note_frame(ctx);
        let had_panel_output = self.process_frame_inputs(ctx);
        let sync_activity = self.poll_sync(ctx, had_panel_output);
        let inputs_done = Instant::now();
        self.apply_panel_transitions(ctx);
        self.poll_agent_updates(ctx, agent_updates::UpdateHost::Window);
        self.queue_panel_starts();
        self.normalize_workspace_state(ctx);
        self.apply_pending_workspace_changes();
        // The restored board must be normalized and include queued changes
        // before its one-shot layout and initial viewport are finalized.
        if viewport == root_viewport::RootViewport::MaximizedLaunch
            && self.startup_workspace_organization_pending
            && self.sync.is_local_board_mode()
        {
            self.tidy_maximized_startup(ctx);
        } else if viewport != root_viewport::RootViewport::Waiting {
            let organization_was_requested = self.startup_workspace_organization_pending;
            let view_before_organization = self.canvas_view;
            let aligned_leftmost_workspace = self.apply_startup_workspace_organization(ctx);
            if !self.initial_pan_done {
                let preserve_restored_selection = organization_was_requested && self.startup_selection_restored;
                self.seed_initial_pan(ctx, aligned_leftmost_workspace, preserve_restored_selection);
            }
            // After the tidy, so that the saved view follows its workspace to the new place.
            self.apply_pending_local_view_restore(ctx, view_before_organization);
        }
        let transitions_done = Instant::now();
        self.render_active_view(ui, block_root_interaction);
        self.sync_browser_event_wakers();
        if block_root_interaction {
            Self::render_root_viewport_stabilizing_overlay(ctx);
        }
        let render_done = Instant::now();
        let active_frame = had_panel_output || sync_activity || self.reap_closed_sync_mirrors();
        self.finalize_frame(ctx, active_frame, workspace_count_before, panel_count_before);
        // Last, after every phase that can move or hide a panel this frame.
        self.restamp_browser_manifests_for_placement();
        let frame_end = Instant::now();
        let total = frame_end.saturating_duration_since(frame_start);
        crate::desktop_profile::phases([
            inputs_done - frame_start,
            transitions_done - inputs_done,
            render_done - transitions_done,
            frame_end - render_done,
        ]);
        if total >= SLOW_OPERATION_WARN_THRESHOLD {
            tracing::warn!(
                total_ms = total.as_millis(),
                inputs_ms = inputs_done.saturating_duration_since(frame_start).as_millis(),
                transitions_ms = transitions_done.saturating_duration_since(inputs_done).as_millis(),
                render_ms = render_done.saturating_duration_since(transitions_done).as_millis(),
                finalize_ms = frame_end.saturating_duration_since(render_done).as_millis(),
                panel_count = self.board.panels.len(),
                workspace_count = self.board.workspaces.len(),
                "slow UI frame"
            );
        }
    }
}

impl eframe::App for HorizonApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.logic_pass(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let start = crate::desktop_profile::begin_ui();
        if cfg!(target_os = "macos") {
            self.observe_macos_zoom(ui.ctx(), frame);
        }
        self.panel_render_caches.conversation_frame_index =
            self.panel_render_caches.conversation_frame_index.saturating_add(1);
        for state in self.panel_render_caches.device_ui_state.values_mut() {
            state.begin_frame();
        }
        self.update_ui(ui);
        self.remote_desktop
            .show_status(ui.ctx(), self.settings.as_ref().and_then(|editor| editor.panel_rect));
        self.render_saved_session_deletion_notice(ui.ctx());
        self.render_sync_notice(ui.ctx());
        self.render_home_file_preview(ui.ctx());
        #[cfg(target_os = "linux")]
        self.cast_frame(ui.ctx());
        self.record_root_device_presentation(ui.ctx());
        // Immediate detached viewports have finished too. Reconcile once, even
        // when startup or session-switch overlays bypass panel rendering.
        for state in self.panel_render_caches.device_ui_state.values_mut() {
            state.finish_frame(ui.ctx());
        }
        self.reconcile_conversation_views();
        self.reconcile_conversation_image_caches();
        self.reconcile_composer_attachment_image_caches();
        self.complete_settled_device_reveals(ui.ctx());
        crate::desktop_profile::finish_ui(start, self.board.panels.len());
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::bg_for(self.resolved_theme).to_normalized_gamma_f32()
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "linux")]
        {
            if self.observed_keyboard_inputs.native_context(ctx) {
                let publish_target = self.observed_keyboard_inputs.native_recipient_publisher();
                // Immediate child viewports bypass App::raw_input_hook. Publish
                // the recipient after each viewport has resolved widget focus.
                ctx.on_end_pass(
                    "native image paste recipient",
                    std::sync::Arc::new(move |ctx| {
                        let viewport = ctx.viewport_id();
                        let (target, draft) = ctx.data_mut(|data| {
                            let id = egui::Id::unique(("native_image_paste_target", viewport));
                            let target = data.get_temp::<(PanelId, egui::Id)>(id);
                            data.remove::<(PanelId, egui::Id)>(id);
                            let draft = data.remove_temp::<Option<PanelId>>(id).flatten();
                            (target, draft)
                        });
                        if ctx.input(|input| input.focused) {
                            let target = target
                                .filter(|(_, widget)| {
                                    ctx.memory(egui::Memory::focused)
                                        .is_none_or(|focused| focused == *widget)
                                })
                                .map(|(panel, _)| panel);
                            let scale = ctx.input(|input| input.viewport().native_pixels_per_point.unwrap_or(1.0));
                            publish_target(viewport, f64::from(scale), target, target.is_some() && target == draft);
                        }
                    }),
                );
            }
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::unique("native_wayland_input"),
                    self.observed_keyboard_inputs.is_wayland_backend(),
                )
            });
            self.handle_native_image_pastes(ctx);
        }
        self.apply_clipboard_image_pastes(ctx);
        self.apply_pasted_path_checks(ctx);
        if raw_input.viewport_id == egui::ViewportId::ROOT && self.press_frame.split(&mut raw_input.events) {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.filter_canvas_gesture(ctx, raw_input);
        let viewport_id = raw_input.viewport_id;
        self.ime_commit_normalizer.normalize(viewport_id, &mut raw_input.events);
        let frame_keyboard_events = self.observed_keyboard_inputs.take_frame_key_events(raw_input);
        if frame_keyboard_events.is_empty() {
            self.frame_keyboard_events.remove(&viewport_id);
        } else {
            self.frame_keyboard_events.insert(viewport_id, frame_keyboard_events);
        }
    }

    fn on_exit(&mut self) {
        self.close_dir_picker_for_exit();
        crate::desktop_profile::finish();
        self.abandon_device_reveals("Horizon is exiting");
        self.sync
            .shutdown_bounded(&mut self.board, Duration::from_millis(1_500));
        self.run_exit_cleanup();
        // macOS can leave Horizon running as a windowless app after eframe
        // has already torn down the viewport, so terminate explicitly.
        crate::plugin_install::exit_after_releasing_plugins(0);
    }
}

impl StartupChooserState {
    fn new(chooser: StartupChooser) -> Self {
        let selected_session_id = chooser.sessions.first().map(|session| session.session_id.clone());
        Self {
            chooser,
            selected_session_id,
            error: None,
        }
    }
}
