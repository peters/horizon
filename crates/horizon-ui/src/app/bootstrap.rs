//! Application construction, initial state and startup-only resource setup.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use egui::Context;
use horizon_core::named_secrets::{NamedSecretVault, NamedSecretWorkbench};
use horizon_core::remote_browser_credential::CredentialWorkbench;
use horizon_core::{
    AgentSessionCatalog, AppShortcuts, Board, CanvasViewState, Config, RemoteHostCatalog, SessionStore, StartupDecision,
};

use super::agent_updates::AgentUpdateRestarts;
use super::{
    BrowserCreateHostState, CanvasGridCache, CanvasPanSpaceKeyState, FrameStats, HorizonApp, PanelRenderCaches,
    StartupChooserState, resolve_shortcuts, util,
};
use crate::command_registry::{self, CommandEntry};
use crate::input;
use crate::primary_selection::PrimarySelection;
use crate::terminal_widget::TerminalSelectionDragState;
use crate::theme;

const FONT_INTER: &str = "inter";
const FONT_JETBRAINS_MONO: &str = "jetbrains-mono";
const FONT_NOTO_CJK: &str = "noto-sans-cjk-sc";
const FONT_NOTO_SYMBOLS: &str = "noto-sans-symbols-2";

struct AppBootstrap {
    config_path: PathBuf,
    session_store: SessionStore,
    observed_keyboard_inputs: input::ObservedKeyboardInputs,
    board: Board,
    resolved_theme: theme::ResolvedTheme,
    config_last_mtime: Option<std::time::SystemTime>,
    shortcuts: AppShortcuts,
    action_commands_cache: Vec<CommandEntry>,
    output_wake: horizon_core::OutputWake,
    undrawn: super::undrawn::Undrawn,
    remote_browser_credentials: CredentialWorkbench,
    named_secrets: NamedSecretWorkbench,
    settings_io: super::settings_io::SettingsIo,
}

