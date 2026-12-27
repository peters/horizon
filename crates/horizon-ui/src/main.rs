#![deny(unsafe_code)]

mod agent_integrations;
mod agent_work_hook;
mod app;
mod badge;
mod branding;
mod browser_widget;
mod clipboard_image;
mod command_palette;
mod command_registry;
#[allow(dead_code)]
mod conversation_composer;
mod conversation_view;
mod desktop_profile;
mod device_widget;
mod dialog_buttons;
mod dir_picker;
mod home_cli;
mod icon_button;
mod input;
#[cfg(any(test, target_os = "linux"))]
mod linux_desktop;
mod loading_spinner;
mod mcp;
mod mono_text;
mod native_app;
mod overflow_cue;
mod panel_zoom;
mod pasted_path_check;
mod pdf_page;
mod plugin_install;
mod primary_selection;
mod recovery_cli;
mod remote_hosts_overlay;
mod screenshot;
mod search_overlay;
mod terminal_widget;
#[cfg(test)]
mod test_egui;
mod text;
mod theme;
mod typeface;

use std::fmt::Write as _;
use std::path::PathBuf;

use agent_integrations::AgentIntegrations;
use app::HorizonApp;
use std::sync::Arc;

use eframe::{egui_wgpu, wgpu};
use horizon_core::{
    Config, HorizonHome, RuntimeState, SessionOpenDisposition, SessionStore, StartupChooser, StartupDecision,
    WindowConfig,
};
use tracing_subscriber::fmt::format::FmtSpan;

fn main() -> eframe::Result {
    pdf_page::run_if_requested();
    // The agent work hook writes only to HORIZON_WORK_ROOT and must keep its
    // own exit codes, which steer the agent's turn.
    if agent_work_hook::run_if_requested() {
        return Ok(());
    }
    run_panel_holder_if_requested();
    run_horizon()
}

fn run_horizon() -> eframe::Result {
    let mut checkpoint = std::time::Instant::now();
    init_tracing();
    // Every mode below opens files: a terminal its PTY, a browser host link the
    // pipes of its `ssh` child, a browser panel more. macOS gives this process
    // 256 of them, so the limit is raised once here, before the first mode opens one.
    let _ = horizon_core::raise_limit();

    let horizon_home = match HorizonHome::prepare() {
        Ok(home) => home,
        Err(problem) => {
            eprintln!("error: {problem}");
            std::process::exit(2);
        }
    };
    if std::env::args_os().nth(1).is_some_and(|command| command == "recovery") {
        std::process::exit(recovery_cli::run(&horizon_home));
    }
    if run_host_tools_if_requested() {
        return Ok(());
    }

    let mut cli_args = match parse_cli_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(problem) => {
            eprintln!("error: {problem}");
            eprintln!("{CLI_USAGE}");
            plugin_install::exit_after_releasing_plugins(2);
        }
    };
    let runs_home = matches!(&cli_args.command, Some(Command::Home(home)) if home.needs_agent_plugins());
    if cli_args.command.is_none() || runs_home {
        if !runs_home {
            horizon_core::SyncConfig::warm_machine_id_cache_async();
        }
        desktop_profile::start(
            checkpoint,
            horizon_home.root(),
            cli_args.profile_ui,
            cli_args.profile_file.take(),
        );
    }
    desktop_profile::checkpoint(&mut checkpoint, "home_and_arguments");
    let resolved_config_path =
        Config::resolve_path(cli_args.config_path.as_deref()).unwrap_or_else(|| horizon_home.config_path());
    if let Some(Command::Home(ref home_cmd)) = cli_args.command
        && !home_cmd.needs_agent_plugins()
    {
        std::process::exit(home_cli::run_home_command(
            home_cmd,
            &horizon_home,
            &resolved_config_path,
        ));
    }
    let session_store = SessionStore::new(horizon_home.clone(), resolved_config_path.clone());
    if cli_args.command.is_none() && try_wake_running_window(&horizon_home, &session_store, &cli_args) {
        desktop_profile::checkpoint(&mut checkpoint, "wake_existing_window");
        desktop_profile::finish();
        return Ok(());
    }
    desktop_profile::checkpoint(&mut checkpoint, "check_existing_window");

    let agent_integrations = AgentIntegrations::from_environment();
    let browser_host = plugin_install::browser_host_setting(&resolved_config_path);
    horizon_core::configure_browser_host(browser_host.clone());
    desktop_profile::checkpoint(&mut checkpoint, "browser_host_config");
    let _agent_plugin_host = agent_integrations.install_plugins(&horizon_home, browser_host.as_ref());
    desktop_profile::checkpoint(&mut checkpoint, "install_agent_plugins");
    if let Some(command) = cli_args.command.as_ref() {
        run_command(command, &horizon_home, &resolved_config_path);
    }
    #[cfg(target_os = "linux")]
    agent_integrations.install_desktop_entry();
    let config = load_config_or_exit(&resolved_config_path);
    desktop_profile::checkpoint(&mut checkpoint, "desktop_entry_and_config");
    let startup = prepare_startup(&session_store, &config, &cli_args);

    desktop_profile::checkpoint(&mut checkpoint, "prepare_session");
    let window = startup_window_config(&startup, &config.window);
    let options = native_window_options(&window, config.features.start_maximized);

    let observed_keyboard_inputs = input::ObservedKeyboardInputs::default();
    let app_keyboard_inputs = observed_keyboard_inputs.clone();
    let device_requests = app::DeviceRequestBridge::with_home_root(horizon_home.root().to_path_buf());
    let device_requests_for_app = Arc::clone(&device_requests);
    desktop_profile::checkpoint(&mut checkpoint, "window_options");
    native_app::run_native_with_keyboard_observer(
        branding::APP_NAME,
        options,
        Box::new(move |cc| {
            desktop_profile::checkpoint(&mut checkpoint, "native_window_and_gpu");
            log_graphics_adapter(cc);
            let host = HorizonApp::new(
                cc,
                &config,
                resolved_config_path.clone(),
                session_store.clone(),
                startup.clone(),
                app_keyboard_inputs.clone(),
            );
            device_requests_for_app.install(host, cc.egui_ctx.clone());
            desktop_profile::checkpoint(&mut checkpoint, "construct_app");
            Ok(Box::new(app::BridgeApp::new(device_requests_for_app)))
        }),
        observed_keyboard_inputs,
        device_requests,
    )
}

