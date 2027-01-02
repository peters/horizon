//! Horizon's stdio MCP server: composes `browserctl_mcp::HorizonBrowserMcp`
//! (all `browser_*` tools) with Horizon's native `device_panel`, Apple TV
//! `cast`, remote SSH/tmux `machine`, sync, `notify_person`, and project testing tools.

use std::path::Path;
use std::time::{Duration, Instant};

mod credentials_dispatch;
mod notify_dispatch;
mod route_dispatch;
mod sync_sim_dispatch;
mod test_dispatch;
pub(crate) use credentials_dispatch::{HostToolCommand, parse_host_tool_command};
use horizon_core::browser::manifest::credentials::{CredentialsOperation, CredentialsOutcome};
use horizon_core::browser::manifest::testing::{AppInput, AppReport, Capabilities, CheckInput};
pub(crate) use test_dispatch::parse_app;

use horizon_core::browser::manifest::notify::{NotifyInput, NotifyOutcome};
use horizon_core::browser::manifest::route::{RouteOperation, RouteOutcome};
use horizon_core::browser::manifest::sync_sim::{SimulatedLinkOperation, SimulatedLinkOutcome};
use horizon_core::browser::manifest::{
    self, AgentIdentity, HOST_INSTANCE_ENV,
    cast::{self, CastInput, CastOperation, CastOutcome},
    device::{self, DevicePanelInput, Operation, Outcome},
    live_host::{self, LiveHostResolution, PANEL_ACTOR_ENV},
    machine::{self, MachineOperation, MachineOutcome},
    profile::{self, BrowserProfileOperation, BrowserProfileOutcome},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt as _,
    handler::server::{
        router::tool::ToolRouter,
        tool::ToolCallContext,
        wrapper::{Json, Parameters},
    },
    model::{CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams, ServerConfig, Tool},
    service::RequestContext,
    tool, tool_router,
};

