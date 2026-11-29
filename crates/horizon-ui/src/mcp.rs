//! Horizon's stdio MCP server: composes `browserctl_mcp::HorizonBrowserMcp`
//! (all `browser_*` tools) with Horizon's native VNC `device_panel` tool.

use std::time::{Duration, Instant};

use horizon_core::browser::manifest::{
    self, AgentIdentity, HOST_INSTANCE_ENV,
    device::{self, DevicePanelInput, Operation, Outcome},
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
const DEVICE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DEVICE_RESPONSE_HEADROOM: Duration = Duration::from_secs(5);
const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Failure while serving MCP over the process standard streams.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StdioServerError {
    #[error("could not initialize MCP stdio transport: {0}")]
    Initialize(String),
    #[error("MCP stdio service task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// Serve Horizon's agent MCP contract (`browser_*` + `device_panel`) over stdio.
pub(crate) async fn serve_stdio() -> Result<(), StdioServerError> {
    let service = HorizonMcpServer::from_environment()
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| StdioServerError::Initialize(error.to_string()))?;
    service.waiting().await?;
    Ok(())
}

#[derive(Clone, Debug)]
struct HorizonMcpServer {
    browser: browserctl_mcp::HorizonBrowserMcp,
    actor: String,
    host_instance: Option<String>,
    device_router: ToolRouter<Self>,
}

impl HorizonMcpServer {
    fn from_environment() -> Self {
        let fallback = format!("horizon-mcp:{}", std::process::id());
        let env_actor = std::env::var("HORIZON_BROWSER_ACTOR")
            .ok()
            .filter(|value| valid_actor(value));
        let env_host_instance = std::env::var(HOST_INSTANCE_ENV)
            .ok()
            .filter(|value| manifest::valid_host_instance(value));
        let (actor, host_instance) = env_actor.map_or((fallback, None), |actor| (actor, env_host_instance));
        Self {
            browser: browserctl_mcp::HorizonBrowserMcp::from_environment(),
            actor,
            host_instance,
            device_router: Self::tool_router(),
        }
    }

    fn identity(&self) -> AgentIdentity<'_> {
        AgentIdentity::new(&self.actor, self.host_instance.as_deref())
    }
}