fn native_window_options(window: &WindowConfig, start_maximized: bool) -> eframe::NativeOptions {
    // Clamp to reasonable bounds so we don't open larger than the screen.
    let width = window.width.clamp(800.0, 7680.0);
    let height = window.height.clamp(600.0, 4320.0);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(branding::APP_NAME)
        .with_icon(branding::app_icon())
        .with_decorations(true)
        .with_transparent(false)
        .with_inner_size([width, height])
        .with_maximized(start_maximized)
        .with_min_inner_size([800.0, 600.0])
        .with_resizable(true);

    if let (Some(x), Some(y)) = (window.x, window.y) {
        viewport = viewport.with_position([x, y]);
    }

    if cfg!(target_os = "linux") {
        viewport = viewport.with_app_id(branding::APP_ID);
    }

    let has_saved_position = window.x.is_some();
    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        centered: !has_saved_position,
        run_and_return: false,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            surface: egui_wgpu::SurfaceConfig {
                present_mode: wgpu::PresentMode::AutoNoVsync,
                desired_maximum_frame_latency: Some(1),
            },
            wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew {
                native_adapter_selector: Some(Arc::new(select_adapter)),
                ..egui_wgpu::WgpuSetupCreateNew::without_display_handle()
            }),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Attempts to wake a running or hidden Horizon window sharing `horizon_home`.
/// Returns `true` when that window answered `Shown` so this launch can exit 0.
fn try_wake_running_window(horizon_home: &HorizonHome, session_store: &SessionStore, cli_args: &CliArgs) -> bool {
    if cli_args.ephemeral || cli_args.new_session || cli_args.blank {
        return false;
    }
    let has_live_session = session_store
        .list_profile_sessions()
        .is_ok_and(|sessions| sessions.iter().any(|session| session.is_live));
    if !has_live_session {
        return false;
    }
    match horizon_core::window_wake::ask_window(horizon_home.root()) {
        Ok(Some(horizon_core::window_wake::Answer::Shown)) => {
            println!("Horizon shows its window.");
            true
        }
        Ok(Some(horizon_core::window_wake::Answer::Refused { .. }) | None) => false,
        Err(error) => {
            tracing::warn!(%error, "window wake request failed; opening normally");
            false
        }
    }
}

/// The browser MCP server that this process serves: the local one of this
/// computer, or the bridge to the profile host that an agent entry names.
#[derive(Debug, PartialEq, Eq)]
enum BrowserMcpMode {
    Local,
    Remote { target: String, profile: Option<String> },
}

/// Runs `--panel-holder` mode and exits the process if requested on the command
/// line. Its launch document arrives on standard input, so it opens no window,
/// reads no settings, and starts no desktop session.
fn run_panel_holder_if_requested() {
    match parse_panel_holder_args(std::env::args_os().skip(1)) {
        Ok(false) => {}
        Ok(true) => {
            init_tracing();
            let _ = horizon_core::raise_limit();
            std::process::exit(run_panel_holder());
        }
        Err(problem) => {
            eprintln!("error: {problem}");
            std::process::exit(2);
        }
    }
}