const MAX_ACTOR_BYTES: usize = 128;
const HOST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const HOST_RESPONSE_HEADROOM: Duration = Duration::from_secs(5);
/// A route change answers once the restarted browser is up, which takes
/// longer than the other host requests.
const ROUTE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HOST_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Failure while serving MCP over the process standard streams.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StdioServerError {
    #[error("could not initialize MCP stdio transport: {0}")]
    Initialize(String),
    #[error("MCP stdio service task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// Serve Horizon's agent tools over stdio.
pub(crate) async fn serve_stdio() -> Result<(), StdioServerError> {
    let service = HorizonMcpServer::from_environment()
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| StdioServerError::Initialize(error.to_string()))?;
    service.waiting().await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum McpCallerIdentity {
    /// Identity injected into a Horizon agent or local terminal panel.
    Injected {
        actor: String,
        host_instance: Option<String>,
    },
    /// External desktop MCP session that resolves a single live Horizon window
    /// in `HorizonHome` on demand while keeping per-session ownership isolated.
    External { actor: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallerResolutionError {
    MissingInjectedHost,
    NoRunningHost,
    MultipleRunningHosts,
}

impl McpCallerIdentity {
    pub(crate) fn from_env_values(
        browser_actor: Option<String>,
        panel_actor: Option<String>,
        host_instance: Option<String>,
        session_nonce: &str,
    ) -> Self {
        let host_instance = host_instance.filter(|value| manifest::valid_host_instance(value));
        if let Some(actor) = browser_actor.filter(|value| valid_actor(value)) {
            return Self::Injected { actor, host_instance };
        }
        if let Some(panel) = panel_actor.filter(|value| !value.trim().is_empty()) {
            let Some(actor) = live_host::session_panel_actor(&panel, session_nonce) else {
                return Self::Injected {
                    actor: String::new(),
                    host_instance: None,
                };
            };
            return Self::Injected { actor, host_instance };
        }
        let actor = live_host::external_actor_with_nonce(session_nonce)
            .unwrap_or_else(|| format!("horizon:external:{}", live_host::new_session_nonce()));
        Self::External { actor }
    }

    fn resolve_at(&self, root: Option<&Path>) -> Result<(String, String), CallerResolutionError> {
        match self {
            Self::Injected { actor, host_instance } => {
                let Some(host) = host_instance.as_deref() else {
                    return Err(CallerResolutionError::MissingInjectedHost);
                };
                if !manifest::actor_is_workspace_scoped(actor) {
                    return Err(CallerResolutionError::MissingInjectedHost);
                }
                Ok((actor.clone(), host.to_owned()))
            }
            Self::External { actor } => {
                let resolution = match root {
                    Some(root) => live_host::resolve_at(root),
                    None => live_host::resolve(),
                };
                match resolution {
                    LiveHostResolution::Single(host) => Ok((actor.clone(), host)),
                    LiveHostResolution::NoneRunning => Err(CallerResolutionError::NoRunningHost),
                    LiveHostResolution::MultipleRunning => Err(CallerResolutionError::MultipleRunningHosts),
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct HorizonMcpServer {
    browser: browserctl_mcp::HorizonBrowserMcp,
    caller: McpCallerIdentity,
    horizon_router: ToolRouter<Self>,
}

impl HorizonMcpServer {
    fn from_environment() -> Self {
        let caller = current_caller();
        Self {
            browser: browserctl_mcp::HorizonBrowserMcp::from_environment(),
            caller,
            horizon_router: Self::tool_router(),
        }
    }
}

fn current_caller() -> McpCallerIdentity {
    McpCallerIdentity::from_env_values(
        std::env::var("HORIZON_BROWSER_ACTOR").ok(),
        std::env::var(PANEL_ACTOR_ENV).ok(),
        std::env::var(HOST_INSTANCE_ENV).ok(),
        &live_host::new_session_nonce(),
    )
}

pub(crate) async fn run_host_tool(command: HostToolCommand) -> Option<String> {
    let caller = current_caller();
    match command {
        HostToolCommand::AppTest(input) => serde_json::to_string(&test_dispatch::app(&caller, input).await).ok(),
        HostToolCommand::TestCapabilities => serde_json::to_string(&test_dispatch::check(&caller).await).ok(),
        HostToolCommand::BrowserCredentials(operation) => {
            credentials_dispatch::dispatch_browser_credentials_for(&caller, operation)
                .await
                .ok()
                .and_then(|outcome| serde_json::to_string(&outcome).ok())
        }
    }
}

#[tool_router]
impl HorizonMcpServer {
    #[tool(
        name = "app_test",
        description = "Inspect the current project's Android or iOS build, list physical devices, propose a launch check or poll status on this Horizon host. Use test_capabilities first. A proposal only asks the user. It never grants access, uploads or rents a device. Ask the user to review App test in the sidebar. Only they can allow one upload and paid session. Report the assertion and release independently. If either transfer or release is unknown, stop and check the dashboard."
    )]
    async fn app_test(&self, Parameters(input): Parameters<AppInput>) -> Json<AppReport> {
        Json(test_dispatch::app(&self.caller, input).await)
    }

    #[tool(
        name = "test_capabilities",
        description = "Check access and capacity on the current Horizon host before testing a website, iPhone, iOS or Android app. Reports BrowserStack Automate and App Automate separately with a next step. Read-only. No upload, reservation or device session. Never provide credentials. For native apps use app_test next to inspect the project build."
    )]
    async fn test_capabilities(&self, Parameters(_input): Parameters<CheckInput>) -> Json<Capabilities> {
        Json(test_dispatch::check(&self.caller).await)
    }

    #[tool(
        name = "cast",
        description = "Cast a Horizon panel or workspace from the calling agent's workspace, or the main Horizon window, to a discovered modern Apple TV. Linux only. Discover is asynchronous: poll status for results. One session per TV; separate TVs may cast concurrently. Sources lists typed sources and requires_user_approval. The application source shares the main window and its own dialogs, excluding the desktop and detached windows. A workspace agent can start it only after the person grants that workspace access in the Cast picker; agents cannot grant themselves access. The grant is volatile and revocable. Revoke stops agent-controlled application casts. Paired lists remembered TVs, including offline devices, without keys. Forget deletes one receiver's saved pairing and is refused while that TV has an active session. Start reuses saved pairing; poll status and immediately notify the user when state is pin_required, then submit their onscreen code with pair. If saved pairing is rejected, explicitly forget it before starting a fresh pairing. Landscape and portrait are selected at start. Set resolution to 720p, 1080p (default), or 4k; status reports the selected resolution. Higher resolution cannot restore detail absent from the visible source. Stop is receiver-specific and idempotent. Socket transmission does not prove TV display. No desktop or arbitrary application capture."
    )]
    async fn cast(&self, Parameters(input): Parameters<CastInput>) -> Result<Json<CastOutcome>, String> {
        let outcome = dispatch_cast_for(&self.caller, input.into_operation()).await?;
        if let Some(error) = &outcome.error {
            return Err(error.clone());
        }
        Ok(Json(outcome))
    }

    #[tool(
        name = "device_panel",
        description = "Manage native Device viewers in the calling agent's current Horizon workspace; they are read-only for agents (a person may turn Interact on in the UI, no operation can). Use desktop(ssh,identity?,request_control?) to ask for a single locally approved desktop in this conversation. Supply a direct, already trusted SSH host with the desktop helper installed. This route needs local approval unless the GNOME portal restores a saved control grant for this desktop account. For an administrator-provisioned desktop, use managed_desktop with only the exact target_id alias registered on this Home and optional request_control. Site policy must authorize access. If the owner registered the alias as unattended, the request needs request_control true and unlocks that computer until the session ends: use it only when the owner asks for that computer now. Never supply SSH, identity, endpoint or display overrides or retry via a different route on denial. Both desktop operations require a conversation panel and default to view only. Inspect the returned panel for connection status. All authorized viewers on this Home can see the screen. A viewer with Full access must opt in to granted control. request_control cannot turn on viewer input or change saved permissions. Neither desktop allows reconnect, agent capture or recording. Operations: create(endpoint,identity?,ssh?), desktop(ssh,identity?,request_control?), managed_desktop(target_id,request_control?), list, inspect(panel_id), visibility(panel_id,visible), reveal(panel_id), reconnect(panel_id), screenshot(panel_id,copy_to_clipboard?), close(panel_id). For a VNC viewer, screenshot returns a private PNG of the full connected desktop, excluding local crop/scale controls, with dimensions; copy_to_clipboard defaults false and clipboard_requested reports native host dispatch only. The latest eight exports survive until panel close or normal host exit. Screenshots do not change visibility, focus, canvas or Interact; disconnected/stopped/no-frame viewers refuse capture. Optional identity contains creator-supplied machine_name, hostname, numeric ip_addresses and tailscale_name, not verified identity. Optional ssh {host,user?,port?} reaches endpoint on that host's loopback through an SSH tunnel (ssh -W) using the Horizon machine's own SSH configuration and keys; the host must already be trusted in known_hosts, and never pass credentials, key paths or ssh options. An untrusted host is a refusal, not an unreachable host: while connection is disconnected, connection_failure types it as host_not_trusted or host_key_changed, with the ssh host and port, the observed key type and SHA256 fingerprint when a probe saw one, and the action a person takes; the probe repeats the tunnel's own ssh configuration, so the fingerprint is the key ssh saw, and it is absent when a ProxyJump, ProxyCommand or HostKeyAlias keeps a direct probe from repeating that connection; no operation trusts a host, and Horizon accepts no key, fingerprint or ssh option. Inspect/list report ssh for tunnelled viewers. Inspect/list return identity and server details (name and desktop_size); server details are last-observed when disconnected and cleared on reconnect. On a home while one or more away devices watch a device panel through Device Sync, inspect, list, and other panel observations also return read-only mirror (watchers, picture_format as H.264 or JPEG, and plain-text reason for JPEG), refreshed on the 500 ms host tick and absent when no away device watches the panel. Endpoints must be explicit numeric loopback addresses with nonzero ports. Create returns a stable id immediately, not proof of a live image: inspect connection, image_received, image_displayed and frame_sequence. A shared desktop can pause when no one watches. VNC viewers that are not drawn (hidden, off canvas, behind a fullscreen panel) keep receiving and keep uploading about once a second, so image_received and frame_sequence stay live evidence while image_displayed is false; received_frame_sequence counts worker image updates independently of those uploads. Both reset on reconnect; neither is a heartbeat, so an unchanged desktop is not a connection failure. A viewer displayed earlier in this connection (last_displayed_age_millis present) that now reports not_rendered with exclusion outside_canvas was navigated away from by the person: keep testing and recording, do not pause, and do not reveal just to advance counters. Visible means host presentation state; image_displayed describes the latest completed UI frame. New hosts return diagnostics with decoded frames, sampling pause, frame ages and presentation reason. Static frames alone never prove a stalled stream. Reveal is for first presentation only: once this viewer has presented a non-discarded image, it returns navigation_preserved without changing visibility, fullscreen, focus or canvas, including after reconnect or ownership transfer. Restored viewers also return navigation_preserved when prior display history is unavailable: reconnect grants transport ownership, never navigation permission. Continue background testing and inspect; use the UI to return to the viewer. Never close/recreate a viewer to bypass this protection. The first Reveal brings an owned viewer into view without reconnecting or stealing keyboard focus, then answers once the host has drawn the connected image after the reveal (image_displayed true), or after at most three seconds with the observation explaining why not (presentation and diagnostics.host.exclusion); stopped or disconnected viewers answer at once. In the reveal answer image_displayed is true only for a draw after the reveal applied; presentation still describes the latest pass. A host that runs no UI frames cannot draw the viewer and answers when the bound expires. A drawn image proves presentation, not motion. Do not ask a human to verify visibility. Reconnect explicitly acquires an unowned/restored viewer; another owner's viewer cannot be mutated. Video records the full VNC desktop as private WebM: operation video with action start, status, or stop. It requires the exact owning agent for every action, continues offscreen, has no audio, targets 5 fps at the full desktop size, and stops on disconnect, after five minutes, or at 256 MiB. The host writes a frame only when the desktop changed, so a screen that changes less often keeps every state and reports a low effective_fps. recording.capture.quality is unknown, good, degraded or poor: degraded and poor mean the host wrote fewer of the states the desktop offered than it could, so a brief state can be absent, and that must be reported instead of claiming motion evidence. Stop is asynchronous; poll status until recording.capture.active and recording.finalizing are both false, then check encoder_failed, quality, frames_encoded and frames_offered before using the host-local path. Copy the file before panel close or four subsequent recordings. Close releases only the owned viewer connection and never terminates its target. Restores never reconnect automatically. Requires a supporting Horizon host; host response is bounded to 15 seconds. Native input is separate, through explicitly configured standalone device CLI/MCP targets."
    )]
    async fn device_panel(&self, Parameters(input): Parameters<DevicePanelInput>) -> Result<Json<Outcome>, String> {
        dispatch_device_panel_for(&self.caller, input.into_operation())
            .await
            .map(Json)
    }

    #[tool(
        name = "machine",
        description = "Register, list, remove, and open remote SSH/tmux machines in Horizon without editing ~/.ssh/config. Operations: set(name,host,user?,port?,identity_file?,known_hosts_file?,folder?,provider?,size?,place?,price_per_hour?,task?,started_at_millis?), remove(name), list, open(name,session?,preset?,folder?,place_workspace?). Updating an existing machine via set (case-insensitive name match) merges fields: omitting an optional field preserves its stored value, passing an empty string (\"\") clears an optional string field to unset, omitting port preserves any stored port (port 0 is rejected), and started_at_millis accepts Unix epoch milliseconds (omitting it on a new machine with price_per_hour or task stamps the current clock; omitting it on update preserves it; passing 0 clears it; negative values are rejected). When a single live Horizon host runs in this Horizon home (or the caller runs inside a Horizon panel), set, remove, and list route to the live host to atomically update <horizon_home>/machines.json (0600) and refresh the sidebar Machines section immediately (live_host_notified: true); open focuses an existing SSH panel for the machine/session or opens a new tmux SSH panel in the active workspace (optional folder overrides the machine's default folder for that panel without mutating machines.json; when session is omitted, passing preset or folder opens a new panel instead of focusing an existing one; set place_workspace to true to place the workspace on that machine; preset defaults to shell and supports shell, claude, codex, agy, pi, grok; session must match [a-z0-9_-]+). When zero or multiple Horizon windows run, set, remove, and list execute atomically against <horizon_home>/machines.json directly (live_host_notified: false), while open refuses with host_unavailable or ambiguous_host. Never pass credentials or secrets; use per-machine SSH key paths and isolated known_hosts files."
    )]
    async fn machine(&self, Parameters(input): Parameters<MachineOperation>) -> Result<Json<MachineOutcome>, String> {
        dispatch_machine_for(&self.caller, input).await.map(Json)
    }

    #[tool(
        name = "sync_simulated_link",
        description = "Control and measure the in-process simulated network link on the active away Device Sync connection in memory (never persisted; away side only; loopback proxy; auto-off on timer expiry or restart). Operations: start(profile | custom | schedule, duration_secs?), status, reset, stop. Start takes exactly one of: profile (clean, mid-haul, long-haul, satellite, lossy-mobile, blackout, train, weak-cell, geo-satellite), custom ({delay_ms 0..=5000, jitter_ms 0..=2000, loss_percent 0..=50, down_kbit? 10..=1000000, up_kbit? 10..=1000000, blackout_every_secs? 5..=3600, blackout_for_secs? 1..=300}), or schedule (1 to 16 steps of {profile | custom, seconds} whose total duration is within 60..=28800). duration_secs applies to profile or custom, defaults to 3600 (1 h), and must be within 60..=28800 seconds (1 min to 8 h). status and reset return away_connected, active, profile (or 'custom'), custom, remaining_secs, schedule (step, total_steps, step_remaining_secs), and measurements (elapsed_ms, up/down bytes_forwarded, frames_forwarded, frames_dropped_by_loss, frames_delayed, delay_p50_ms, delay_p95_ms, delay_max_ms, blackout_count, blackout_total_ms, blackout_in_progress, reconnects_seen, first_frame_after_reconnect_ms). reset zeroes the measurement counters while keeping the simulation running; stop turns off the simulation and returns final measurements. Typed error codes: unknown_profile, duration_out_of_bounds, invalid_start_mode, schedule_empty, schedule_too_long, step_duration_out_of_bounds, invalid_schedule_step, delay_out_of_bounds, jitter_out_of_bounds, loss_out_of_bounds, down_kbit_out_of_bounds, up_kbit_out_of_bounds, invalid_blackout, blackout_every_out_of_bounds, blackout_for_out_of_bounds, no_away_connection, host_unavailable, ambiguous_host, host_timeout."
    )]
    async fn sync_simulated_link(
        &self,
        Parameters(input): Parameters<SimulatedLinkOperation>,
    ) -> Result<Json<SimulatedLinkOutcome>, String> {
        sync_sim_dispatch::dispatch_sync_simulated_link_for_at(
            None,
            &self.caller,
            input,
            HOST_REQUEST_TIMEOUT,
            HOST_RESPONSE_HEADROOM,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "notify_person",
        description = "Send the person one short message as an alert on their paired phone or tablet. Use it when the person must act soon and is probably not watching this panel (for example: approve a login on the phone, a code that expires, a decision that blocks the work), or when a long task that the person waits for has ended. Do not use it for progress reports, for a question or permission prompt that you open anyway (Horizon sends its own alert for those), or more than one time for the same event. If your own program has a tool that sends notifications to the person (for example PushNotification in Claude Code), use that tool and not this one. message: plain text in at most 240 characters, in the language of the person, that says what to do or what ended; line breaks become spaces. The text can show on a locked screen: never include a password, code, token or other secret. accepted true means that the home took the message, not that the person saw it: quiet hours and a shared limit of 12 alerts an hour can hold it, and only the newest held message of each panel goes out. Write the same information in the conversation too. When accepted is false, code is one of: empty_message, message_too_long, caller_not_agent_panel, no_home (this Horizon is not a Device Sync home), no_device (no paired device receives alerts), person_at_home (the person used this computer in the last 2 minutes), host_unavailable, host_timeout, host_shutdown, wrong_host, request_expired; do not retry, write the message in the conversation."
    )]
    async fn notify_person(&self, Parameters(input): Parameters<NotifyInput>) -> Result<Json<NotifyOutcome>, String> {
        notify_dispatch::dispatch_notify_person_for_at(
            None,
            &self.caller,
            input,
            HOST_REQUEST_TIMEOUT,
            HOST_RESPONSE_HEADROOM,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "browser_route",
        description = "Network routes of local Horizon browser panels in the calling agent's workspace, for a site that is region-locked or blocks this machine's network. Operations: list returns the configured routes (Horizon settings browser_routes) by name and proxy kind (socks5, http or https), never a proxy address. default_route is the route for new local panels (direct or a configured name). An explicit browser_create route overrides it for one panel. set(panel_id, route) restarts a local Chromium or Firefox panel behind that route's proxy, or behind the direct network with route=direct; the browser stops before the replacement starts, the page reloads at the same URL, and no request of the replacement leaves before the proxy applies. Setting a route on a panel using the shared persistent default profile detaches it into an isolated per-panel profile so sibling direct panels stay undisturbed. set answers when the replacement browser is ready and the calling agent owns the panel, so the next action can follow at once. A SOCKS5 route also resolves page host names at the proxy. Set the route at creation with browser_create route instead when you can, so the first page already uses it (routed panels always use an isolated profile). browser_list and browser_panel report a routed panel's route; a direct panel has none. Refusals carry a code: unknown_route (the configured names follow), unsupported_backend (Safari, a remote target, a page of a browser host, or a Firefox panel with an https proxy), shared_profile (the panel shares a non-persistent duplicated browser profile with other panels, which keep its route), panel_outside_workspace, user_active (the person steers the panel), owned_by_other_agent, teach_mode. A set whose restart does not finish answers restart_failed or restart_timeout with the route that the panel now has. A route never falls back to the direct network: a proxy that does not answer makes navigation fail with egress_unreachable."
    )]
    async fn browser_route(&self, Parameters(input): Parameters<RouteOperation>) -> Result<Json<RouteOutcome>, String> {
        route_dispatch::dispatch_browser_route_for_at(
            None,
            &self.caller,
            input,
            ROUTE_REQUEST_TIMEOUT,
            HOST_RESPONSE_HEADROOM,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "browser_credentials",
        description = "Inspect remote browser provider credential readiness or prompt the person to unlock a locked OS credential store collection without allocating a session or exposing secret values. Operations: status(provider?) reports store_state (opening, available, locked, or unavailable), locked_collection (for example login on GNOME Keyring), can_unlock, unlock_in_progress, and per-provider reference readiness (present, missing, locked, store_unavailable, or checking); on Linux Horizon watches org.freedesktop.secrets NameOwnerChanged so status reflects relocking after a Secret Service daemon restart without an allocation attempt. unlock(timeout_millis?) asks the OS credential store to unlock its locked collection through Secret Service Unlock + Prompt on one D-Bus connection with a bounded human wait (5000-300000 ms, default 120000), coalescing concurrent prompts and refreshing provider readiness on success. Returns typed failure codes: unlock_dismissed, unlock_timeout, unlock_unsupported (for example macOS), store_unavailable, provider_unknown, config_invalid, host_timeout, ambiguous_host. Never pass credentials or secrets."
    )]
    async fn browser_credentials(
        &self,
        Parameters(input): Parameters<CredentialsOperation>,
    ) -> Result<Json<CredentialsOutcome>, String> {
        credentials_dispatch::dispatch_browser_credentials_for(&self.caller, input)
            .await
            .map(Json)
    }

    #[tool(
        name = "browser_profile",
        description = "Inspect, clear, or delete the stored session state (cookies, site storage, caches, and sign-ins) of local Horizon browser profiles under <horizon_home>/browser-profiles. Direct local Chromium and Firefox panels share the persistent profile_id \"default\" across panels, workspaces, and restarts; panels created with browser_create isolated=true or a network route use an ephemeral per-panel profile cleared on close. Operations: list, clear(profile_id,backend?), delete(profile_id). Clear removes cookies, storage, and sign-in state inside the profile (for one backend: chromium, firefox, or safari, or all backends when omitted) while keeping the empty private profile directory intact. Delete permanently removes the entire profile directory. When a single live Horizon host runs in this Horizon home (or the caller runs inside a Horizon panel), requests route to the live host (live_host_notified: true) and clear/delete refuse with profile_in_use if any open browser panel or pending teardown uses that profile; close the panel(s) first with browser_close. When zero Horizon hosts run, list, clear, and delete execute directly against the profile root (live_host_notified: false). When multiple Horizon windows run for an external caller, clear and delete refuse with ambiguous_host so an open panel in another window is never corrupted; list still succeeds. Symlinks and path traversal are refused with typed codes."
    )]
    async fn browser_profile(
        &self,
        Parameters(input): Parameters<BrowserProfileOperation>,
    ) -> Result<Json<BrowserProfileOutcome>, String> {
        dispatch_browser_profile_for(&self.caller, input).await.map(Json)
    }
}

