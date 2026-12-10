//! Exact allowlist and classification tables for `background_work_guard`.
//!
//! Every table is enforced bidirectionally: an unlisted occurrence fails, a
//! stale entry whose code no longer matches fails, duplicate entries fail, and
//! each table's exact length is asserted so silent growth is caught in review.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnClass {
    Ticketed,
    PanelOutput,
    NotWindow,
}

pub(crate) const REGISTRY_FILE: &str = "crates/horizon-core/src/background_work.rs";
pub(crate) const REGISTRY_EXPECTED_SPAWNS: usize = 1;

pub(crate) const G1_EXTRA_FILES: &[&str] = &[
    "crates/horizon-ui/src/clipboard_image.rs",
    "crates/horizon-ui/src/device_widget/recording.rs",
    "crates/horizon-ui/src/pasted_path_check.rs",
    "crates/horizon-ui/src/primary_selection.rs",
];

/// Non-spawning `horizon-core` files that throttle submissions into a
/// `Ticketed` worker and therefore belong in G3's guarded scope.
pub(crate) const G3_EXTRA_CORE_FILES: &[&str] = &["crates/horizon-core/src/panel/conversation/source.rs"];

pub(crate) const G1_ALLOWLIST_EXPECTED_LEN: usize = 28;
pub(crate) const G1_ALLOWLIST_EXPECTED_SPAWNS: usize = 37;

pub(crate) const G1_ALLOWLIST: &[(&str, usize, &str)] = &[
    (
        "crates/horizon-ui/src/app/attention/worker.rs",
        1,
        "agent attention ledger worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/browser_host_io.rs",
        1,
        "browser coordination worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/casting/mod.rs",
        2,
        "Linux casting pairing and discovery threads (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/casting/scaling.rs",
        1,
        "Linux casting frame scaler worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/conversation_composer.rs",
        1,
        "composer attachment validation worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/device_request_pump.rs",
        1,
        "native event-loop device request pump (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/keep_running.rs",
        1,
        "window-wake file claim worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/machine_watch.rs",
        1,
        "machine-watch reconcile worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/panels/remote_conversation_images.rs",
        1,
        "sync mirror conversation image worker (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/panels/session_deletion.rs",
        1,
        "saved session deletion worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/reconnect.rs",
        1,
        "interactive SSH reconnect probe (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/remote_hosts.rs",
        1,
        "remote host catalog discovery worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        2,
        "startup bootstrap and session catalog refresh workers (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/session_pickup.rs",
        1,
        "agent session pickup reader (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/settings_io.rs",
        1,
        "settings store save/reload worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/ssh_upload/worker.rs",
        3,
        "interactive SSH file upload worker threads (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync.rs",
        1,
        "Device Sync controller thread (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        2,
        "Device Sync remote model switch action workers (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/away_ctrl.rs",
        1,
        "Device Sync away saved-home probe (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_open.rs",
        2,
        "Device Sync remote file preview workers (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_upload.rs",
        1,
        "Device Sync remote file upload worker (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/clipboard_image.rs",
        1,
        "clipboard image PNG writer (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/device_widget/recording.rs",
        2,
        "VNC device recording encoder threads (only active while recording; PR 3)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/clone_step_driver.rs",
        1,
        "interactive repository clone driver (only when cloning in picker; PR 3)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/github.rs",
        2,
        "GitHub picker status and suggested-root workers (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/local.rs",
        1,
        "interactive local folder candidate scan (only when picker opens; PR 3)",
    ),
    (
        "crates/horizon-ui/src/pasted_path_check.rs",
        1,
        "pasted path file-existence worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/primary_selection.rs",
        2,
        "Linux primary selection reader and owner threads (pending worker migration)",
    ),
];

pub(crate) const G2_CLASSIFIED_EXPECTED_LEN: usize = 53;
pub(crate) const G2_TICKETED_EXPECTED_LEN: usize = 23;