/// Returns `Ok(true)` when the arguments request the `--panel-holder` mode
/// alone, `Ok(false)` for any other start, and `Err` when `--panel-holder` is
/// given extra arguments (its launch document arrives only on standard input).
fn parse_panel_holder_args(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<bool, String> {
    if args
        .next()
        .is_none_or(|argument| argument != horizon_core::panel_holder::PANEL_HOLDER_ARG)
    {
        return Ok(false);
    }
    if let Some(extra) = args.next() {
        return Err(format!(
            "{} takes no extra arguments (got {})",
            horizon_core::panel_holder::PANEL_HOLDER_ARG,
            extra.to_string_lossy()
        ));
    }
    Ok(true)
}

/// Runs the mode of a holder and answers its exit code: zero when it ended
/// cleanly, and one for any failure, whose reason is one line on standard error.
fn run_panel_holder() -> i32 {
    match horizon_core::panel_holder::serve() {
        Ok(()) => 0,
        Err(problem) => {
            eprintln!("error: {problem}");
            1
        }
    }
}

fn run_host_tools_if_requested() -> bool {
    if let Some(mode) = browser_mcp_mode() {
        run_browser_mcp_server(mode);
        return true;
    }
    #[cfg(unix)]
    if std::env::args_os().nth(1).is_some_and(|command| command == "app-build") {
        print_app_build();
        return true;
    }
    let mut args = std::env::args_os().skip(1);
    let input = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("app-test") => {
            let args = args.map(|arg| arg.into_string().ok()).collect::<Option<Vec<_>>>();
            let Some(request) = args.as_deref().and_then(mcp::parse_app) else {
                eprintln!(
                    "usage: horizon app-test inspect|devices android|ios, propose android|ios PHONE VERSION ACCESSIBILITY_ID, or status"
                );
                std::process::exit(2);
            };
            Some(request)
        }
        Some("test-capabilities") if args.next().is_none() => None,
        Some("test-capabilities") => {
            eprintln!("usage: horizon test-capabilities");
            std::process::exit(2);
        }
        _ => return false,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build();
    let output = runtime.ok().and_then(|runtime| match input {
        Some(input) => serde_json::to_string(&runtime.block_on(mcp::app_test(input))).ok(),
        None => serde_json::to_string(&runtime.block_on(mcp::check_tests())).ok(),
    });
    if let Some(json) = output {
        println!("{json}");
        return true;
    }
    eprintln!("The test check could not run.");
    std::process::exit(1);
}

#[cfg(unix)]
fn print_app_build() {
    use horizon_core::mobile_build::{BuildError, CheckedBuild, Platform};
    let mut args = std::env::args_os().skip(2);
    let platform = match (args.next().as_deref().and_then(std::ffi::OsStr::to_str), args.next()) {
        (Some("android"), None) => Platform::Android,
        (Some("ios"), None) => Platform::Ios,
        _ => {
            eprintln!("usage: horizon app-build android|ios");
            std::process::exit(2);
        }
    };
    let result = std::env::current_dir()
        .map_err(|_| BuildError::NoProject)
        .and_then(|root| CheckedBuild::open(&root, platform));
    match result {
        Ok(build) => println!("{}", serde_json::json!({"build":build.info()})),
        Err(error) => {
            println!("{}", serde_json::json!({"error":error,"next_step":error.to_string()}));
            std::process::exit(1);
        }
    }
}

fn browser_mcp_mode() -> Option<BrowserMcpMode> {
    match parse_browser_mcp_args(std::env::args_os().skip(1)) {
        Ok(mode) => mode,
        Err(problem) => {
            eprintln!("error: {problem}");
            std::process::exit(2);
        }
    }
}

/// The browser MCP mode of these arguments, or `None` when they are not this
/// mode at all.
///
/// The entry of an agent is `--browser-mcp` alone for the browser of this
/// computer, and `--browser-mcp --remote <target> [--profile <name>]` for the
/// bridge. A value that this mode does not understand is an error, because an
/// agent must never fall back to the browser of this computer when its entry
/// names a host.
fn parse_browser_mcp_args(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<Option<BrowserMcpMode>, String> {
    if args.next().is_none_or(|argument| argument != "--browser-mcp") {
        return Ok(None);
    }
    let mut target: Option<String> = None;
    let mut profile: Option<String> = None;
    while let Some(flag) = args.next() {
        // One flag takes one value. A blank value is no value, and a value that
        // starts with `-` would reach `ssh` as one of its own options.
        let value = args
            .next()
            .and_then(|value| value.into_string().ok())
            .filter(|value| !value.trim().is_empty() && !value.starts_with('-'));
        match flag.to_str() {
            Some("--remote") if target.is_none() => {
                target = Some(value.ok_or_else(|| "--remote requires one SSH target".to_string())?);
            }
            Some("--profile") if profile.is_none() => {
                profile = Some(value.ok_or_else(|| "--profile requires one profile name".to_string())?);
            }
            Some("--remote" | "--profile") => {
                return Err(format!("`{}` may be given only once", flag.to_string_lossy()));
            }
            _ => {
                return Err(format!(
                    "`{}` is not part of the browser MCP mode",
                    flag.to_string_lossy()
                ));
            }
        }
    }
    match (target, profile) {
        (None, Some(_)) => Err("--profile names a profile of the host that --remote reaches".to_string()),
        (None, None) => Ok(Some(BrowserMcpMode::Local)),
        (Some(target), profile) => Ok(Some(BrowserMcpMode::Remote { target, profile })),
    }
}

fn run_browser_mcp_server(mode: BrowserMcpMode) {
    let result = match mode {
        BrowserMcpMode::Local => {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build();
            match runtime {
                Ok(runtime) => runtime.block_on(mcp::serve_stdio()).map_err(|error| error.to_string()),
                Err(error) => Err(format!("could not start browser MCP runtime: {error}")),
            }
        }
        // The bridge owns the standard streams of this process and starts no
        // browser of this computer, so it needs no runtime of its own.
        BrowserMcpMode::Remote { target, profile } => {
            browserctl_mcp::remote::serve(&target, profile.as_deref()).map_err(|error| error.to_string())
        }
    };
    if let Err(error) = result {
        tracing::error!(%error, "Horizon browser MCP server stopped with an error");
        std::process::exit(1);
    }
}

/// Select a wgpu adapter that can actually present to the given surface.
///
/// On VMs and headless machines the default DX12 adapter may enumerate
/// successfully but fail at `Surface::configure` because the Hyper-V
/// Video driver does not expose a usable swapchain.  We score each
/// adapter by device type (discrete > integrated > software > other)
/// and only consider adapters whose surface capabilities include at
/// least one texture format — which rules out the broken DX12 path
/// on virtual display adapters.
fn select_adapter(adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>) -> Result<wgpu::Adapter, String> {
    let mut candidates: Vec<(&wgpu::Adapter, u8)> = adapters
        .iter()
        .filter(|adapter| {
            let Some(surface) = surface else {
                return true;
            };
            let caps = surface.get_capabilities(adapter);
            let usable = !caps.formats.is_empty();
            if !usable {
                let info = adapter.get_info();
                tracing::warn!(
                    adapter = %info.name,
                    backend = ?info.backend,
                    "skipping adapter: surface reports no usable formats"
                );
            }
            usable
        })
        .map(|adapter| {
            let score = match adapter.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 4,
                wgpu::DeviceType::IntegratedGpu => 3,
                wgpu::DeviceType::VirtualGpu => 2,
                wgpu::DeviceType::Cpu => 1,
                wgpu::DeviceType::Other => 0,
            };
            (adapter, score)
        })
        .collect();

    candidates.sort_by_key(|(_, score)| std::cmp::Reverse(*score));

    if let Some((best, _)) = candidates.into_iter().next() {
        let info = best.get_info();
        tracing::info!(
            adapter = %info.name,
            backend = ?info.backend,
            device_type = ?info.device_type,
            "selected graphics adapter"
        );
        Ok(best.clone())
    } else {
        Err("no graphics adapter with a usable surface was found".to_string())
    }
}

fn log_graphics_adapter(cc: &eframe::CreationContext<'_>) {
    let Some(render_state) = cc.wgpu_render_state.as_ref() else {
        tracing::warn!("wgpu render state unavailable during startup");
        return;
    };

    let adapter_info = render_state.adapter.get_info();
    let vendor_id = format!("{:#06x}", adapter_info.vendor);
    let device_id = format!("{:#06x}", adapter_info.device);

    tracing::info!(
        backend = ?adapter_info.backend,
        device_type = ?adapter_info.device_type,
        adapter_name = %adapter_info.name,
        vendor_id = %vendor_id,
        device_id = %device_id,
        driver = %adapter_info.driver,
        driver_info = %adapter_info.driver_info,
        target_format = ?render_state.target_format,
        "graphics adapter selected"
    );

    #[cfg(not(target_arch = "wasm32"))]
    if render_state.available_adapters.len() > 1 {
        let available = render_state
            .available_adapters
            .iter()
            .map(|adapter| summarize_adapter(&adapter.get_info()))
            .collect::<Vec<_>>()
            .join("; ");
        tracing::info!(adapters = %available, "graphics adapters available");
    }
}

fn summarize_adapter(info: &wgpu::AdapterInfo) -> String {
    let mut summary = format!("{} [{:?}/{:?}]", info.name, info.backend, info.device_type);
    if !info.driver.is_empty() {
        let _ = write!(summary, " driver={}", info.driver);
    }
    if !info.driver_info.is_empty() && info.driver_info != info.driver {
        let _ = write!(summary, " ({})", info.driver_info);
    }
    summary
}

fn startup_window_config(startup: &StartupDecision, fallback: &WindowConfig) -> WindowConfig {
    match startup {
        StartupDecision::Open { session, .. } => session.runtime_state.window_or(fallback).clone(),
        StartupDecision::Ephemeral { runtime_state } => runtime_state.window_or(fallback).clone(),
        StartupDecision::Choose(chooser) => startup_chooser_window_config(chooser),
    }
}

fn startup_chooser_window_config(chooser: &StartupChooser) -> WindowConfig {
    const STARTUP_CHOOSER_WIDTH: f32 = 880.0;
    const STARTUP_CHOOSER_MIN_HEIGHT: f32 = 420.0;
    const STARTUP_CHOOSER_MAX_HEIGHT: f32 = 680.0;
    const STARTUP_CHOOSER_BASE_HEIGHT: f32 = 290.0;
    const STARTUP_CHOOSER_CARD_HEIGHT: f32 = 82.0;

    let visible_sessions = match chooser.sessions.len() {
        0 | 1 => 1.0,
        2 => 2.0,
        3 => 3.0,
        _ => 4.0,
    };
    let height = (STARTUP_CHOOSER_BASE_HEIGHT + visible_sessions * STARTUP_CHOOSER_CARD_HEIGHT)
        .clamp(STARTUP_CHOOSER_MIN_HEIGHT, STARTUP_CHOOSER_MAX_HEIGHT);

    WindowConfig {
        width: STARTUP_CHOOSER_WIDTH,
        height,
        x: None,
        y: None,
    }
}

/// `--export-config [PATH]` writes the settings as YAML for a person or a tool.
/// Horizon never reads that file: a setting changes in the Settings window.
/// Run the one command of this launch and exit with its status.
fn run_command(command: &Command, horizon_home: &HorizonHome, config_path: &std::path::Path) -> ! {
    let code = match command {
        Command::ExportConfig(destination) => run_export_config_command(config_path, destination.as_deref()),
        Command::RemoteProfile(profile) => run_remote_profile_command(config_path, profile),
        Command::Home(home_cmd) => home_cli::run_home_command(home_cmd, horizon_home, config_path),
    };
    plugin_install::exit_after_releasing_plugins(code)
}

fn run_export_config_command(config_path: &std::path::Path, destination: Option<&std::path::Path>) -> i32 {
    let destination = destination.map_or_else(|| config_path.to_path_buf(), std::path::Path::to_path_buf);
    let store = horizon_core::config_store::ConfigStore::resolve(config_path);
    match Config::export(config_path, &destination) {
        Ok(()) => {
            println!(
                "exported the settings of {} to {}\n\
                 Horizon does not read this file: change a setting in the Settings window.",
                store.path().display(),
                destination.display()
            );
            0
        }
        Err(error) => {
            eprintln!("error: could not export the settings: {error}");
            2
        }
    }
}

/// `--export-remote-profile PATH` writes the shareable half of
/// `browser.remote` (no credential bindings or values) and
/// `--import-remote-profile PATH` merges such a file into the configuration
/// file, so a second computer without a pointer can take a profile from the
/// command line. Both finish without opening a window.
fn run_remote_profile_command(config_path: &std::path::Path, command: &RemoteProfileCommand) -> i32 {
    use horizon_core::browser::remote_profile;

    match command {
        RemoteProfileCommand::Export(path) => match remote_profile::export_portable_file_from_config(config_path, path)
        {
            Ok(remote) => {
                println!(
                    "exported {} provider(s) and {} target(s) to {} without credentials",
                    remote.providers.len(),
                    remote.targets.len(),
                    path.display()
                );
                0
            }
            Err(error) => {
                eprintln!("error: could not export the remote browser profile: {error}");
                2
            }
        },
        RemoteProfileCommand::Import(path) => match remote_profile::import_portable_file_into_config(config_path, path)
        {
            Ok(summary) => {
                println!(
                    "imported {} into {}: {}; enter this computer's credentials in Settings > Browsers",
                    path.display(),
                    config_path.display(),
                    remote_profile::summary_line(&summary)
                );
                0
            }
            Err(error) => {
                eprintln!("error: could not import the remote browser profile: {error}");
                2
            }
        },
    }
}

/// Read the settings of this start, or stop with the reason when they cannot be
/// read.
fn load_config_or_exit(config_path: &std::path::Path) -> Config {
    match load_config(config_path) {
        Ok(config) => config,
        Err(problem) => {
            eprintln!("error: {problem}");
            plugin_install::exit_after_releasing_plugins(2);
        }
    }
}

/// Read the settings of this start, or the defaults when the run has no
/// settings yet.
///
/// # Errors
///
/// Returns an error when a setting exists and cannot be read. The defaults never
/// replace the settings of a person, so the start stops and names the file
/// instead.
fn load_config(config_path: &std::path::Path) -> Result<Config, String> {
    let store = horizon_core::config_store::ConfigStore::resolve(config_path);
    if !config_path.exists() && !store.path().exists() {
        tracing::info!("no config found at {}, using defaults", config_path.display());
        return Ok(Config::default());
    }

    Config::load(Some(config_path)).map_err(|error| {
        tracing::error!("failed to load config: {error}");
        format!(
            "cannot read the settings of {}: {error}\n\
             Move the file aside to start with the default settings.",
            config_path.display()
        )
    })
}

fn prepare_startup(session_store: &SessionStore, config: &Config, cli_args: &CliArgs) -> StartupDecision {
    if cli_args.ephemeral || cli_args.new_session || cli_args.blank {
        let runtime_state = if cli_args.blank {
            RuntimeState::default()
        } else {
            RuntimeState::from_config(config)
        };

        if cli_args.ephemeral {
            return StartupDecision::Ephemeral {
                runtime_state: Box::new(runtime_state),
            };
        }

        return match session_store.create_session_from_runtime(runtime_state) {
            Ok(session) => StartupDecision::Open {
                disposition: SessionOpenDisposition::New,
                session: Box::new(session),
            },
            Err(error) => {
                eprintln!("fatal: failed to create Horizon session: {error}");
                plugin_install::exit_after_releasing_plugins(1);
            }
        };
    }

    match session_store.prepare_startup(config) {
        Ok(startup) => startup,
        Err(error) => {
            tracing::error!("failed to prepare startup session: {error}");
            match session_store.create_new_session(config) {
                Ok(session) => StartupDecision::Open {
                    disposition: SessionOpenDisposition::New,
                    session: Box::new(session),
                },
                Err(create_error) => {
                    eprintln!("fatal: failed to create Horizon session: {create_error}");
                    plugin_install::exit_after_releasing_plugins(1);
                }
            }
        }
    }
}

/// The log filter from `RUST_LOG`, or Horizon's default.
fn log_filter(configured: Option<&str>) -> tracing_subscriber::EnvFilter {
    configured
        .and_then(|directives| tracing_subscriber::EnvFilter::try_new(directives).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("horizon=info,horizon_core=info"))
}

/// Whether an event or span may be recorded at all. Raw HTTP from the provider clients
/// never is: at trace level `ureq_proto` dumps request bytes, and with them the API
/// tokens and registry logins in their headers. Applied beside the `RUST_LOG` filter,
/// so no directive, however specific, turns it back on.
fn recordable(metadata: &tracing::Metadata<'_>) -> bool {
    let target = metadata.target();
    !(target == "ureq_proto" || target.starts_with("ureq_proto::"))
}

fn init_tracing() {
    use tracing_subscriber::{layer::SubscriberExt as _, util::SubscriberInitExt as _};
    let env_filter = log_filter(std::env::var("RUST_LOG").ok().as_deref());
    let recordable = tracing_subscriber::filter::filter_fn(recordable);

    // Stdout is an MCP protocol channel in `--browser-mcp` mode. Keep every
    // tracing event on stderr so a coordination warning can never corrupt a
    // JSON-RPC response.
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_writer(std::io::stderr);

    if std::env::var_os("HORIZON_TRACE_SPANS").is_some() {
        subscriber
            .with_ansi(false)
            .with_span_events(FmtSpan::CLOSE)
            .compact()
            .finish()
            .with(recordable)
            .init();
    } else {
        subscriber.finish().with(recordable).init();
    }
}

const CLI_USAGE: &str =
    "usage: horizon [--config <path>] [--ephemeral] [--new-session] [--blank] [--profile-ui] [--profile-ui-file <path>]
       horizon [--config <path>] home [code [--view-and-approve] | devices | revoke <device> | stop | restart --drain <duration> | join <link>]
       horizon recovery setup | approve
       horizon test-capabilities
       horizon app-build android|ios
       horizon app-test inspect|devices android|ios
       horizon app-test propose android|ios PHONE VERSION ACCESSIBILITY_ID
       horizon app-test status
       horizon [--config <path>] --export-config [<path>]
       horizon [--config <path>] --export-remote-profile <path>
       horizon [--config <path>] --import-remote-profile <path>";

#[derive(Debug, PartialEq, Eq)]
enum RemoteProfileCommand {
    Export(PathBuf),
    Import(PathBuf),
}

struct CliArgs {
    config_path: Option<PathBuf>,
    new_session: bool,
    ephemeral: bool,
    profile_ui: bool,
    profile_file: Option<PathBuf>,
    blank: bool,
    command: Option<Command>,
}

/// A command that finishes without opening a window.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// Write the settings as YAML. `None` uses the settings path itself.
    ExportConfig(Option<PathBuf>),
    RemoteProfile(RemoteProfileCommand),
    Home(home_cli::HomeCommand),
}