impl ServerHandler for HorizonMcpServer {
    fn get_info(&self) -> ServerConfig {
        self.browser.get_info()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.horizon_router.has_route(request.name.as_ref()) {
            self.horizon_router
                .call(ToolCallContext::new(self, request, context))
                .await
        } else {
            self.browser.call_tool(request, context).await
        }
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut result = self.browser.list_tools(request, context).await?;
        for tool in &mut result.tools {
            route_dispatch::describe_create_default(tool);
        }
        result.tools.extend(self.horizon_router.list_all());
        Ok(result)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.horizon_router.get(name).cloned().or_else(|| {
            let mut tool = self.browser.get_tool(name)?;
            route_dispatch::describe_create_default(&mut tool);
            Some(tool)
        })
    }
}

async fn dispatch_cast_for(caller: &McpCallerIdentity, operation: CastOperation) -> Result<CastOutcome, String> {
    dispatch_cast_for_at(None, caller, operation, HOST_REQUEST_TIMEOUT, HOST_RESPONSE_HEADROOM).await
}

pub(crate) async fn dispatch_cast_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: CastOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<CastOutcome, String> {
    if !cfg!(target_os = "linux") {
        return Ok(CastOutcome::failed("Casting is supported on Linux only"));
    }
    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(CastOutcome::failed(
                "cast requires HORIZON_BROWSER_HOST_INSTANCE when a Horizon panel actor is set",
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            return Ok(CastOutcome::failed(
                "cast requires a running Horizon window in this Horizon home, or an agent launched inside Horizon",
            ));
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            return Ok(CastOutcome::failed(
                "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window to use cast",
            ));
        }
    };
    dispatch_cast_at(
        root,
        AgentIdentity::new(&actor, Some(&host)),
        operation,
        request_timeout,
        response_headroom,
    )
    .await
}