#[tool_router]
impl HorizonMcpServer {
    #[tool(
        name = "device_panel",
        description = "Manage native Device viewers in the calling agent's current Horizon workspace; they are read-only for agents (a person may turn Interact on in the UI, no operation can). Operations: create(endpoint,identity?,ssh?), list, inspect(panel_id), visibility(panel_id,visible), reveal(panel_id), reconnect(panel_id), screenshot(panel_id,copy_to_clipboard?), close(panel_id). Screenshot returns a private PNG of the full connected desktop, excluding local crop/scale controls, with dimensions; copy_to_clipboard defaults false and clipboard_requested reports native host dispatch only. The latest eight exports survive until panel close or normal host exit. Screenshots do not change visibility, focus, canvas or Interact; disconnected/stopped/no-frame viewers refuse capture. Optional identity contains creator-supplied machine_name, hostname, numeric ip_addresses and tailscale_name, not verified identity. Optional ssh {host,user?,port?} reaches endpoint on that host's loopback through an SSH tunnel (ssh -W) using the Horizon machine's own SSH configuration and keys; the host must already be trusted in known_hosts, and never pass credentials, key paths or ssh options. An untrusted host is a refusal, not an unreachable host: while connection is disconnected, connection_failure types it as host_not_trusted or host_key_changed, with the ssh host and port, the observed key type and SHA256 fingerprint when a probe saw one, and the action a person takes; the probe repeats the tunnel's own ssh configuration, so the fingerprint is the key ssh saw, and it is absent when a ProxyJump, ProxyCommand or HostKeyAlias keeps a direct probe from repeating that connection; no operation trusts a host, and Horizon accepts no key, fingerprint or ssh option. Inspect/list report ssh for tunnelled viewers. Inspect/list return identity and server details (name and desktop_size); server details are last-observed when disconnected and cleared on reconnect. Endpoints must be explicit numeric loopback addresses with nonzero ports. Create returns a stable id immediately, not proof of a live image: inspect connection, image_received, image_displayed and frame_sequence. Viewers that are not drawn (hidden, off canvas, behind a fullscreen panel) keep receiving and keep uploading about once a second, so image_received and frame_sequence stay live evidence while image_displayed is false; received_frame_sequence counts worker image updates independently of those uploads. Both reset on reconnect; neither is a heartbeat, so an unchanged desktop is not a connection failure. A viewer displayed earlier in this connection (last_displayed_age_millis present) that now reports not_rendered with exclusion outside_canvas was navigated away from by the person: keep testing and recording, do not pause, and do not reveal just to advance counters. Visible means host presentation state; image_displayed describes the latest completed UI frame. New hosts return diagnostics with decoded frames, sampling pause, frame ages and presentation reason. Static frames alone never prove a stalled stream. Reveal is for first presentation only: once this viewer has presented a non-discarded image, it returns navigation_preserved without changing visibility, fullscreen, focus or canvas, including after reconnect or ownership transfer. Restored viewers also return navigation_preserved when prior display history is unavailable: reconnect grants transport ownership, never navigation permission. Continue background testing and inspect; use the UI to return to the viewer. Never close/recreate a viewer to bypass this protection. The first Reveal brings an owned viewer into view without reconnecting or stealing keyboard focus, then answers once the host has drawn the connected image after the reveal (image_displayed true), or after at most three seconds with the observation explaining why not (presentation and diagnostics.host.exclusion); stopped or disconnected viewers answer at once. In the reveal answer image_displayed is true only for a draw after the reveal applied; presentation still describes the latest pass. A host that runs no UI frames cannot draw the viewer and answers when the bound expires. A drawn image proves presentation, not motion. Do not ask a human to verify visibility. Reconnect explicitly acquires an unowned/restored viewer; another owner's viewer cannot be mutated. Video records the full VNC desktop as private WebM: operation video with action start, status, or stop. It requires the exact owning agent for every action, continues offscreen, has no audio, targets 5 fps at the full desktop size, and stops on disconnect, after five minutes, or at 256 MiB. The host writes a frame only when the desktop changed, so a screen that changes less often keeps every state and reports a low effective_fps. recording.capture.quality is unknown, good, degraded or poor: degraded and poor mean the host wrote fewer of the states the desktop offered than it could, so a brief state can be absent, and that must be reported instead of claiming motion evidence. Stop is asynchronous; poll status until recording.capture.active and recording.finalizing are both false, then check encoder_failed, quality, frames_encoded and frames_offered before using the host-local path. Copy the file before panel close or four subsequent recordings. Close releases only the owned viewer connection and never terminates its target. Restores never reconnect automatically. Requires a supporting Horizon host; host response is bounded to 15 seconds. Native input is separate, through explicitly configured standalone device CLI/MCP targets."
    )]
    async fn device_panel(&self, Parameters(input): Parameters<DevicePanelInput>) -> Result<Json<Outcome>, String> {
        dispatch_device_panel(self.identity(), input.into_operation())
            .await
            .map(Json)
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
        if request.name == "device_panel" {
            self.device_router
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
        result.tools.extend(self.device_router.list_all());
        Ok(result)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.device_router
            .get(name)
            .cloned()
            .or_else(|| self.browser.get_tool(name))
    }
}

async fn dispatch_device_panel(identity: AgentIdentity<'_>, operation: Operation) -> Result<Outcome, String> {
    let started = Instant::now();
    let request = device::enqueue(identity, operation, DEVICE_REQUEST_TIMEOUT).map_err(|error| error.to_string())?;
    loop {
        if let Some(result) = device::take_result(&request).map_err(|error| error.to_string())? {
            return Ok(result);
        }
        if started.elapsed() >= DEVICE_REQUEST_TIMEOUT + DEVICE_RESPONSE_HEADROOM {
            return Ok(Outcome::failed(
                "host_timeout",
                "The Horizon host did not answer within 15 seconds. List panels before retrying a mutation; it may have completed. Older hosts do not support device_panel.",
            ));
        }
        tokio::time::sleep(DEVICE_POLL_INTERVAL).await;
    }
}

fn valid_actor(actor: &str) -> bool {
    !actor.trim().is_empty() && actor.len() <= MAX_ACTOR_BYTES && !actor.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_TOOLS: &[&str] = &[
        "browser_act",
        "browser_audit",
        "browser_close",
        "browser_create",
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
        "device_panel",
    ];

    #[test]
    fn server_exposes_browserctl_and_device_panel_contract() {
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
        for name in EXPECTED_TOOLS {
            assert!(server.get_tool(name).is_some(), "missing MCP tool {name}");
            let skill = if *name == "device_panel" {
                device_skill
            } else {
                browser_skill
            };
            assert!(skill.contains(name), "bundled skill missing MCP tool {name}");
        }
        assert!(server.get_tool("nonexistent_tool").is_none());

        let device_tools = server.device_router.list_all();
        assert_eq!(device_tools.len(), 1);
        assert_eq!(device_tools[0].name, "device_panel");
        let schemas = serde_json::to_string(&device_tools).unwrap_or_default();
        assert!(!schemas.contains("browser_ws"));
        assert!(!schemas.contains("manifest_path"));
        assert!(!schemas.contains("cdp_endpoint"));
    }
}