/// Parse the launch flags. The remote-profile commands take exactly one
/// operand that is not itself a flag, and at most one of them may be given,
/// so a typo can never fall through to an ordinary launch or run the other
/// command.
fn parse_cli_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut config_path = None;
    let mut new_session = false;
    let mut ephemeral = false;
    let mut profile_ui = false;
    let mut profile_file = None;
    let mut blank = false;
    let mut command: Option<Command> = None;

    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        let mut operand = |flag: &str| -> Result<PathBuf, String> {
            match args.next() {
                Some(value) if !value.starts_with('-') && !value.is_empty() => Ok(PathBuf::from(value)),
                _ => Err(format!("{flag} needs a path")),
            }
        };
        match arg.as_str() {
            "--config" | "-c" => config_path = Some(operand(&arg)?),
            "home" => {
                let home_cmd = home_cli::parse_home_args(&mut args, &mut config_path)?;
                set_command(&mut command, Command::Home(home_cmd))?;
            }
            "--export-config" => {
                // The path is optional: with none, the export replaces the
                // settings path, which is the file a person expects to read.
                let path = match args.peek() {
                    Some(value) if !value.starts_with('-') && !value.is_empty() => args.next().map(PathBuf::from),
                    _ => None,
                };
                set_command(&mut command, Command::ExportConfig(path))?;
            }
            "--export-remote-profile" | "--import-remote-profile" => {
                let path = operand(&arg)?;
                let profile = if arg == "--export-remote-profile" {
                    RemoteProfileCommand::Export(path)
                } else {
                    RemoteProfileCommand::Import(path)
                };
                set_command(&mut command, Command::RemoteProfile(profile))?;
            }
            "--new-session" => new_session = true,
            "--ephemeral" => ephemeral = true,
            "--blank" => blank = true,
            "--profile-ui" => profile_ui = true,
            "--profile-ui-file" => profile_file = Some(operand(&arg)?),
            _ => {}
        }
    }

    Ok(CliArgs {
        config_path,
        new_session,
        ephemeral,
        profile_ui,
        profile_file,
        blank,
        command,
    })
}