async fn dispatch_cast_at(
    root: Option<&Path>,
    identity: AgentIdentity<'_>,
    operation: CastOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<CastOutcome, String> {
    if !cfg!(target_os = "linux") {
        return Ok(CastOutcome::failed("Casting is supported on Linux only"));
    }
    let request = match root {
        Some(root) => cast::enqueue_at(root, identity, operation, request_timeout),
        None => cast::enqueue(identity, operation, request_timeout),
    }
    .map_err(|error| error.to_string())?;
    let pending = PendingCastRequest {
        root: root.map(Path::to_path_buf),
        request,
    };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        let result = match pending.root.as_deref() {
            Some(root) => cast::take_result_at(root, &pending.request),
            None => cast::take_result(&pending.request),
        }
        .map_err(|error| error.to_string())?;
        if let Some(result) = result {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            pending.cancel().map_err(|error| error.to_string())?;
            return Ok(CastOutcome::failed(
                "Host did not answer. Inspect status before retrying; the operation may have completed.",
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingCastRequest {
    root: Option<std::path::PathBuf>,
    request: cast::Request,
}

impl PendingCastRequest {
    fn cancel(&self) -> std::io::Result<()> {
        match self.root.as_deref() {
            Some(root) => cast::cancel_at(root, &self.request),
            None => cast::cancel(&self.request),
        }
    }
}

impl Drop for PendingCastRequest {
    fn drop(&mut self) {
        // Async cancellation and result-read failures must also remove unclaimed PINs.
        if let Err(error) = self.cancel() {
            tracing::warn!(%error, "could not remove pending casting request");
        }
    }
}

async fn dispatch_device_panel_for(caller: &McpCallerIdentity, operation: Operation) -> Result<Outcome, String> {
    dispatch_device_panel_for_at(None, caller, operation, HOST_REQUEST_TIMEOUT, HOST_RESPONSE_HEADROOM).await
}

pub(crate) async fn dispatch_device_panel_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: Operation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<Outcome, String> {
    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(Outcome::failed(
                "host_identity_missing",
                "device_panel requires HORIZON_BROWSER_HOST_INSTANCE when a Horizon panel actor is set",
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            return Ok(Outcome::failed(
                "host_unavailable",
                "device_panel requires a running Horizon window in this Horizon home, or an agent launched inside Horizon",
            ));
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            return Ok(Outcome::failed(
                "ambiguous_host",
                "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window to use device_panel",
            ));
        }
    };
    let identity = AgentIdentity::new(&actor, Some(&host));
    let started = Instant::now();
    let request = match root {
        Some(root) => device::enqueue_at(root, identity, operation, request_timeout),
        None => device::enqueue(identity, operation, request_timeout),
    }
    .map_err(|error| error.to_string())?;
    loop {
        let result = match root {
            Some(root) => device::take_result_at(root, &request),
            None => device::take_result(&request),
        }
        .map_err(|error| error.to_string())?;
        if let Some(result) = result {
            return Ok(result);
        }
        if started.elapsed() >= request_timeout + response_headroom {
            return Ok(Outcome::failed(
                "host_timeout",
                "The Horizon host did not answer within 15 seconds. List panels before retrying a mutation; it may have completed. Older hosts do not support device_panel.",
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

fn valid_actor(actor: &str) -> bool {
    !actor.trim().is_empty() && actor.len() <= MAX_ACTOR_BYTES && !actor.chars().any(char::is_control)
}

async fn dispatch_machine_for(
    caller: &McpCallerIdentity,
    operation: MachineOperation,
) -> Result<MachineOutcome, String> {
    dispatch_machine_for_at(None, caller, operation, HOST_REQUEST_TIMEOUT, HOST_RESPONSE_HEADROOM).await
}

pub(crate) async fn dispatch_machine_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: MachineOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<MachineOutcome, String> {
    let op_name = operation.operation_name();
    if let Err(error) = operation.validate() {
        return Ok(MachineOutcome::failed(
            op_name,
            "invalid_input",
            error.to_string(),
            false,
        ));
    }

    let machines_path = root.map_or_else(
        || horizon_core::HorizonHome::resolve().machines_path(),
        |dir| horizon_core::HorizonHome::from_root(dir.to_path_buf()).machines_path(),
    );

    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(MachineOutcome::failed(
                op_name,
                "host_identity_missing",
                "machine requires HORIZON_BROWSER_HOST_INSTANCE when a Horizon panel actor is set",
                false,
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            if matches!(operation, MachineOperation::Open { .. }) {
                return Ok(MachineOutcome::failed(
                    "open",
                    "host_unavailable",
                    "machine open requires a running Horizon window in this Horizon home, or an agent launched inside Horizon",
                    false,
                ));
            }
            return tokio::task::spawn_blocking(move || {
                machine::execute_machines_file_operation(&machines_path, &operation, false)
            })
            .await
            .map_err(|error| error.to_string());
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            if matches!(operation, MachineOperation::Open { .. }) {
                return Ok(MachineOutcome::failed(
                    "open",
                    "ambiguous_host",
                    "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window to use machine open",
                    false,
                ));
            }
            return tokio::task::spawn_blocking(move || {
                machine::execute_machines_file_operation(&machines_path, &operation, false)
            })
            .await
            .map_err(|error| error.to_string());
        }
    };

    let identity = AgentIdentity::new(&actor, Some(&host));
    let request = match root {
        Some(root) => machine::enqueue_at(root, identity, operation, request_timeout),
        None => machine::enqueue(identity, operation, request_timeout),
    }
    .map_err(|error| error.to_string())?;
    let pending = PendingMachineRequest {
        root: root.map(Path::to_path_buf),
        request,
    };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        let result = match pending.root.as_deref() {
            Some(root) => machine::take_result_at(root, &pending.request),
            None => machine::take_result(&pending.request),
        }
        .map_err(|error| error.to_string())?;
        if let Some(result) = result {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            pending.cancel().map_err(|error| error.to_string())?;
            return Ok(MachineOutcome::failed(
                op_name,
                "host_timeout",
                "The Horizon host did not answer within 15 seconds. Run machine list before retrying a mutation; it may have completed.",
                false,
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingMachineRequest {
    root: Option<std::path::PathBuf>,
    request: machine::Request,
}

impl PendingMachineRequest {
    fn cancel(&self) -> std::io::Result<()> {
        match self.root.as_deref() {
            Some(root) => machine::cancel_at(root, &self.request),
            None => machine::cancel(&self.request),
        }
    }
}

impl Drop for PendingMachineRequest {
    fn drop(&mut self) {
        if let Err(error) = self.cancel() {
            tracing::warn!(%error, "could not remove pending machine request");
        }
    }
}

async fn dispatch_browser_profile_for(
    caller: &McpCallerIdentity,
    operation: BrowserProfileOperation,
) -> Result<BrowserProfileOutcome, String> {
    dispatch_browser_profile_for_at(None, caller, operation, HOST_REQUEST_TIMEOUT, HOST_RESPONSE_HEADROOM).await
}

pub(crate) async fn dispatch_browser_profile_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: BrowserProfileOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<BrowserProfileOutcome, String> {
    let op_name = operation.operation_name();
    if let Err(reason) = operation.validate() {
        return Ok(BrowserProfileOutcome::failed(op_name, "invalid_input", reason, false));
    }

    let home = root.map_or_else(horizon_core::HorizonHome::resolve, |dir| {
        horizon_core::HorizonHome::from_root(dir.to_path_buf())
    });

    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(BrowserProfileOutcome::failed(
                op_name,
                "host_identity_missing",
                "browser_profile requires HORIZON_BROWSER_HOST_INSTANCE when a Horizon panel actor is set",
                false,
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            return tokio::task::spawn_blocking(move || {
                let profile_root = effective_profile_root_for_home(&home);
                profile::execute_profile_operation(
                    &profile_root,
                    &operation,
                    &std::collections::BTreeSet::new(),
                    false,
                    false,
                )
            })
            .await
            .map_err(|error| error.to_string());
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            if operation.is_mutating() {
                return Ok(BrowserProfileOutcome::failed(
                    op_name,
                    "ambiguous_host",
                    "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window to clear or delete a browser profile",
                    false,
                ));
            }
            return tokio::task::spawn_blocking(move || {
                let profile_root = effective_profile_root_for_home(&home);
                profile::execute_profile_operation(
                    &profile_root,
                    &operation,
                    &std::collections::BTreeSet::new(),
                    false,
                    false,
                )
            })
            .await
            .map_err(|error| error.to_string());
        }
    };

    let identity = AgentIdentity::new(&actor, Some(&host));
    let request = match root {
        Some(root) => profile::enqueue_at(root, identity, operation, request_timeout),
        None => profile::enqueue(identity, operation, request_timeout),
    }
    .map_err(|error| error.to_string())?;
    let pending = PendingBrowserProfileRequest {
        root: root.map(Path::to_path_buf),
        request,
    };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        let result = match pending.root.as_deref() {
            Some(root) => profile::take_result_at(root, &pending.request),
            None => profile::take_result(&pending.request),
        }
        .map_err(|error| error.to_string())?;
        if let Some(result) = result {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            pending.cancel().map_err(|error| error.to_string())?;
            return Ok(BrowserProfileOutcome::failed(
                op_name,
                "host_timeout",
                "The Horizon host did not answer within 15 seconds. Run browser_profile list before retrying a mutation; it may have completed.",
                false,
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingBrowserProfileRequest {
    root: Option<std::path::PathBuf>,
    request: profile::Request,
}

fn effective_profile_root_for_home(home: &horizon_core::HorizonHome) -> std::path::PathBuf {
    let default_root = profile::default_profile_root(home);
    let browser = horizon_core::Config::read(&home.config_path())
        .ok()
        .flatten()
        .map(|config| config.browser)
        .unwrap_or_default();
    browser.effective_profile_root(&default_root)
}

impl PendingBrowserProfileRequest {
    fn cancel(&self) -> std::io::Result<()> {
        match self.root.as_deref() {
            Some(root) => profile::cancel_at(root, &self.request),
            None => profile::cancel(&self.request),
        }
    }
}

impl Drop for PendingBrowserProfileRequest {
    fn drop(&mut self) {
        if let Err(error) = self.cancel() {
            tracing::warn!(%error, "could not remove pending browser_profile request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_TOOLS: &[&str] = &[
        "app_test",
        "browser_act",
        "browser_audit",
        "browser_close",
        "browser_create",
        "browser_credentials",
        "browser_downloads",
        "browser_duplicate",
        "browser_evaluate",
        "browser_handoff",
        "browser_http_auth",
        "browser_list",
        "browser_navigate",
        "browser_network",
        "browser_network_watch",
        "browser_orientation",
        "browser_panel",
        "browser_profile",
        "browser_provider_devices",
        "browser_provider_usage",
        "browser_query",
        "browser_remote_allocations",
        "browser_resize",
        "browser_screenshot",
        "browser_snapshot",
        "browser_video",
        "browser_visibility",
        "browser_wait",
        "browser_zoom",
        "cast",
        "device_panel",
        "machine",
        "notify_person",
        "sync_simulated_link",
        "test_capabilities",
    ];

    #[test]
    fn browser_create_describes_the_home_default_and_explicit_direct_override() {
        let server = HorizonMcpServer::from_environment();
        let tool = server.get_tool("browser_create").expect("create");
        let text = tool.description.as_deref().expect("description");
        let field = tool.input_schema["properties"]["route"]["description"]
            .as_str()
            .expect("route help");
        for help in [text, field] {
            assert!(help.contains("default_route") && help.contains("direct"), "{help}");
            assert!(!help.contains("for the direct network"), "{help}");
        }
    }

    #[test]
    fn app_test_schema_advertises_the_project_flow_without_account_or_approval_inputs() {
        let server = HorizonMcpServer::from_environment();
        let discovery = server.get_tool("test_capabilities").expect("test capabilities");
        assert!(
            discovery
                .description
                .as_deref()
                .is_some_and(|text| text.contains("app_test"))
        );
        let tool = server.get_tool("app_test").expect("app test");
        let schema = serde_json::Value::Object((*tool.input_schema).clone());
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], serde_json::json!(["request"]));
        assert_eq!(schema["additionalProperties"], false);
        let encoded = schema.to_string();
        for field in [
            "inspect",
            "devices",
            "propose",
            "status",
            "accessibility_id",
            "phone",
            "android",
            "ios",
        ] {
            assert!(encoded.contains(&format!("\"{field}\"")), "missing {field}");
        }
        for field in ["approve", "ticket", "credentials", "path", "endpoint", "url"] {
            assert!(!encoded.contains(&format!("\"{field}\"")), "unexpected {field}");
        }
    }

    #[test]
    fn browser_handoff_schema_advertises_unwatched_cancel_option() {
        let server = HorizonMcpServer::from_environment();
        let tool = server.get_tool("browser_handoff").expect("browser_handoff");
        assert!(
            tool.description
                .as_deref()
                .is_some_and(|desc| desc.contains("cancel=true") && desc.contains("handoff_active")),
            "browser_handoff description must explain unwatched cancel: {:?}",
            tool.description
        );
        let schema = serde_json::Value::Object((*tool.input_schema).clone());
        assert_eq!(schema["required"], serde_json::json!(["panel_id"]));
        assert!(schema["properties"]["cancel"].is_object(), "{schema}");
    }

    #[test]
    fn server_exposes_browserctl_device_panel_and_cast_contract() {
        let server = HorizonMcpServer::from_environment();
        assert_eq!(server.get_info().server_info.name, "horizon-browser");
        let browser_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-browser/SKILL.md"
        ));
        let device_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-device/SKILL.md"
        ));
        let cast_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-cast/SKILL.md"
        ));
        let machines_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/SKILL.md"
        ));
        let sync_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-sync/SKILL.md"
        ));
        let mobile_skill = include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/SKILL.md"
        ));
        for name in EXPECTED_TOOLS {
            assert!(server.get_tool(name).is_some(), "missing MCP tool {name}");
            let skill = match *name {
                "device_panel" => device_skill,
                "cast" => cast_skill,
                "machine" => machines_skill,
                "sync_simulated_link" | "notify_person" => sync_skill,
                "test_capabilities" | "app_test" => mobile_skill,
                _ => browser_skill,
            };
            assert!(skill.contains(name), "bundled skill missing MCP tool {name}");
        }
        assert!(server.get_tool("nonexistent_tool").is_none());

        let mut horizon_tools: Vec<_> = server
            .horizon_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect();
        horizon_tools.sort();
        assert_eq!(
            horizon_tools,
            vec![
                "app_test",
                "browser_credentials",
                "browser_profile",
                "browser_route",
                "cast",
                "device_panel",
                "machine",
                "notify_person",
                "sync_simulated_link",
                "test_capabilities"
            ]
        );
        let schemas = serde_json::to_string(&server.horizon_router.list_all()).unwrap_or_default();
        assert!(!schemas.contains("browser_ws"));
        assert!(!schemas.contains("manifest_path"));
        assert!(!schemas.contains("cdp_endpoint"));

        for (tool_name, nested_props) in [("device_panel", &["ssh", "identity"][..]), ("cast", &["source"][..])] {
            let tool = server.get_tool(tool_name).expect("registered tool");
            let schema = serde_json::Value::Object((*tool.input_schema).clone());
            assert_eq!(schema["type"], "object", "{tool_name} root type");
            assert!(schema.get("$ref").is_none(), "{tool_name} must not have root $ref");
            let props = schema["properties"].as_object().expect("tool properties");
            assert_eq!(props["operation"]["type"], "string", "{tool_name} operation type");
            for prop in nested_props {
                let reference = props[*prop]["$ref"].as_str().expect("nested object reference");
                let name = reference.strip_prefix("#/$defs/").expect("local definition");
                assert_eq!(schema["$defs"][name]["type"], "object", "{tool_name} {prop} definition");
            }
        }
        let cred_tool = server
            .get_tool("browser_credentials")
            .expect("browser_credentials tool");
        let cred_schema = serde_json::Value::Object((*cred_tool.input_schema).clone());
        assert_eq!(cred_schema["type"], "object");
        assert!(cred_schema.get("$ref").is_none());
        let cred_encoded = cred_schema.to_string();
        for field in ["status", "unlock", "provider", "timeout_millis"] {
            assert!(
                cred_encoded.contains(&format!("\"{field}\"")),
                "browser_credentials schema missing {field}"
            );
        }
        for forbidden in ["password", "secret", "token", "endpoint"] {
            assert!(
                !cred_encoded.contains(&format!("\"{forbidden}\"")),
                "browser_credentials schema must never accept {forbidden}"
            );
        }
    }

    #[test]
    fn device_panel_advertises_managed_desktop_by_alias() {
        let server = HorizonMcpServer::from_environment();
        let tool = server.get_tool("device_panel").expect("device_panel tool");
        let props = &tool.input_schema["properties"];
        assert!(
            props["operation"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .any(|op| op == "managed_desktop")
        );
        assert_eq!(props["target_id"]["type"], "string");
        assert_eq!(props["target_id"]["maxLength"], 48);
        assert_eq!(props["request_control"]["type"], "boolean");
    }

    #[test]
    fn sync_simulated_link_tools_list_schema_names_every_new_field() {
        let server = HorizonMcpServer::from_environment();
        let sim_tool = server
            .get_tool("sync_simulated_link")
            .expect("sync_simulated_link tool");
        let sim_input = serde_json::to_string(&*sim_tool.input_schema).expect("serialize input schema");
        for field in [
            "start",
            "stop",
            "status",
            "reset",
            "profile",
            "custom",
            "schedule",
            "duration_secs",
            "delay_ms",
            "jitter_ms",
            "loss_percent",
            "down_kbit",
            "up_kbit",
            "blackout_every_secs",
            "blackout_for_secs",
            "seconds",
        ] {
            assert!(
                sim_input.contains(&format!("\"{field}\"")),
                "sync_simulated_link input schema missing `{field}`: {sim_input}"
            );
        }
        let sim_output = serde_json::to_string(&sim_tool.output_schema).expect("serialize output schema");
        for field in [
            "away_connected",
            "active",
            "profile",
            "custom",
            "remaining_secs",
            "schedule",
            "step",
            "total_steps",
            "step_remaining_secs",
            "measurements",
            "elapsed_ms",
            "up",
            "down",
            "bytes_forwarded",
            "frames_forwarded",
            "frames_dropped_by_loss",
            "frames_delayed",
            "delay_p50_ms",
            "delay_p95_ms",
            "delay_max_ms",
            "blackout_count",
            "blackout_total_ms",
            "blackout_in_progress",
            "reconnects_seen",
            "first_frame_after_reconnect_ms",
        ] {
            assert!(
                sim_output.contains(&format!("\"{field}\"")),
                "sync_simulated_link output schema missing `{field}`: {sim_output}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn external_caller_resolves_single_live_host_and_refuses_zero_or_multiple() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "nonce123");
        assert!(matches!(&caller, McpCallerIdentity::External { actor } if actor == "horizon:external:nonce123"));

        // Zero running hosts -> refused without touching queue.
        let none = dispatch_device_panel_for_at(
            Some(root.path()),
            &caller,
            Operation::List,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("outcome");
        assert!(matches!(none, Outcome::Failed { ref code, .. } if code == "host_unavailable"));
        assert!(!root.path().join("runtime/device-panel-requests").exists());

        // Single live host -> enqueues and receives host answer dynamically.
        let lease_one = live_host::LiveHostLease::acquire_at(root.path(), "host-one").expect("lease one");
        let root_path = root.path().to_path_buf();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = device::claim_at(&root_path, "host-one").expect("claim");
                if let Some(req) = requests.first() {
                    assert_eq!(req.actor, "horizon:external:nonce123");
                    device::complete_at(&root_path, req, Outcome::Panels { panels: Vec::new() }).expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no request reached host-one");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let answered = dispatch_device_panel_for_at(
            Some(root.path()),
            &caller,
            Operation::List,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("answered");
        responder.join().expect("responder joined");
        assert!(matches!(answered, Outcome::Panels { ref panels } if panels.is_empty()));

        // Two live hosts -> refuses external caller, while injected Shell panel caller still routes to its host.
        let lease_two = live_host::LiveHostLease::acquire_at(root.path(), "host-two").expect("lease two");
        let ambiguous = dispatch_device_panel_for_at(
            Some(root.path()),
            &caller,
            Operation::List,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("ambiguous");
        assert!(matches!(ambiguous, Outcome::Failed { ref code, .. } if code == "ambiguous_host"));

        let shell_caller = McpCallerIdentity::from_env_values(
            None,
            Some(live_host::panel_actor("shell-9")),
            Some("host-two".into()),
            "nonce999",
        );
        let root_path = root.path().to_path_buf();
        let shell_responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = device::claim_at(&root_path, "host-two").expect("claim");
                if let Some(req) = requests.first() {
                    assert_eq!(req.actor, "horizon:panel:shell-9:nonce999");
                    device::complete_at(&root_path, req, Outcome::Panels { panels: Vec::new() }).expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no request reached host-two");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let shell_answered = dispatch_device_panel_for_at(
            Some(root.path()),
            &shell_caller,
            Operation::List,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("shell answered");
        shell_responder.join().expect("shell responder");
        assert!(matches!(shell_answered, Outcome::Panels { .. }));
        drop((lease_one, lease_two));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cast_host_rejection_and_pair_timeout_cleanup() {
        let root = tempfile::tempdir().expect("isolated root");
        let host = manifest::host_instance().to_owned();
        let identity = AgentIdentity::new("horizon:casting-client", Some(&host));

        // Host rejection surfaces in CastOutcome::error.
        let root_path = root.path().to_path_buf();
        let host_clone = host.clone();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = cast::claim_at(&root_path, &host_clone).expect("claim cast request");
                if let Some(request) = requests.first() {
                    cast::complete_at(&root_path, request, CastOutcome::failed("Source outside workspace"))
                        .expect("complete rejection");
                    return;
                }
                assert!(Instant::now() < deadline, "no cast request reached host");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let rejected = dispatch_cast_at(
            Some(root.path()),
            identity,
            CastOperation::Start {
                receiver_id: "synthetic-tv".into(),
                source: cast::CastSource::Panel { id: "foreign".into() },
                orientation: cast::CastOrientation::Landscape,
                resolution: cast::CastResolution::FullHd1080,
            },
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("host outcome");
        responder.join().expect("responder joined");
        assert_eq!(rejected.error.as_deref(), Some("Source outside workspace"));

        // Timeout cleans up an unclaimed Pair PIN from the queue directory.
        let timed_out = dispatch_cast_at(
            Some(root.path()),
            identity,
            CastOperation::Pair {
                receiver_id: "synthetic-tv".into(),
                pin: "1234".into(),
            },
            Duration::from_millis(50),
            Duration::from_millis(50),
        )
        .await
        .expect("timeout outcome");
        assert!(
            timed_out
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Host did not answer")),
            "{timed_out:?}"
        );
        let queue = root.path().join("runtime/cast-requests");
        assert!(queue.is_dir(), "request was enqueued");
        assert!(!std::fs::read_dir(queue).expect("queue").any(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .ends_with(".request.json")
        }));
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn unsupported_casting_returns_error_without_enqueueing() {
        let root = tempfile::tempdir().expect("isolated root");
        let host = manifest::host_instance().to_owned();
        let identity = AgentIdentity::new("horizon:casting-client", Some(&host));
        let outcome = dispatch_cast_at(
            Some(root.path()),
            identity,
            CastOperation::Status,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("unsupported outcome");
        assert_eq!(outcome.error.as_deref(), Some("Casting is supported on Linux only"));
        assert!(!root.path().join("runtime/cast-requests").exists());
    }

    #[cfg(unix)]
    fn sample_machine_set_op() -> MachineOperation {
        MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
            name: "gpu-box".into(),
            host: "203.0.113.10".into(),
            user: Some("root".into()),
            port: Some(22022),
            folder: Some("/workspace".into()),
            provider: Some("RunPod".into()),
            size: Some("NVIDIA A40".into()),
            place: Some("EU-SE-1".into()),
            price_per_hour: Some("$0.59/h".into()),
            ..horizon_core::machines_file::RegisteredMachinePatch::default()
        }))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn machine_dispatch_falls_back_atomically_when_zero_or_multiple_hosts() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "machnonce");
        let open_gpu = || MachineOperation::Open {
            name: "gpu-box".into(),
            session: None,
            preset: None,
            folder: None,
            place_workspace: None,
        };

        // Zero running hosts: Set works atomically (live_host_notified: false); Open refuses host_unavailable.
        let set_offline = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            sample_machine_set_op(),
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("offline set");
        assert!(set_offline.ok && !set_offline.live_host_notified);
        assert_eq!(set_offline.machines.as_ref().map(Vec::len), Some(1));
        assert!(!root.path().join("runtime/machine-requests").exists());

        let open_offline = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            open_gpu(),
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("offline open");
        assert_eq!(open_offline.code.as_deref(), Some("host_unavailable"));

        // Multiple running hosts: Open refuses ambiguous_host; Remove executes atomically directly.
        let lease_one = live_host::LiveHostLease::acquire_at(root.path(), "host-one").expect("lease one");
        let lease_two = live_host::LiveHostLease::acquire_at(root.path(), "host-two").expect("lease two");
        let open_ambiguous = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            open_gpu(),
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("ambiguous open");
        assert_eq!(open_ambiguous.code.as_deref(), Some("ambiguous_host"));

        let remove_multi = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            MachineOperation::Remove { name: "gpu-box".into() },
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("multi-host remove");
        assert!(remove_multi.ok && !remove_multi.live_host_notified);
        assert_eq!(remove_multi.machines.as_ref().map(Vec::len), Some(0));
        drop((lease_one, lease_two));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn machine_dispatch_routes_to_single_live_host_and_rejects_invalid_input() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "machlive");

        let invalid = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            MachineOperation::Remove { name: "-evil".into() },
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("invalid input");
        assert!(!invalid.ok);
        assert_eq!(invalid.code.as_deref(), Some("invalid_input"));

        let lease = live_host::LiveHostLease::acquire_at(root.path(), "host-one").expect("lease");
        let root_path = root.path().to_path_buf();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = machine::claim_at(&root_path, "host-one").expect("claim");
                if let Some(req) = requests.first() {
                    let machines_path = horizon_core::HorizonHome::from_root(root_path.clone()).machines_path();
                    let outcome = machine::execute_machines_file_operation(&machines_path, &req.operation, true);
                    machine::complete_at(&root_path, req, outcome).expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no machine request reached host-one");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let live_set = dispatch_machine_for_at(
            Some(root.path()),
            &caller,
            sample_machine_set_op(),
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("live set");
        responder.join().expect("responder joined");
        assert!(live_set.ok && live_set.live_host_notified);
        assert_eq!(live_set.machines.as_ref().map(Vec::len), Some(1));
        drop(lease);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_profile_dispatch_covers_offline_live_host_and_multi_host_guards() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "prof1");
        let p_dir = horizon_core::HorizonHome::from_root(root.path().to_path_buf()).browser_profile_dir("p1");
        std::fs::create_dir_all(p_dir.join("chromium")).expect("chromium dir");
        std::fs::write(p_dir.join("chromium/Cookies"), b"secret-cookie").expect("cookies");

        // Zero running hosts -> executes directly against profile root.
        let listed = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::List,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("list");
        assert!(listed.ok && !listed.live_host_notified);
        assert_eq!(listed.profiles.as_ref().map(Vec::len), Some(1));

        let cleared = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::Clear {
                profile_id: "p1".into(),
                backend: None,
            },
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("clear");
        assert!(cleared.ok && !cleared.live_host_notified);
        assert!(p_dir.is_dir() && !p_dir.join("chromium").exists());

        // Two live hosts -> refuses mutating delete with ambiguous_host while list succeeds.
        let lease_one = live_host::LiveHostLease::acquire_at(root.path(), "host-one").expect("lease one");
        let lease_two = live_host::LiveHostLease::acquire_at(root.path(), "host-two").expect("lease two");
        let ambiguous = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::Delete {
                profile_id: "p1".into(),
            },
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("ambiguous delete");
        assert!(!ambiguous.ok);
        assert_eq!(ambiguous.code.as_deref(), Some("ambiguous_host"));
        assert!(p_dir.exists());
        drop(lease_two);

        // Single live host -> routes through queue and deletes profile.
        let root_path = root.path().to_path_buf();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = profile::claim_at(&root_path, "host-one").expect("claim");
                if let Some(req) = requests.first() {
                    let outcome = profile::execute_profile_operation(
                        &root_path.join("browser-profiles"),
                        &req.operation,
                        &std::collections::BTreeSet::new(),
                        false,
                        true,
                    );
                    profile::complete_at(&root_path, req, outcome).expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no browser_profile request reached host-one");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let deleted = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::Delete {
                profile_id: "p1".into(),
            },
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("live delete");
        responder.join().expect("responder joined");
        assert!(deleted.ok && deleted.live_host_notified);
        assert!(!p_dir.exists());
        drop(lease_one);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn offline_browser_profile_respects_configured_profile_root() {
        let root = tempfile::tempdir().expect("isolated root");
        let custom_root = root.path().join("custom-profiles");
        let home = horizon_core::HorizonHome::from_root(root.path().to_path_buf());
        let mut config = horizon_core::Config::default();
        config.browser.profile_root = Some(custom_root.clone());
        horizon_core::Config::save(&home.config_path(), &config).expect("save config");

        let p_dir = config
            .browser
            .panel_profile_dir_with_default_root("custom-p1", &profile::default_profile_root(&home));
        std::fs::create_dir_all(p_dir.join("chromium")).expect("chromium dir");
        std::fs::write(p_dir.join("chromium/Cookies"), b"custom-cookie").expect("cookies");

        let caller = McpCallerIdentity::from_env_values(None, None, None, "profcust");
        let listed = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::List,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("list");
        assert!(listed.ok && !listed.live_host_notified);
        assert_eq!(
            listed
                .profiles
                .as_ref()
                .map(|p| p.iter().map(|e| e.profile_id.as_str()).collect::<Vec<_>>()),
            Some(vec!["custom-p1"])
        );

        let cleared = dispatch_browser_profile_for_at(
            Some(root.path()),
            &caller,
            BrowserProfileOperation::Clear {
                profile_id: "custom-p1".into(),
                backend: None,
            },
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("clear");
        assert!(cleared.ok);
        assert!(p_dir.is_dir() && !p_dir.join("chromium").exists());
    }
}