impl HorizonApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: &Config,
        config_path: PathBuf,
        session_store: SessionStore,
        startup: StartupDecision,
        observed_keyboard_inputs: input::ObservedKeyboardInputs,
    ) -> Self {
        let resume_desktop = !cfg!(test) && matches!(startup, StartupDecision::Open { .. });
        let mut app = Self::new_with_egui_context(
            &cc.egui_ctx,
            config,
            config_path,
            session_store,
            startup,
            observed_keyboard_inputs,
        );
        // eframe creates the root hidden. X11 can ignore the builder request until
        // the first frame maps the window, before it processes viewport commands.
        #[cfg(target_os = "linux")]
        if config.features.start_maximized {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        app.notifications.use_desktop_sink();
        if resume_desktop {
            app.remote_desktop.resume(&cc.egui_ctx);
        }
        app
    }

    pub(super) fn new_with_egui_context(
        egui_ctx: &Context,
        config: &Config,
        config_path: PathBuf,
        session_store: SessionStore,
        startup: StartupDecision,
        observed_keyboard_inputs: input::ObservedKeyboardInputs,
    ) -> Self {
        let mut app = Self::new_after_restart(
            egui_ctx,
            config,
            config_path,
            session_store,
            startup,
            observed_keyboard_inputs,
            Vec::new(),
        );
        if config.features.start_maximized && app.startup_chooser.is_none() {
            app.wait_for_maximized_viewport();
        }
        app
    }

    /// Like [`Self::new_with_egui_context`], for a windowless home that starts
    /// after a planned restart. The restore can queue the first panel starts
    /// in this call, so the seed wake of `restart_seed_panels` is armed before
    /// the session opens.
    pub(super) fn new_after_restart(
        egui_ctx: &Context,
        config: &Config,
        config_path: PathBuf,
        session_store: SessionStore,
        startup: StartupDecision,
        observed_keyboard_inputs: input::ObservedKeyboardInputs,
        restart_seed_panels: Vec<String>,
    ) -> Self {
        let shortcuts = resolve_shortcuts(config);
        let action_commands_cache = command_registry::action_commands(
            &shortcuts,
            util::primary_shortcut_label(),
            config.features.conversation_view,
        );
        pin_chrome_to_native_display_scale(egui_ctx);
        egui_ctx.set_fonts(configure_fonts());
        egui_ctx.add_plugin(crate::zoomed_text::ZoomedText::default());
        let mut board = Board::new();
        let resolved_theme = theme::resolve_theme(config.appearance.theme, egui_ctx.system_theme());
        theme::set_theme(resolved_theme);

        let config_last_mtime = super::util::settings_mtime(&config_path);
        let undrawn = super::undrawn::Undrawn::default();
        let output_wake = undrawn.wake(egui_ctx);
        board.attach_output_wake(&output_wake);
        let remote_browser_credentials = spawn_remote_browser_credentials(config, egui_ctx);
        let named_secrets = spawn_named_secrets(config, session_store.home(), egui_ctx);
        let settings_io = super::settings_io::SettingsIo::with_context(egui_ctx);
        let home_root = session_store.home().root().to_path_buf();

        let bootstrap = AppBootstrap {
            config_path,
            session_store,
            observed_keyboard_inputs,
            board,
            resolved_theme,
            config_last_mtime,
            shortcuts,
            action_commands_cache,
            output_wake,
            undrawn,
            remote_browser_credentials,
            named_secrets,
            settings_io,
        };
        let mut app = Self::initial_state(config, bootstrap);
        if !cfg!(test) {
            app.message_pickups.serve(home_root, egui_ctx);
        }
        app.restart_seed_wake = super::restart_wake::SeedWake::armed(restart_seed_panels);
        app.restore_saved_session_deletion_notice();

        match startup {
            StartupDecision::Open { session, .. } => app.activate_persistent_session(&session),
            StartupDecision::Ephemeral { runtime_state } => app.activate_ephemeral_session(&runtime_state),
            StartupDecision::Choose(chooser) => app.startup_chooser = Some(StartupChooserState::new(chooser)),
        }

        app
    }

    #[rustfmt::skip]
    fn initial_state(
        config: &Config,
        AppBootstrap {
            config_path,
            session_store,
            observed_keyboard_inputs,
            board,
            resolved_theme,
            config_last_mtime,
            shortcuts,
            action_commands_cache,
            output_wake,
            undrawn,
            remote_browser_credentials,
            named_secrets,
            settings_io,
        }: AppBootstrap,
    ) -> Self {
        let attention = super::attention::AttentionState::new(session_store.home().root());
        Self {
            #[cfg(target_os = "linux")] casting: super::casting::CastState::new(session_store.home().root().join("cast-pairings")),
            board,
            panels_to_close: Vec::new(), panels_to_restart: Vec::new(),
            workspace_assignments: Vec::new(), workspace_creates: Vec::new(),
            appearance_theme: config.appearance.theme,
            resolved_theme,
            theme_applied: false,
            panel_screen_rects: HashMap::new(), #[cfg(target_os = "linux")] panel_cast_slots: HashMap::new(),
            panel_screen_order: Vec::new(),
            panel_render_order: Vec::new(),
            workspace_colors: Vec::new(),
            panel_render_caches: PanelRenderCaches::default(),
            device_claim: super::device_requests::claim::DeviceClaimState::default(),
            machine_claim: super::machine_requests::MachineClaimState::default(), browser_profile_claim: super::browser_profile_requests::BrowserProfileClaimState::default(), browser_route_claim: super::browser_route_requests::BrowserRouteClaimState::default(), browser_credentials_claim: super::browser_credentials_requests::BrowserCredentialsClaimState::default(), sync_sim_claim: super::sync_sim_requests::SyncSimClaimState::default(), notify_claim: super::notify_requests::NotifyClaimState::default(),
            canvas_grid_cache: CanvasGridCache::default(),
            canvas_backdrop_cache: super::canvas_backdrop::BackdropCache::default(),
            frame_stats: FrameStats::default(),
            output_wake, undrawn,
            notifications: super::notify::Notifications::default(),
            workspace_screen_rects: Vec::new(),
            fullscreen_panel: None, held_navigation_keys: Vec::new(),
            sidebar_visible: true,
            sidebar_drag_workspace: None,
            sidebar_list: super::sidebar::ListCache::default(),
            sidebar_chrome: super::sidebar::SidebarChrome::default(),
            attention,
            minimap_visible: true, hud_visible: false,
            renaming_workspace: None, rename_buffer: String::new(),
            renaming_panel: None, panel_rename_buffer: String::new(), details_drawer: super::panels::DetailsDrawerState::default(),
            session_store,
            active_session: None,
            startup_chooser: None,
            config_path,
            transcript_root: None,
            template_config: config.clone(),
            shortcuts,
            presets: config.resolved_presets(),
            window_config: config.window.clone(),
            detached_workspaces: BTreeMap::new(),
            pending_detached_reattach: BTreeSet::new(),
            pending_detached_window_position_restore: BTreeSet::new(),
            session_catalog: AgentSessionCatalog::default(),
            session_pickup: super::session_pickup::SessionPickup::default(),
            welcome: super::welcome::WelcomeCache::default(),
            startup_receiver: None,
            pending_startup_runtime_state: None,
            pending_startup_runtime_state_changed: false,
            startup_bootstrap_failure: None,
            session_catalog_refresh: super::session::SessionCatalogRefreshState::default(),
            saved_session_deletion: super::panels::SavedSessionDeletionState::default(),
            remote_hosts_overlay: None,
            remote_hosts_catalog: RemoteHostCatalog::default(),
            remote_hosts_refresh_rx: None,
            remote_hosts_refresh_in_flight: false, remote_hosts_last_refresh: None, allowed_desktops: super::remote_hosts::AllowedDesktops::default(),
            machine_forwards: super::machine_forwards::MachinePortForwardsController::default(), session_kills: Vec::new(),
            machine_watch: super::machine_watch::MachineWatchController::default(), sync: super::sync::SyncController::default(),
            device_mirror_status: super::device_mirror_status::DeviceMirrorSnapshot::default(), reconnects: super::reconnect::ReconnectWaits::default(), panel_restarts: super::panel_restarts::PanelRestarts::default(), panel_starts: super::panel_starts::PanelStarts::default(),
            last_panel_output_at: Some(Instant::now()), browser_create_host: BrowserCreateHostState::default(),
            settings: None, settings_io, remote_desktop: super::settings::RemoteDesktop::default(), pending_reload_request: None,
            remote_browser_credentials,
            named_secrets,
            session_manager: None,
            canvas_gesture: super::canvas_gesture::CanvasGesture::default(), pending_preset_pick: None,
            press_frame: super::press_frame::PressFrame::default(),
            dir_picker: None, recent_folders: horizon_core::recent_folders::RecentFoldersWorker::ephemeral(), checkout_cache: horizon_core::dir_search::CheckoutCache::new(), github_repo_cache: crate::dir_picker::GitHubRepoCache::new(), command_palette: None, search_overlay: None,
            action_commands_cache,
            runtime_dirty_since: None,
            startup_workspace_organization_pending: false,
            startup_selection_restored: false,
            initial_pan_done: false, view_restore: super::view_restore::ViewRestoreState::default(),
            root_viewport_stabilizer: None, macos_zoom: None,
            file_hover_positions: HashMap::new(),
            file_drop_highlight: None,
            ssh_upload_flow: None,
            ssh_upload_destinations: HashMap::new(),
            canvas_view: CanvasViewState::default(),
            pan_target: None,
            is_panning: false, middle_pan_active: false,
            canvas_pan_input_claimed: false, arranged_panel_drag: None,
            pending_space_pan_key: CanvasPanSpaceKeyState::Idle,
            observed_keyboard_inputs,
            ime_commit_normalizer: input::ImeCommitNormalizer::default(),
            frame_keyboard_events: HashMap::new(),
            terminal_keyboard_events: Vec::new(),
            terminal_body_screen_rects: HashMap::new(),
            primary_selection: PrimarySelection::new(),
            clipboard_images: crate::clipboard_image::ClipboardImages::new(), pasted_path_checker: crate::pasted_path_check::PastedPathChecker::new(), deferred_paste_input: HashMap::new(),
            terminal_selection_drag: TerminalSelectionDragState::default(),
            config_last_mtime,
            config_last_check: None,
            shutdown_progress: None,
            pending_session_switch: None, exit_cleanup_complete: false, pending_prompt_submits: Vec::new(),
            exit_save_deadline: None,
            transcript_deletes: super::transcript_deletes::PendingTranscriptDeletes::default(),
            keep_running: super::keep_running::KeepRunning::default(),
            window_wake: super::keep_running::WindowWakeWorker::default(),
            pending_close_workspace_panels: None, restart_drain: None, restart_wake: None, restart_seed_wake: None, agent_updates: AgentUpdateRestarts::default(), conversation_worker: horizon_core::ConversationWorker::new(), conversation_find_worker: horizon_core::ConversationFindWorker::new(), conversation_image_worker: horizon_core::conversation_assets::ConversationImageWorker::new(), conversation_embed_opener: super::panels::default_conversation_embed_opener(), conversation_repaint_hook: None, delayed_composer_writes: horizon_core::DelayedTerminalWrites::new(), home_queue_drains: super::conversation_composer::HomeQueueDrainer::new(), message_pickups: super::conversation_composer::MessagePickups::default(), stop_prompt_recoveries: std::collections::HashMap::new(), pending_clears: std::collections::HashMap::new(), composer_attachments: super::conversation_composer::ComposerAttachmentStager::new(), composer_file_picker: None,
        }
    }
}