/// Keep one command, so a second one is an error instead of a silent winner.
fn set_command(command: &mut Option<Command>, next: Command) -> Result<(), String> {
    if command.replace(next).is_some() {
        return Err(
            "give one command only, once: home, --export-config, --export-remote-profile or --import-remote-profile"
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod log_filter_tests {
    use tracing_subscriber::layer::SubscriberExt as _;

    /// Whether `target` records at trace level under the filters built from `configured`.
    fn traces(configured: Option<&str>, target: &str) -> bool {
        let subscriber = tracing_subscriber::registry()
            .with(super::log_filter(configured))
            .with(tracing_subscriber::filter::filter_fn(super::recordable));
        tracing::subscriber::with_default(subscriber, || match target {
            "ureq_proto::util" => tracing::enabled!(target: "ureq_proto::util", tracing::Level::TRACE),
            "ureq_proto" => tracing::enabled!(target: "ureq_proto", tracing::Level::TRACE),
            _ => tracing::enabled!(target: "horizon_core", tracing::Level::TRACE),
        })
    }

    #[test]
    fn raw_http_is_never_logged_whatever_rust_log_says() {
        for configured in [
            None,
            Some("trace"),
            Some("ureq_proto=trace"),
            Some("ureq_proto::util=trace"),
            Some("trace,ureq_proto=trace,ureq_proto::util=trace"),
            Some("not a filter ["),
        ] {
            for target in ["ureq_proto", "ureq_proto::util"] {
                assert!(!traces(configured, target), "{configured:?} {target}");
            }
        }
        assert!(traces(Some("trace"), "horizon_core"), "other targets keep their level");
        assert!(!traces(None, "horizon_core"), "the default stays at info");
    }
}

#[cfg(test)]
mod cli_args_tests {
    use super::{Command, RemoteProfileCommand, parse_cli_args};

    fn parse(args: &[&str]) -> Result<super::CliArgs, String> {
        parse_cli_args(args.iter().map(|arg| (*arg).to_string()))
    }

    #[test]
    fn remote_profile_commands_take_one_real_operand_and_exclude_each_other() {
        let args = parse(&["--config", "c.yaml", "--export-remote-profile", "p.yaml"]).expect("export");
        assert_eq!(
            args.command,
            Some(Command::RemoteProfile(RemoteProfileCommand::Export("p.yaml".into())))
        );
        assert_eq!(args.config_path.as_deref(), Some(std::path::Path::new("c.yaml")));
        let args = parse(&["--import-remote-profile", "p.yaml", "--ephemeral"]).expect("import");
        assert_eq!(
            args.command,
            Some(Command::RemoteProfile(RemoteProfileCommand::Import("p.yaml".into())))
        );
        assert!(args.ephemeral);

        for bad in [
            &["--import-remote-profile"][..],
            &["--import-remote-profile", "--ephemeral"],
            &["--export-remote-profile", ""],
            &["--config"],
            &["--export-remote-profile", "a.yaml", "--import-remote-profile", "b.yaml"],
            &["--export-remote-profile", "a.yaml", "--export-remote-profile", "b.yaml"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(
            parse(&["--blank", "--new-session"])
                .expect("plain launch")
                .command
                .is_none()
        );
    }

    #[test]
    fn export_config_takes_an_optional_path_and_runs_alone() {
        let args = parse(&["--export-config"]).expect("export to the settings path");
        assert_eq!(args.command, Some(Command::ExportConfig(None)));
        let args = parse(&["--export-config", "out.yaml"]).expect("export to a path");
        assert_eq!(args.command, Some(Command::ExportConfig(Some("out.yaml".into()))));
        let args = parse(&["--config", "c.yaml", "--export-config"]).expect("still one command");
        assert_eq!(args.command, Some(Command::ExportConfig(None)));
        assert_eq!(args.config_path.as_deref(), Some(std::path::Path::new("c.yaml")));

        for bad in [
            &["--export-config", "a.yaml", "--export-remote-profile", "b.yaml"][..],
            &["--export-config", "a.yaml", "--export-config", "b.yaml"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn panel_holder_mode_runs_alone_and_rejects_extra_arguments() {
        let parse_holder = |args: &[&str]| super::parse_panel_holder_args(args.iter().map(std::ffi::OsString::from));
        assert_eq!(parse_holder(&["--panel-holder"]), Ok(true));
        assert_eq!(parse_holder(&[]), Ok(false));
        assert_eq!(parse_holder(&["--blank"]), Ok(false));
        assert_eq!(parse_holder(&["--config", "c.yaml"]), Ok(false));
        assert!(parse_holder(&["--panel-holder", "--blank"]).is_err());
        assert!(parse_holder(&["--panel-holder", "extra"]).is_err());
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{SessionSummary, StartupChooser, StartupPromptReason};

    use super::{BrowserMcpMode, parse_browser_mcp_args, startup_chooser_window_config, summarize_adapter, wgpu};

    #[test]
    fn native_launch_keeps_normal_geometry_for_both_window_modes() {
        let window = horizon_core::WindowConfig {
            width: 1100.0,
            height: 720.0,
            x: Some(50.0),
            y: Some(80.0),
        };
        for maximized in [true, false] {
            let options = super::native_window_options(&window, maximized);
            assert_eq!(options.viewport.maximized, Some(maximized));
            assert_ne!(options.viewport.fullscreen, Some(true));
            assert_eq!(options.viewport.inner_size, Some(egui::vec2(1100.0, 720.0)));
            assert_eq!(options.viewport.position, Some(egui::pos2(50.0, 80.0)));
            assert!(!options.centered);
        }
    }

    fn browser_mcp_mode(arguments: &[&str]) -> Result<Option<BrowserMcpMode>, String> {
        parse_browser_mcp_args(arguments.iter().map(std::ffi::OsString::from))
    }

    #[test]
    fn the_browser_mcp_mode_is_local_unless_the_entry_names_a_remote_host() {
        assert_eq!(
            browser_mcp_mode(&["--browser-mcp"]),
            Ok(Some(BrowserMcpMode::Local)),
            "the entry of the local browser keeps the local server"
        );
        assert_eq!(
            browser_mcp_mode(&["--browser-mcp", "--remote", "browser-vm"]),
            Ok(Some(BrowserMcpMode::Remote {
                target: "browser-vm".to_string(),
                profile: None,
            }))
        );
        assert_eq!(
            browser_mcp_mode(&["--browser-mcp", "--remote", "browser-vm", "--profile", "mail"]),
            Ok(Some(BrowserMcpMode::Remote {
                target: "browser-vm".to_string(),
                profile: Some("mail".to_string()),
            }))
        );
        assert_eq!(
            browser_mcp_mode(&["--config", "/etc/horizon.yaml"]),
            Ok(None),
            "another start is not this mode"
        );
        for refused in [
            &["--browser-mcp", "--verbose"][..],
            &["--browser-mcp", "--remote"],
            &["--browser-mcp", "--remote", "  "],
            &["--browser-mcp", "--remote", "-oProxyCommand=evil"],
            &["--browser-mcp", "--profile", "mail"],
            &["--browser-mcp", "--remote", "a", "--remote", "b"],
        ] {
            assert!(browser_mcp_mode(refused).is_err(), "{refused:?}");
        }
    }

    fn chooser_with_sessions(session_count: usize) -> StartupChooser {
        StartupChooser {
            reason: StartupPromptReason::LiveConflict,
            config_path: "/tmp/horizon.yaml".to_string(),
            sessions: (0..session_count)
                .map(|index| SessionSummary {
                    session_id: format!("session-{index}"),
                    label: format!("Session {index}"),
                    workspace_count: 1,
                    panel_count: 1,
                    last_active_at: 0,
                    config_path: "/tmp/horizon.yaml".to_string(),
                    is_live: index == 0,
                })
                .collect(),
        }
    }

    #[test]
    fn startup_chooser_window_is_compact_and_centered() {
        let window = startup_chooser_window_config(&chooser_with_sessions(1));

        assert!((window.width - 880.0).abs() < f32::EPSILON);
        assert!((window.height - 420.0).abs() < f32::EPSILON);
        assert_eq!(window.x, None);
        assert_eq!(window.y, None);
    }

    #[test]
    fn startup_chooser_window_caps_visible_session_growth() {
        let window = startup_chooser_window_config(&chooser_with_sessions(8));

        assert!((window.height - 618.0).abs() < f32::EPSILON);
    }

    #[test]
    fn summarize_adapter_includes_backend_and_device_type() {
        let summary = summarize_adapter(&wgpu::AdapterInfo {
            name: "Apple M3 Max".to_string(),
            vendor: 0x106b,
            device: 0x0001,
            driver: "metal".to_string(),
            driver_info: "Apple GPU".to_string(),
            ..wgpu::AdapterInfo::new(wgpu::DeviceType::IntegratedGpu, wgpu::Backend::Metal)
        });

        assert!(summary.contains("Apple M3 Max"));
        assert!(summary.contains("Metal"));
        assert!(summary.contains("IntegratedGpu"));
        assert!(summary.contains("driver=metal"));
        assert!(summary.contains("(Apple GPU)"));
    }

    #[test]
    fn summarize_adapter_omits_duplicate_driver_info() {
        let summary = summarize_adapter(&wgpu::AdapterInfo {
            name: "Adapter".to_string(),
            driver: "same".to_string(),
            driver_info: "same".to_string(),
            ..wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Metal)
        });

        assert_eq!(summary.matches("same").count(), 1);
    }
}

#[cfg(test)]
mod config_start_tests {
    use super::load_config;

    /// A store that no build can read, and no copy to carry the settings: the
    /// start must stop instead of running with the defaults.
    #[test]
    fn settings_that_cannot_be_read_stop_the_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.yaml");
        std::fs::write(dir.path().join("settings.sqlite"), b"not a database").expect("write");

        let error = load_config(&path).expect_err("a damaged store with no copy is an error");
        assert!(error.contains("cannot read the settings of"), "{error}");
        assert!(error.contains("config.yaml"), "{error}");
    }

    /// A run with no settings at all starts with the defaults, and writes
    /// nothing.
    #[test]
    fn a_run_with_no_settings_starts_with_the_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.yaml");

        let config = load_config(&path).expect("defaults");
        assert_eq!(config.version, horizon_core::Config::default().version);
        assert!(!path.exists(), "the start writes no copy");
        assert!(
            !horizon_core::config_store::ConfigStore::resolve(&path).path().exists(),
            "the start writes no store"
        );
    }
}