pub(crate) const G2_CLASSIFIED: &[(&str, usize, SpawnClass, &str)] = &[
    // horizon-ui outside G1 (all NotWindow: native event loop, CLI/MCP daemon, opt-in profiler)
    (
        "crates/horizon-ui/src/desktop_profile.rs",
        1,
        SpawnClass::NotWindow,
        "opt-in UI profile file writer",
    ),
    (
        "crates/horizon-ui/src/home_cli/daemon.rs",
        2,
        SpawnClass::NotWindow,
        "headless home daemon signal watcher thread and tokio current-thread runtime",
    ),
    (
        "crates/horizon-ui/src/home_cli/ipc.rs",
        1,
        SpawnClass::NotWindow,
        "headless home Unix control socket accept loop",
    ),
    (
        "crates/horizon-ui/src/main.rs",
        1,
        SpawnClass::NotWindow,
        "standalone browser MCP stdio server tokio runtime",
    ),
    (
        "crates/horizon-ui/src/mcp.rs",
        4,
        SpawnClass::NotWindow,
        "standalone browser MCP server spawn_blocking dispatch handlers",
    ),
    (
        "crates/horizon-ui/src/native_app/pinch.rs",
        1,
        SpawnClass::NotWindow,
        "X11 trackpad pinch input reader",
    ),
    (
        "crates/horizon-ui/src/native_app/signal.rs",
        2,
        SpawnClass::NotWindow,
        "desktop termination signal watcher thread and tokio current-thread runtime",
    ),
    (
        "crates/horizon-ui/src/native_app/transfer.rs",
        1,
        SpawnClass::NotWindow,
        "native window drag-drop file transfer pool",
    ),
    // other workspace crates (NotWindow: hub server and test network simulator)
    (
        "crates/horizon-hub/src/server.rs",
        3,
        SpawnClass::NotWindow,
        "Device Sync hub HTTP/WebSocket listener and connection threads",
    ),
    (
        "crates/horizon-netsim/src/proxy.rs",
        3,
        SpawnClass::NotWindow,
        "test network simulator proxy accept and relay threads",
    ),
    // horizon-core: window-owned workers (Ticketed; pending worker migration)
    (
        "crates/horizon-core/src/browser/file_chooser.rs",
        1,
        SpawnClass::Ticketed,
        "file chooser directory listing worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/browser/remote_usage.rs",
        1,
        SpawnClass::Ticketed,
        "remote browser provider usage worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/conversation_assets/worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation image probe/decode worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/dir_search.rs",
        1,
        SpawnClass::Ticketed,
        "directory search lookup worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/dir_search/checkouts.rs",
        1,
        SpawnClass::Ticketed,
        "local checkout cache scan worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/named_secrets/workbench.rs",
        1,
        SpawnClass::Ticketed,
        "named secrets vault worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/panel/conversation/find_worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation find worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/panel/conversation/worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation document builder worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/recent_folders/worker.rs",
        1,
        SpawnClass::Ticketed,
        "recent folders persistence worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/remote_browser_credential/workbench.rs",
        1,
        SpawnClass::Ticketed,
        "OS credential store workbench worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/repo_clone/child.rs",
        1,
        SpawnClass::Ticketed,
        "repository clone child output reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/repo_clone/github.rs",
        3,
        SpawnClass::Ticketed,
        "GitHub CLI status and repo-list workers (PR 3)",
    ),
    (
        "crates/horizon-core/src/repo_clone/job.rs",
        2,
        SpawnClass::Ticketed,
        "repository clone job and stderr reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        1,
        SpawnClass::Ticketed,
        "durable session store writer thread (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/sync/agent_models.rs",
        1,
        SpawnClass::Ticketed,
        "agent model catalog refresh worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/conversation/pictures/worker.rs",
        1,
        SpawnClass::Ticketed,
        "sync conversation picture worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/device_video/library.rs",
        1,
        SpawnClass::Ticketed,
        "OpenH264 codec download worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/discover.rs",
        2,
        SpawnClass::Ticketed,
        "tailnet home discovery worker and pipe readers (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/discover/probe.rs",
        2,
        SpawnClass::Ticketed,
        "concurrent sync probe workers (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/folder_list.rs",
        1,
        SpawnClass::Ticketed,
        "sync remote folder list worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/panel_file_worker.rs",
        1,
        SpawnClass::Ticketed,
        "sync panel file read worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/panel_upload_client.rs",
        1,
        SpawnClass::Ticketed,
        "sync panel upload chunk reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        2,
        SpawnClass::Ticketed,
        "sync remote repo clone probe workers (PR 3)",
    ),
    // horizon-core: PanelOutput (PTY lifecycle, panel holder, remote browser views)
    (
        "crates/horizon-core/src/board.rs",
        1,
        SpawnClass::PanelOutput,
        "panel launch work-store handoff probe",
    ),
    (
        "crates/horizon-core/src/board/shutdown.rs",
        1,
        SpawnClass::PanelOutput,
        "forced browser shutdown thread during exit",
    ),
    (
        "crates/horizon-core/src/browser/remote_host/client.rs",
        1,
        SpawnClass::PanelOutput,
        "remote browser host stdio reader",
    ),
    (
        "crates/horizon-core/src/browser/remote_host/view.rs",
        2,
        SpawnClass::PanelOutput,
        "remote browser frame pump and shutdown grace thread",
    ),
    (
        "crates/horizon-core/src/panel/spawn/start.rs",
        1,
        SpawnClass::PanelOutput,
        "aborted panel start holder cleanup",
    ),
    (
        "crates/horizon-core/src/panel/termination.rs",
        1,
        SpawnClass::PanelOutput,
        "panel PTY exit watchdog",
    ),
    (
        "crates/horizon-core/src/panel_holder/mod.rs",
        2,
        SpawnClass::PanelOutput,
        "panel holder child reap and test server threads",
    ),
    (
        "crates/horizon-core/src/panel_holder/serve.rs",
        6,
        SpawnClass::PanelOutput,
        "panel holder daemon accept, child, reader, and input threads",
    ),
    (
        "crates/horizon-core/src/terminal/lifecycle.rs",
        6,
        SpawnClass::PanelOutput,
        "terminal PTY event-loop teardown and async join helpers",
    ),
    // horizon-core: NotWindow (infrastructure, sync daemons, notifications, SSH forwarders)
    (
        "crates/horizon-core/src/config/sync/identity.rs",
        1,
        SpawnClass::NotWindow,
        "one-time machine-ID cache warm with no UI wake",
    ),
    (
        "crates/horizon-core/src/machine_forward.rs",
        1,
        SpawnClass::NotWindow,
        "SSH port-forward supervisor thread",
    ),
    (
        "crates/horizon-core/src/machine_forward/worker.rs",
        1,
        SpawnClass::NotWindow,
        "SSH port-forward stderr reader",
    ),
    (
        "crates/horizon-core/src/machine_watch/reader.rs",
        1,
        SpawnClass::NotWindow,
        "remote machine watch stderr reader",
    ),
    (
        "crates/horizon-core/src/machine_watch/supervisor.rs",
        1,
        SpawnClass::NotWindow,
        "remote machine watch SSH reader thread",
    ),
    (
        "crates/horizon-core/src/notify/sink.rs",
        2,
        SpawnClass::NotWindow,
        "desktop notification subprocess runner and stream drainer",
    ),
    (
        "crates/horizon-core/src/process.rs",
        1,
        SpawnClass::NotWindow,
        "one-time process start-time cache warm with no UI wake",
    ),
    (
        "crates/horizon-core/src/sync.rs",
        2,
        SpawnClass::NotWindow,
        "Device Sync publisher daemon and bounded stop helper",
    ),
    (
        "crates/horizon-core/src/sync/home/network_proxy.rs",
        3,
        SpawnClass::NotWindow,
        "Device Sync home network proxy listener and relay threads",
    ),
    (
        "crates/horizon-core/src/sync/home/tailnet/process.rs",
        1,
        SpawnClass::NotWindow,
        "tailscale CLI output stream reader",
    ),
    (
        "crates/horizon-core/src/sync/subscriber.rs",
        2,
        SpawnClass::NotWindow,
        "Device Sync subscriber daemon and bounded stop helper",
    ),
];