fn spawn_remote_browser_credentials(config: &Config, egui_ctx: &Context) -> CredentialWorkbench {
    let ctx = egui_ctx.clone();
    let wake = Arc::new(move || ctx.request_repaint());
    let mut workbench = CredentialWorkbench::spawn_platform_with_wake(wake);
    workbench.load_environment_bindings(&config.browser.remote);
    workbench.track_remote_config(&config.browser.remote);
    workbench
}

fn spawn_named_secrets(config: &Config, home: &horizon_core::HorizonHome, egui_ctx: &Context) -> NamedSecretWorkbench {
    let vault = Arc::new(NamedSecretVault::from_home(home));
    let names = config.secrets.secret_names();
    let ctx = egui_ctx.clone();
    let wake = Arc::new(move || ctx.request_repaint());
    let mut workbench = NamedSecretWorkbench::spawn(vault, &names, Some(wake));
    if !names.is_empty() {
        workbench.restore_test_access(config.sync.effective_node_id());
    }
    workbench
}

pub(crate) fn configure_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();

    fonts.font_data.insert(
        FONT_INTER.to_owned(),
        crate::typeface::interface_face(include_bytes!("../../assets/fonts/InterVariable.ttf")).into(),
    );
    insert_font_data(
        &mut fonts,
        FONT_JETBRAINS_MONO,
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
    );
    // Keep JetBrains Mono as the metrics source for the terminal grid, then
    // fall back to broader Unicode coverage for glyphs it does not contain.
    insert_font_data(
        &mut fonts,
        FONT_NOTO_CJK,
        include_bytes!("../../assets/fonts/NotoSansCJKsc-Regular.otf"),
    );
    insert_font_data(
        &mut fonts,
        FONT_NOTO_SYMBOLS,
        include_bytes!("../../assets/fonts/NotoSansSymbols2-Regular.ttf"),
    );

    let proportional = fonts.families.entry(egui::FontFamily::Proportional).or_default();
    proportional.insert(0, FONT_INTER.to_owned());
    proportional.insert(1, FONT_NOTO_CJK.to_owned());
    proportional.insert(2, FONT_NOTO_SYMBOLS.to_owned());

    let monospace = fonts.families.entry(egui::FontFamily::Monospace).or_default();
    monospace.insert(0, FONT_JETBRAINS_MONO.to_owned());
    monospace.insert(1, FONT_NOTO_CJK.to_owned());
    monospace.insert(2, FONT_NOTO_SYMBOLS.to_owned());

    crate::typeface::register_italic_face(&mut fonts);
    crate::terminal_widget::register_terminal_faces(&mut fonts);

    fonts
}

fn insert_font_data(fonts: &mut egui::FontDefinitions, name: &str, bytes: &'static [u8]) {
    fonts
        .font_data
        .insert(name.to_owned(), egui::FontData::from_static(bytes).into());
}

/// Keep root chrome at the OS display scale.
///
/// Horizon owns Ctrl/Cmd +/-, 0, and Ctrl+scroll for canvas zoom. egui's
/// default `zoom_with_keyboard` uses those same chords to change
/// `Context::zoom_factor`, which scales the sidebar, toolbar, and minimap
/// independently of the canvas. That GUI zoom does not follow a later
/// desktop resolution or DPI change, so chrome stays oversized on a large
/// display. Pin zoom to 1.0 and leave pixel density to `native_pixels_per_point`.
pub(super) fn pin_chrome_to_native_display_scale(ctx: &Context) {
    let zoom_with_keyboard = ctx.options(|options| options.zoom_with_keyboard);
    if zoom_with_keyboard {
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
    }
    if (ctx.zoom_factor() - 1.0).abs() > f32::EPSILON {
        ctx.set_zoom_factor(1.0);
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, FontFamily, Key, Modifiers, RawInput};

    use super::{FONT_INTER, FONT_JETBRAINS_MONO, FONT_NOTO_CJK, FONT_NOTO_SYMBOLS, configure_fonts};
    use crate::app::test_support::{
        editor_workspace_state, raw_input, run_app_frame_with_input, test_app_with_startup,
    };
    use crate::test_egui::DiscardTextures;
    use horizon_core::{CanvasViewState, RuntimeState, StartupDecision};

    #[test]
    fn configure_fonts_registers_ui_and_terminal_fallback_stacks() {
        let fonts = configure_fonts();
        let proportional = fonts
            .families
            .get(&FontFamily::Proportional)
            .expect("proportional font family");
        let monospace = fonts
            .families
            .get(&FontFamily::Monospace)
            .expect("monospace font family");

        assert_eq!(proportional.first().map(String::as_str), Some(FONT_INTER));
        assert_eq!(proportional.get(1).map(String::as_str), Some(FONT_NOTO_CJK));
        assert_eq!(proportional.get(2).map(String::as_str), Some(FONT_NOTO_SYMBOLS));
        assert_eq!(monospace.first().map(String::as_str), Some(FONT_JETBRAINS_MONO));
        assert_eq!(monospace.get(1).map(String::as_str), Some(FONT_NOTO_CJK));
        assert_eq!(monospace.get(2).map(String::as_str), Some(FONT_NOTO_SYMBOLS));
        assert!(fonts.font_data.contains_key(FONT_NOTO_CJK));
        assert!(fonts.font_data.contains_key(FONT_NOTO_SYMBOLS));
    }

    #[test]
    fn configure_fonts_registers_terminal_style_families_with_monospace_fallbacks() {
        let fonts = configure_fonts();
        let monospace = fonts
            .families
            .get(&FontFamily::Monospace)
            .expect("monospace font family");

        for (face_name, family) in [
            (
                crate::terminal_widget::TERMINAL_BOLD_FACE,
                crate::terminal_widget::bold_family(),
            ),
            (
                crate::terminal_widget::TERMINAL_ITALIC_FACE,
                crate::terminal_widget::italic_family(),
            ),
            (
                crate::terminal_widget::TERMINAL_BOLD_ITALIC_FACE,
                crate::terminal_widget::bold_italic_family(),
            ),
        ] {
            assert!(
                fonts.font_data.contains_key(face_name),
                "terminal face {face_name} must be registered"
            );
            let chain = fonts
                .families
                .get(&family)
                .expect("terminal style family must be registered");
            assert_eq!(chain.first().map(String::as_str), Some(face_name));
            assert_eq!(&chain[1..], monospace.as_slice());
        }
    }

    #[test]
    fn every_font_family_draws_emoji_and_the_flag_of_an_agent_title() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();

        for family in [
            FontFamily::Proportional,
            FontFamily::Monospace,
            crate::terminal_widget::bold_family(),
        ] {
            let font = egui::FontId::new(13.0, family);
            let missing: Vec<char> = "\u{2691}\u{2705}\u{26a0}\u{1f331}\u{1f345}\u{1f680}"
                .chars()
                .filter(|glyph| !ctx.fonts_mut(|fonts| fonts.has_glyph(&font, *glyph)))
                .collect();
            assert!(missing.is_empty(), "{:?} draws a box for {missing:?}", font.family);
        }
    }

    #[test]
    fn egui_keyboard_zoom_scales_the_whole_ui_by_default() {
        let ctx = egui::Context::default();
        assert!(ctx.options(|options| options.zoom_with_keyboard));
        assert!((ctx.zoom_factor() - 1.0).abs() <= f32::EPSILON);

        let mut input = RawInput::default();
        input.events.push(command_key(Key::Plus));
        let _ = ctx.run_ui(input, |_| {}).discard_textures();
        let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();

        assert!((ctx.zoom_factor() - 1.1).abs() < 0.001);
    }

    #[test]
    fn horizon_pins_chrome_to_native_display_scale() {
        let (_temp, ctx, _app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });

        assert!(!ctx.options(|options| options.zoom_with_keyboard));
        assert!((ctx.zoom_factor() - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn canvas_zoom_shortcuts_do_not_scale_root_chrome() {
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState {
                canvas_view: Some(CanvasViewState::default()),
                workspaces: vec![editor_workspace_state("alpha", [0.0, 0.0])],
                ..RuntimeState::default()
            }),
        });
        app.root_viewport_stabilizer = None;
        let viewport = raw_input([1600.0, 1000.0], None);
        let _ = run_app_frame_with_input(&ctx, &mut app, viewport.clone());

        let before = app.canvas_view.zoom;
        let mut zoom_in = viewport.clone();
        zoom_in.events.push(Event::Key {
            key: Key::Equals,
            physical_key: Some(Key::Equals),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                ctrl: !cfg!(target_os = "macos"),
                mac_cmd: cfg!(target_os = "macos"),
                command: true,
                ..egui::Modifiers::NONE
            },
        });
        let _ = run_app_frame_with_input(&ctx, &mut app, zoom_in);
        let _ = run_app_frame_with_input(&ctx, &mut app, viewport);

        assert!(app.canvas_view.zoom > before);
        assert!(!ctx.options(|options| options.zoom_with_keyboard));
        assert!((ctx.zoom_factor() - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn prepare_frame_repins_chrome_if_gui_zoom_drifts() {
        let (_temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        ctx.options_mut(|options| {
            options.zoom_with_keyboard = true;
            options.zoom_factor = 1.5;
        });

        let viewport = raw_input([1600.0, 1000.0], None);
        let _ = run_app_frame_with_input(&ctx, &mut app, viewport.clone());
        let _ = run_app_frame_with_input(&ctx, &mut app, viewport);

        assert!(!ctx.options(|options| options.zoom_with_keyboard));
        assert!((ctx.zoom_factor() - 1.0).abs() <= f32::EPSILON);
    }

    fn command_key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }
    }
}