pub(crate) const G3_ALLOWLIST_EXPECTED_LEN: usize = 194;

/// Exact allowlist of wall-clock comparisons in G3-guarded files (all G1 UI
/// files plus all `horizon-core` `Ticketed` / `BackgroundWork` / extra core
/// starter files). Every entry names `(file, function, reason)`. Periodic
/// background-work starters migrate to `PeriodicGate` and leave this table.
pub(crate) const G3_ALLOWLIST: &[(&str, &str, &str)] = &[
    // horizon-core Ticketed and core starter files
    (
        "crates/horizon-core/src/browser/remote_usage.rs",
        "next_refresh_in",
        "remaining time until next remote usage refresh (PR 3)",
    ),
    (
        "crates/horizon-core/src/browser/remote_usage.rs",
        "update",
        "remote provider usage refresh gate (pending PeriodicGate; PR 3)",
    ),
    (
        "crates/horizon-core/src/browser/remote_usage.rs",
        "poll_pending",
        "single remote usage request timeout",
    ),
    (
        "crates/horizon-core/src/conversation_assets/worker.rs",
        "shutdown_and_wait",
        "bounded worker shutdown wait",
    ),
    (
        "crates/horizon-core/src/dir_search/checkouts.rs",
        "age_at",
        "checkout cache age helper",
    ),
    (
        "crates/horizon-core/src/dir_search/checkouts.rs",
        "spawn_checkout_search_root",
        "worker-internal result batch flush cadence",
    ),
    (
        "crates/horizon-core/src/named_secrets/workbench.rs",
        "refresh_if_stale",
        "named secrets revalidation gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-core/src/named_secrets/workbench.rs",
        "wait_until_idle",
        "bounded test/shutdown wait",
    ),
    (
        "crates/horizon-core/src/panel/conversation/find_worker.rs",
        "shutdown_and_wait",
        "bounded find-worker shutdown wait",
    ),
    (
        "crates/horizon-core/src/panel/conversation/find_worker.rs",
        "wait_until_idle",
        "bounded find-worker idle wait",
    ),
    (
        "crates/horizon-core/src/panel/conversation/source.rs",
        "update_at",
        "conversation build coalesce throttle (tracked by ConversationSource::is_settled)",
    ),
    (
        "crates/horizon-core/src/panel/conversation/source.rs",
        "next_rebuild_delay",
        "remaining delay for throttled conversation rebuild",
    ),
    (
        "crates/horizon-core/src/panel/conversation/worker.rs",
        "shutdown_and_wait",
        "bounded conversation worker shutdown wait",
    ),
    (
        "crates/horizon-core/src/panel/conversation/worker.rs",
        "wait_until_idle",
        "bounded conversation worker idle wait",
    ),
    (
        "crates/horizon-core/src/remote_browser_credential/workbench.rs",
        "next_revalidation_in",
        "remaining time until next credential probe (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-core/src/remote_browser_credential/workbench.rs",
        "request_probe",
        "credential store revalidation gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-core/src/repo_clone/child.rs",
        "kill_child_process_group",
        "bounded child-process termination grace deadline",
    ),
    (
        "crates/horizon-core/src/repo_clone/child.rs",
        "run_bounded_command",
        "single child-command execution timeout",
    ),
    (
        "crates/horizon-core/src/repo_clone/job.rs",
        "cancel_and_wait_for",
        "bounded clone-job cancel wait",
    ),
    (
        "crates/horizon-core/src/repo_clone/job.rs",
        "maybe_report_stalled",
        "worker-internal clone stall-warning timeout",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        "next_retry",
        "worker-internal failed-write backoff wait",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        "wait_written",
        "bounded durability wait",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        "flush",
        "bounded writer flush wait at shutdown",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        "next_job",
        "worker-internal failed-write retry readiness",
    ),
    (
        "crates/horizon-core/src/sync/agent_models.rs",
        "refresh_loop",
        "sync agent-model refresh loop interval (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/agent_models.rs",
        "run_agent_command",
        "single agent CLI command timeout",
    ),
    (
        "crates/horizon-core/src/sync/discover.rs",
        "spawn_and_collect_tailscale",
        "single tailscale CLI command timeout",
    ),
    (
        "crates/horizon-core/src/sync/discover/probe.rs",
        "probe_tailnet_peer",
        "single tailnet peer probe deadline",
    ),
    (
        "crates/horizon-core/src/sync/discover/probe.rs",
        "probe_endpoint_inner",
        "single HTTP probe socket timeout",
    ),
    (
        "crates/horizon-core/src/sync/discover/probe.rs",
        "read_bounded_probe_body",
        "single HTTP probe body read timeout",
    ),
    (
        "crates/horizon-core/src/sync/folder_list.rs",
        "take_ready",
        "single folder-list request timeout",
    ),
    (
        "crates/horizon-core/src/sync/folder_list.rs",
        "collect_dir_entries",
        "single directory-scan deadline inside worker",
    ),
    (
        "crates/horizon-core/src/sync/panel_file_worker.rs",
        "take_ready",
        "single panel-file read request timeout",
    ),
    (
        "crates/horizon-core/src/sync/panel_upload_client.rs",
        "sweep_timeout",
        "single file-upload inactivity timeout",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "handle_search",
        "sync repo-list cache TTL and failure cooldown (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "cancel_all_and_wait",
        "bounded shutdown cancel wait",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "ensure_checkouts_started",
        "sync checkout-index cache TTL (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "poll_probes",
        "single destination-probe request timeout",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "poll_one_active_clone",
        "single clone-job request timeout",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "poll_checking_clone",
        "single clone-check request timeout",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        "poll_running_clone",
        "outbound clone progress message rate limit",
    ),
    // horizon-ui G1 files
    (
        "crates/horizon-ui/src/app/actions/panels.rs",
        "create_panel_with_options",
        "panel creation latency telemetry",
    ),
    (
        "crates/horizon-ui/src/app/actions/pickers.rs",
        "render_preset_picker",
        "preset picker click-outside backdrop grace",
    ),
    (
        "crates/horizon-ui/src/app/agent_updates.rs",
        "poll_agent_updates",
        "agent update probe gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/agent_updates.rs",
        "background_work_stopped",
        "agent quiet-idle eligibility duration check",
    ),
    (
        "crates/horizon-ui/src/app/agent_updates.rs",
        "idle_long_enough",
        "agent idle-before-restart eligibility duration check",
    ),
    (
        "crates/horizon-ui/src/app/answer_retries.rs",
        "due",
        "refused coordination answer retry gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/attention.rs",
        "active_notice",
        "UI toast notice expiry",
    ),
    (
        "crates/horizon-ui/src/app/attention.rs",
        "refresh_attention",
        "UI toast notice expiry and closed-panel indicator prune cadence",
    ),
    (
        "crates/horizon-ui/src/app/attention.rs",
        "reconcile_terminal_attention",
        "background conversation reconcile gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/browser_close_requests.rs",
        "pending_close_state",
        "single MCP browser_close request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_close_requests.rs",
        "board_close_target",
        "single MCP browser_close request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_create_dispatch.rs",
        "publish_requested_create",
        "single MCP browser_create request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_create_lifecycle.rs",
        "create_readiness",
        "single browser create startup budget timeout",
    ),
    (
        "crates/horizon-ui/src/app/browser_create_lifecycle.rs",
        "finish_ready_browser_create",
        "browser create startup latency telemetry",
    ),
    (
        "crates/horizon-ui/src/app/browser_create_lifecycle.rs",
        "manifest_refresh_due",
        "starting browser create manifest refresh gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/browser_create_lifecycle.rs",
        "browser_create_is_terminal",
        "single MCP browser_create request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_host_io.rs",
        "drop",
        "bounded coordination worker flush on drop",
    ),
    (
        "crates/horizon-ui/src/app/browser_host_io.rs",
        "browser_host_io_holds_exit",
        "bounded exit flush deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_profile_requests.rs",
        "claim_browser_profile_requests",
        "browser profile claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/browser_profile_requests.rs",
        "apply_claimed_browser_profile_request",
        "single MCP browser_profile request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_profile_requests.rs",
        "refuse_claimed_browser_profile_requests",
        "single MCP browser_profile request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_provider_catalog.rs",
        "provider_catalog_result",
        "single MCP provider catalog request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_provider_usage.rs",
        "finish_provider_usage",
        "single MCP provider usage request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_provider_usage.rs",
        "usage_summary",
        "provider usage snapshot age formatting",
    ),
    (
        "crates/horizon-ui/src/app/browser_recovery.rs",
        "dispatch_recovery_requests",
        "single MCP recovery request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_recovery.rs",
        "answer_recovery_requests",
        "single MCP recovery request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_remote_credentials.rs",
        "advance_remote_create",
        "single remote browser create request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_request_claims.rs",
        "refuse_expired_create",
        "single MCP browser_create request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_requests.rs",
        "poll_browser_create_requests",
        "browser host request poll gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/browser_route_requests.rs",
        "claim_browser_route_requests",
        "browser route claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/browser_route_requests.rs",
        "browser_route_outcome",
        "single MCP browser_route request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_route_requests/restart.rs",
        "restart_step",
        "single MCP browser_route restart deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_visibility_requests.rs",
        "visibility_target",
        "single MCP browser_visibility request deadline",
    ),
    (
        "crates/horizon-ui/src/app/browser_visibility_requests.rs",
        "publish_visibility",
        "single MCP browser_visibility request deadline",
    ),
    (
        "crates/horizon-ui/src/app/canvas_gesture.rs",
        "filter",
        "canvas pointer double-click and gesture pacing",
    ),
    (
        "crates/horizon-ui/src/app/canvas_gesture.rs",
        "interrupts_completed",
        "canvas double-click completion delay",
    ),
    (
        "crates/horizon-ui/src/app/canvas_gesture.rs",
        "event",
        "canvas double-click input window",
    ),
    (
        "crates/horizon-ui/src/app/canvas_scroll.rs",
        "route",
        "canvas scroll-gesture idle reset timeout",
    ),
    (
        "crates/horizon-ui/src/app/casting/capture.rs",
        "settled",
        "Linux casting active-capture frame cadence",
    ),
    (
        "crates/horizon-ui/src/app/casting/capture.rs",
        "cast_frame",
        "Linux casting next-frame repaint pacing",
    ),
    (
        "crates/horizon-ui/src/app/casting/capture.rs",
        "capture_slot",
        "Linux casting capture frame-slot pacing",
    ),
    (
        "crates/horizon-ui/src/app/casting/claim.rs",
        "claim_cast_requests",
        "cast request claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/casting/claim.rs",
        "refuse_claimed_cast_requests",
        "single MCP cast request deadline",
    ),
    (
        "crates/horizon-ui/src/app/casting/mod.rs",
        "stop_and_wait",
        "bounded Linux casting teardown wait",
    ),
    (
        "crates/horizon-ui/src/app/casting/requests.rs",
        "apply_claimed_cast_request",
        "single MCP cast request deadline",
    ),
    (
        "crates/horizon-ui/src/app/conversation_composer.rs",
        "poll_stop_recoveries_at",
        "UI stop-recovery repaint scheduling",
    ),
    (
        "crates/horizon-ui/src/app/device_request_pump.rs",
        "watch_device_requests",
        "hidden-window pump worker heartbeat interval (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/device_requests.rs",
        "apply_device_request_at",
        "single MCP device_panel request deadline",
    ),
    (
        "crates/horizon-ui/src/app/device_requests.rs",
        "apply_browser_screenshot_request",
        "single MCP screenshot request deadline",
    ),
    (
        "crates/horizon-ui/src/app/device_requests.rs",
        "apply_pending_root_device_reveal",
        "single root-window reveal timeout",
    ),
    (
        "crates/horizon-ui/src/app/device_requests/claim.rs",
        "claim_device_requests",
        "device request claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/device_requests/claim.rs",
        "refuse_claimed_device_requests",
        "single MCP device_panel request deadline",
    ),
    (
        "crates/horizon-ui/src/app/device_reveal_wait.rs",
        "settled_device_reveal",
        "single device-reveal settle timeout",
    ),
    (
        "crates/horizon-ui/src/app/frame_stats.rs",
        "record_frame",
        "frame-rate meter measurement window",
    ),
    (
        "crates/horizon-ui/src/app/frame_stats.rs",
        "mark_continuous",
        "frame-rate meter continuous-run window",
    ),
    (
        "crates/horizon-ui/src/app/frame_stats.rs",
        "idle_refresh_after",
        "frame-rate meter idle-hold refresh delay",
    ),
    (
        "crates/horizon-ui/src/app/frame_stats.rs",
        "snapshot",
        "frame-rate meter display window",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "request_after",
        "headless runner earliest wake deadline ordering",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "clear_before_tick",
        "headless runner due-wake cleanup",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "step_tick",
        "headless window-wake poll gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "consume_immediate_wake_credit",
        "headless runner wake-burst rate limiter",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "wait_for_next_tick",
        "headless runner condvar wait deadline",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "wait_stop_only",
        "headless runner stop-condvar wait deadline",
    ),
    (
        "crates/horizon-ui/src/app/headless.rs",
        "headless_raw_input",
        "headless synthetic egui frame clock",
    ),
    (
        "crates/horizon-ui/src/app/headless/tick.rs",
        "flush_settings_io_bounded",
        "bounded headless shutdown settings flush wait",
    ),
    (
        "crates/horizon-ui/src/app/lifecycle.rs",
        "poll_config_reload_at",
        "settings store mtime reload gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/lifecycle.rs",
        "finalize_frame",
        "live-panel idle output backoff schedule",
    ),
    (
        "crates/horizon-ui/src/app/lifecycle/shutdown.rs",
        "poll_shutdown_progress",
        "bounded application exit timeout",
    ),
    (
        "crates/horizon-ui/src/app/lifecycle/shutdown.rs",
        "session_saves_hold_exit",
        "bounded session-save exit wait",
    ),
    (
        "crates/horizon-ui/src/app/machine_requests.rs",
        "claim_machine_requests",
        "machine request claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/machine_requests.rs",
        "apply_claimed_machine_request",
        "single MCP machine request deadline",
    ),
    (
        "crates/horizon-ui/src/app/machine_requests.rs",
        "refuse_claimed_machine_requests",
        "single MCP machine request deadline",
    ),
    (
        "crates/horizon-ui/src/app/machine_watch.rs",
        "stop_blocking",
        "bounded machine-watch teardown wait",
    ),
    (
        "crates/horizon-ui/src/app/mod.rs",
        "update_ui",
        "slow-frame duration tracing telemetry",
    ),
    (
        "crates/horizon-ui/src/app/notify.rs",
        "poll",
        "desktop notification group-delay repaint scheduling",
    ),
    (
        "crates/horizon-ui/src/app/panels/brief_chrome.rs",
        "poll_pending_prompt_submits",
        "UI prompt-submit Enter delay",
    ),
    (
        "crates/horizon-ui/src/app/panels/conversation_body.rs",
        "show_conversation_body",
        "UI conversation write-machine repaint scheduling",
    ),
    (
        "crates/horizon-ui/src/app/panels/details_drawer.rs",
        "apply_details_drawer_outcome",
        "UI session-ID copied feedback expiry",
    ),
    (
        "crates/horizon-ui/src/app/panels/details_drawer.rs",
        "prepare_open_details_drawer",
        "UI session-ID copied feedback repaint scheduling",
    ),
    (
        "crates/horizon-ui/src/app/persistence.rs",
        "remaining_runtime_save_debounce",
        "remaining runtime auto-save debounce delay (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/persistence.rs",
        "flush_runtime_if_dirty",
        "dirty runtime auto-save debounce gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/persistence.rs",
        "auto_save_runtime_state",
        "slow runtime auto-save telemetry",
    ),
    (
        "crates/horizon-ui/src/app/reconnect.rs",
        "due",
        "interactive SSH reconnect retry schedule (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/remote_hosts.rs",
        "render_remote_hosts_overlay",
        "remote hosts refresh countdown display (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/remote_hosts.rs",
        "maybe_start_remote_hosts_refresh",
        "remote hosts catalog refresh gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/restart_wake.rs",
        "takes_restart_seed_wake",
        "one-shot restart seed wake timeout",
    ),
    (
        "crates/horizon-ui/src/app/restart_wake.rs",
        "poll_restart_wake",
        "one-shot restart wake timeout",
    ),
    (
        "crates/horizon-ui/src/app/restart_wake.rs",
        "advance_wake",
        "one-shot restart quiet settle delay",
    ),
    (
        "crates/horizon-ui/src/app/root_viewport.rs",
        "poll",
        "startup root-viewport geometry stabilization timeout",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        "panel_needs_dynamic_catalog_refresh",
        "newly launched agent panel discovery window predicate",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        "refresh_active_session_lease",
        "active session lease heartbeat gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        "refresh_session_catalog_for_picker",
        "session picker catalog refresh gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        "provider_refresh_is_due",
        "provider session catalog refresh gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/session_manager.rs",
        "poll_session_switch",
        "bounded session-switch shutdown timeout",
    ),
    (
        "crates/horizon-ui/src/app/session_manager.rs",
        "render_backdrop",
        "session manager click-outside backdrop grace",
    ),
    (
        "crates/horizon-ui/src/app/settings/remote_usage.rs",
        "render_row",
        "remote usage snapshot age UI label",
    ),
    (
        "crates/horizon-ui/src/app/sidebar/list.rs",
        "refresh_sidebar_rows",
        "synchronous in-memory sidebar row cache interval",
    ),
    (
        "crates/horizon-ui/src/app/sidebar/machines_footer.rs",
        "refresh",
        "synchronous in-memory machines cost cache interval",
    ),
    (
        "crates/horizon-ui/src/app/ssh_upload.rs",
        "transfer_speed_bytes_per_second",
        "SSH upload throughput display calculation",
    ),
    (
        "crates/horizon-ui/src/app/ssh_upload/destination_picker.rs",
        "update_search",
        "interactive SSH destination search input debounce",
    ),
    (
        "crates/horizon-ui/src/app/ssh_upload/worker/ssh.rs",
        "stream_file",
        "worker-internal SSH upload progress emit interval",
    ),
    (
        "crates/horizon-ui/src/app/sync.rs",
        "poll_sync",
        "UI sync notice toast expiry",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/fit_lease.rs",
        "expire_home_fit_leases",
        "remote Fit-to-This-Device resize lease TTL",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/fit_lease.rs",
        "exec_fit_panel",
        "remote Fit-to-This-Device resize lease validity check",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/fit_lease.rs",
        "renew_away_fit_leases",
        "away Fit-to-This-Device lease renewal interval (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        "advance_job",
        "interactive remote model-switch pause step",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        "poll_confirm",
        "single remote model-switch confirmation timeout",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        "poll_capture",
        "single remote model-switch capture timeout",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        "poll_restore",
        "single remote model-switch restore timeout",
    ),
    (
        "crates/horizon-ui/src/app/sync/away_ctrl.rs",
        "poll_discovery",
        "sync away discovery refresh gate (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/away_ctrl.rs",
        "poll_saved_home_probes",
        "sync saved-home probe refresh gate (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/board_mode.rs",
        "sync_board_mode_after_reconcile",
        "single mirror-board reconcile restore timeout",
    ),
    (
        "crates/horizon-ui/src/app/sync/catalog.rs",
        "effective_brief_for_publish",
        "sync outbound brief republish rate limit",
    ),
    (
        "crates/horizon-ui/src/app/sync/catalog.rs",
        "effective_context_for_publish",
        "sync outbound context republish rate limit",
    ),
    (
        "crates/horizon-ui/src/app/sync/catalog.rs",
        "effective_prompt_detail_for_publish",
        "sync outbound prompt-detail republish rate limit",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_open.rs",
        "render_home_file_preview",
        "preview window close grace after open",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_open/window.rs",
        "show",
        "preview window fade-in UI animation",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_upload.rs",
        "expire_upload_card",
        "completed file-upload card expiry",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_upload/card.rs",
        "render_mirror_upload_cards",
        "file-upload card enter/shake UI animation",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_upload/card.rs",
        "show_card",
        "file-upload card UI animation age",
    ),
    (
        "crates/horizon-ui/src/app/sync/geometry_hold.rs",
        "keeps_local",
        "remote geometry drag-hold expiry",
    ),
    (
        "crates/horizon-ui/src/app/sync/home_ctrl.rs",
        "poll_home_service_and_tailscale",
        "sync home status poll gate (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/home_ctrl.rs",
        "poll_home_tailscale_if_needed",
        "sync home tailscale poll gate (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/home_ctrl/state.rs",
        "remaining",
        "pairing-code TTL countdown display",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui.rs",
        "poll_sync_sub",
        "sync subscriber summary poll cadence (PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/latency.rs",
        "new",
        "latency sparkline sample time-window filter",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/latency.rs",
        "x",
        "latency sparkline x-axis coordinate mapping",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/latency.rs",
        "series",
        "latency sparkline series time-window filter",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/latency.rs",
        "attach_hover_tooltip",
        "latency sparkline hover sample age display",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/latency.rs",
        "count_window_samples",
        "latency sparkline sample count time-window filter",
    ),
    (
        "crates/horizon-ui/src/app/sync/ui/popover/home.rs",
        "render_pairing_code_card",
        "UI pairing-link copied feedback expiry",
    ),
    (
        "crates/horizon-ui/src/app/sync_sim_requests.rs",
        "claim_sync_sim_requests",
        "sync_simulated_link claim scan gate (pending PeriodicGate; PR 2b)",
    ),
    (
        "crates/horizon-ui/src/app/sync_sim_requests.rs",
        "apply_sync_simulated_link_request",
        "single MCP sync_simulated_link request deadline",
    ),
    (
        "crates/horizon-ui/src/app/undrawn.rs",
        "ask",
        "undrawn background-pass wake-burst limiter",
    ),
    (
        "crates/horizon-ui/src/app/util.rs",
        "format_relative_time",
        "human-readable relative-time UI formatting",
    ),
    (
        "crates/horizon-ui/src/app/welcome/home_start.rs",
        "advance",
        "welcome home-start operation timeout",
    ),
    (
        "crates/horizon-ui/src/conversation_view/image_cache/entry.rs",
        "update",
        "picture placeholder anti-flash delay and dwell UI gate",
    ),
    (
        "crates/horizon-ui/src/conversation_view/image_cache/entry.rs",
        "stage_at",
        "picture placeholder anti-flash visual state transition",
    ),
    (
        "crates/horizon-ui/src/conversation_view/image_cache/entry.rs",
        "prune_expired_decodes",
        "per-image re-decode rate-limit window",
    ),
    (
        "crates/horizon-ui/src/conversation_view/image_cache/schedule.rs",
        "retry_failed_entry_if_due",
        "per-image transient decode failure backoff",
    ),
    (
        "crates/horizon-ui/src/device_widget/recording.rs",
        "run_worker",
        "recording encoder maximum duration cap",
    ),
    (
        "crates/horizon-ui/src/dir_picker/clone_step_driver.rs",
        "poll",
        "interactive clone destination-check input debounce",
    ),
    (
        "crates/horizon-ui/src/dir_picker/clone_step_driver.rs",
        "poll_probe",
        "single interactive clone probe timeout",
    ),
    (
        "crates/horizon-ui/src/dir_picker/clone_step_driver.rs",
        "poll_reconnect_probe",
        "interactive clone reconnect retry delay",
    ),
    (
        "crates/horizon-ui/src/dir_picker/github.rs",
        "is_fresh",
        "interactive GitHub picker repository cache TTL",
    ),
    (
        "crates/horizon-ui/src/dir_picker/home.rs",
        "update",
        "single interactive remote folder-list timeout",
    ),
    (
        "crates/horizon-ui/src/dir_picker/home.rs",
        "poll_in_flight",
        "interactive remote folder loading-indicator delay",
    ),
    (
        "crates/horizon-ui/src/dir_picker/home.rs",
        "loading_status",
        "interactive remote folder loading-indicator delay",
    ),
    (
        "crates/horizon-ui/src/dir_picker/home_clone.rs",
        "update",
        "single interactive remote clone timeout and retry delay",
    ),
    (
        "crates/horizon-ui/src/dir_picker/local.rs",
        "update_search",
        "interactive local folder search input debounce",
    ),
    (
        "crates/horizon-ui/src/dir_picker/local.rs",
        "update_workspace_search",
        "interactive workspace folder search input debounce",
    ),
    (
        "crates/horizon-ui/src/dir_picker/modal.rs",
        "show_backdrop",
        "directory picker click-outside backdrop grace",
    ),
    (
        "crates/horizon-ui/src/pasted_path_check.rs",
        "poll",
        "single pasted-path existence-check timeout",
    ),
];
