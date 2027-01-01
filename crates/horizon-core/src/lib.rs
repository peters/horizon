#![forbid(unsafe_code)]

mod agent_auto_mode;
pub mod agent_update;
pub mod agent_work;
mod agents;
mod allowed_desktops;
mod attention;
mod background_work;
mod board;
pub mod browser;
mod canvas_zoom_boost;
mod config;
mod config_migration;
pub mod config_store;
pub mod conversation_assets;
mod device;
pub mod dir_search;
mod error;
mod folder_id;
mod horizon_home;
mod layout;
mod local_store;
pub mod machine_forward;
pub mod machine_watch;
pub mod machines_file;
pub mod message_pickup;
#[cfg(unix)]
pub mod mobile_build;
pub mod named_secrets;
pub mod notify;
mod open_files;
mod panel;
pub mod panel_holder;
mod panel_shutdown;
pub mod pasted_paths;
pub mod personal_desktop;
pub mod picture;
pub mod place;
mod process;
mod process_group;
mod program_path;
pub mod push_alerts;
pub mod recent_folders;
pub mod remote_browser_credential;
mod remote_hosts;
pub mod repo_clone;
pub mod restart_drain;
mod retired_panel_kinds;
mod runtime_state;
pub mod search;
pub mod session_pickup;
mod session_store;
mod shortcuts;
mod ssh;
pub mod sync;
mod terminal;
mod transcript;
mod util;
mod view;
mod view_restore;
mod window_close;
pub mod window_wake;
mod workspace;
pub mod workspace_order;

pub use agent_work::{BlockedCause, BlockedKind};
pub use agents::{
    AgentDefinition, AgentIntegrationKind, AgentPromptMode, AgentResumeMode, AgentSessionValidationMode, AgentStatus,
    WORKING_STALE_AFTER, agent_definition, all_agent_kinds, is_agent_working_line,
};
pub use alacritty_terminal::index::Side as TerminalSide;
pub use alacritty_terminal::selection::SelectionType;
pub use allowed_desktops::{AllowedDesktop, allowed_desktops};
pub use attention::{
    Attention, AttentionBoard, AttentionTarget, ScreenEvidence, TerminalStateObservation, TitlePermission, Waiting,
    current_unix_millis, next_attention_target,
};
pub use background_work::{BackgroundWork, PeriodicGate, WorkSnapshot, WorkSource, WorkTicket};
pub use board::{
    Board, BoardProcessOutput, ForcedBrowserShutdownStatus, MAX_PENDING_RECENT_FOLDER_EVENTS, OrphanedRemoteHold,
    RecentFolderEvent, ShutdownProgress, WorkspaceAlignment, WorkspaceDockSide, WorkspaceLayout, WorkspaceTidy,
    WorkspaceTidyGeometry, WorkspaceTidyPlacement, plan_workspace_tidy_row,
};
pub use canvas_zoom_boost::{
    PANEL_BODY_PADDING, PANEL_HEAD_ROW1_HEIGHT, PANEL_HEAD_ROW2_HEIGHT, PanelChromeHeights, ZOOM_BOOST_CAP,
    ZOOM_BOOST_EXPONENT, panel_body_size, panel_chrome_boost, panel_head_height, sanitize_chrome_boost, zoom_boost,
};
pub use config::{
    AppearanceConfig, AppearanceTheme, BrowserHostConfig, Config, ConversationPtyWidthMode, FeaturesConfig,
    MAX_SAVED_HOMES, OverlaysConfig, PresetConfig, RemoteHostsConfig, SYNC_PROMPT_LABEL_INPUT,
    SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION, SavedHome, SecretsConfig, ShortcutsConfig, SyncConfig,
    SyncMode, SyncRole, TerminalConfig, WindowConfig, WorkspaceConfig, browser_host, browser_mcp_args,
    configure_browser_host, normalize_home_ws_url,
};
#[cfg(target_os = "linux")]
pub use device::DesktopSource;
pub use device::{
    AllowDesktopError, DesktopTarget, DeviceEventWaker, DeviceFrame, DeviceFrameReader, DeviceFrameSlot, DeviceInput,
    DeviceInputCommand, DeviceInputDispatcher, DeviceLiveFn, DevicePanelState, DeviceSessionBridge, DeviceViewTarget,
    DirectDesktop, DirectDesktopHandle, DirectDesktopProgress, DirectView, LocalDirectDesktop, LocalDirectVideo,
    MAX_DIRECT_DESKTOP_VIEWERS, ManagedTargetId, SyncDeviceActionSink, SyncDeviceMirrorHandle, allow_desktop,
    disallow_desktop,
};
pub use error::{Error, Result};
pub use folder_id::{folder_identity, lexical_folder_identity, same_folder};
#[cfg(unix)]
pub use horizon_home::current_effective_uid;
pub use horizon_home::{HorizonHome, HorizonHomeError, browser_mcp_executable};
pub use local_store::{
    claude_config_dir, codex_home_dir, downloads_folder, downloads_from, grok_home_dir, user_home_dir,
};
pub use machines_file::{MachineFacts, RegisteredMachine};
pub use notify::{Change, ChangeKind, Notice, NotificationSetting};
pub use open_files::{OpenFileLimit, raise_limit};
pub use panel::conversation::{
    AgentProcessLife, AgentTurn, BlockHits, BlockLines, CONVERSATION_MAX_CELLS_PER_LINE,
    CONVERSATION_MAX_COMBINING_SCALARS, CONVERSATION_MAX_LINK_BYTES, CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
    CONVERSATION_MAX_LOCK_CELLS, CONVERSATION_MAX_SNAPSHOT_ROWS, CONVERSATION_MIN_BUILD_INTERVAL,
    CONVERSATION_PARSE_WINDOW, CONVERSATION_WORKER_QUEUE_LIMIT, CardNoticeTone, CheckedWriteSequence, CheckedWriteStep,
    ClearContextEnd, ClearContextJob, ClearContextRefusal, ClearContextUnsent, ComposerKeyClass, ComposerKeyRule,
    ComposerKeyWrite, ComposerLastSendResult, ComposerVisibleMessages, ComposerWriteOutcome, ConversationFallback,
    ConversationFindWorker, ConversationScrollTracker, ConversationSource, ConversationTextSize, ConversationWorker,
    DelayedTerminalWrites, DelayedWriteDecision, DueDelayedWrite, EffortChoice, ExpectedPanelStates,
    FIND_QUERY_MAX_CHARS, FindCounts, FindOutcome, FindQuery, FindQueryError, FindRequest, FindRole, GridSnapshot,
    HistoryGenerationChange, HistoryGenerationChangeReason, HistoryView, HistoryViewKey, HomeQueueDrainer,
    InterruptDecision, InterruptPath, LiveInputLine, LiveLineVerdict, MAX_CATALOG_LABEL_CHARS,
    MAX_CLEAR_PRESSES_PER_ROUND, MAX_CLEAR_ROUNDS, MAX_MODEL_LABEL_MATCH_CHARS, MAX_QUEUED_PANEL_MESSAGES,
    MODEL_CATALOG_UNAVAILABLE_REASON, MODEL_CHANGE_FAILURE_WINDOW, MODEL_CHANGE_SETTLE_WINDOW, MODEL_READ_ONLY_REASON,
    MODEL_UNSUPPORTED_REASON, MODEL_WAIT_MAX_TRIES, MODEL_WAIT_QUIET_TIME, MODEL_WAIT_RETRY_TIME, ModelChangeState,
    ModelChipClickState, ModelChipState, ModelPickerRequest, ModelRowAction, ModelSelection, ModelSwitchComposerGate,
    ModelSwitchDecision, ModelSwitchEnd, ModelSwitchInput, ModelSwitchRefusal, ModelWaitPhase, OutgoingPanelAction,
    PageRequestStatus, PanelAgentState, PanelMessageQueueHandle, PermissionDecision, QueueEnqueueError,
    QueueGateVerdict, QueuedBatch, QueuedPanelMessage, RemoteTerminalInputKind, RepaintHook, STOP_CLEAR_BYTE,
    STOP_CLEAR_OBSERVE_STEP, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, STOP_RESTORE_OBSERVE_WINDOW, ScreenRead,
    StepAdvanceOutcome, StopGuard, StopPromptRecovery, StopRecoveryStep, TextPoint, TextRun, TrackerTransition,
    WaitingModelChange, active_permission, active_question, active_status_text, agent_kind_for_panel,
    agent_kind_supports_model_picker, answers_card, answers_question, block_lines, block_text_runs,
    check_input_field_for_composer_send, chip_state, classify_interrupt_like_action, clear_bytes_for_lines,
    clear_context_state_refusal, clear_holds_interrupt, clear_presses_for_lines, completes_card,
    conversation_lock_row_budget, copied_text, count_matches, current_label, decide_interrupt, decide_model_switch,
    derive_agent_state, derive_agent_state_with_status, document_with_home_queue, effective_selection, effort_choices,
    effort_for_model_change, effort_name, extract_grid_snapshot, extract_grid_snapshot_from_term,
    extract_terminal_lines, field_text_is_sent_prefix, field_text_matches_sent, follow_up_steps,
    interrupt_bytes_for_agent, is_interrupt_like_terminal_bytes, live_permission_key, live_reply_refusal, main_models,
    match_current_label, merge_queued_previews, model_chip_click_state, model_switch_state_refusal,
    model_switch_step_state_allowed, more_models, option_name, permission_keys_are_known, permission_menu,
    plain_effort_name, plan_composer_action, plan_composer_action_with_context, plan_composer_action_with_gate,
    plan_composer_action_with_prompt, plan_composer_key_rule, plan_composer_messages, plan_composer_submit_rule,
    plan_forwarded_key, plan_message_submit, plan_panel_submit, plan_panel_submit_with_input_field,
    plan_permission_option_bytes, plan_question_option_bytes, plan_question_skip_bytes, plan_question_submit_bytes,
    plan_question_tab_switch_bytes, question_skip_refusal, question_submit_refusal, queued_message_preview, row_action,
    state_on_live_screen, stops_agent, strip_bracketed_paste, text_matches, validate_delayed_submit_write,
    validate_remote_raw_bytes, validate_remote_raw_bytes_with_input_field, validate_step,
};
pub use panel::{
    CloudWait, DEFAULT_PANEL_SIZE, NAMED_SECRETS_LATE_LINE, PANEL_SCROLLBACK_LIMIT, Panel, PanelContent, PanelId,
    PanelKind, PanelLayout, PanelOptions, PanelRestart, PanelResume, PanelStart, PanelView, ReadingPosition,
    ReadingTarget, RestartRequest, SYNC_PLACEHOLDER_MESSAGE, SshConnectionEnd, StartRequest, SyncPlaceholderState,
    bounded_terminal_grid, browser_actor, prepare_panel_restart, prepare_panel_start, receives_named_secrets,
};
pub use pasted_paths::{
    MAX_FILES_PER_DROP, MAX_PASTED_PATH_BYTES, MAX_PASTED_PATH_TEXT_BYTES, PastedPathCandidate, parse_pasted_paths,
};
pub use place::{
    AfterConnectionLoss, ConnectionLoss, PlaceError, PlaceWorkspace, RECONNECT_RESET_AFTER, SESSION_KILL_TIMEOUT,
    SSH_CONNECTION_FAILURE, SessionKill, WorkspacePlace, after_connection_loss, apply_host_tmux_to_options,
    attaches_a_tmux_session, extract_managed_tmux_session, kill_command, moves_to_machine, next_session, place_command,
    reconnect_delay, remote_tmux_command, session_command, session_prefix,
};
pub use program_path::installed_program;
pub use remote_hosts::{
    RemoteHost, RemoteHostCatalog, RemoteHostConnectionHistoryEntry, RemoteHostConnectionSummary, RemoteHostSources,
    RemoteHostStatus, discover_remote_hosts, discover_remote_hosts_for_home, summarize_remote_host_connections,
};
pub use runtime_state::{
    AgentSessionBinding, AgentSessionBootstrapCatalog, AgentSessionCatalog, AgentSessionDeletionCleanupWarning,
    AgentSessionDeletionFailure, AgentSessionDeletionRecovery, AgentSessionDeletionReport,
    AgentSessionDeletionReservation, AgentSessionKey, AgentSessionRecord, BrowserProfileState, DetachedWorkspaceState,
    PanelState, PanelTemplateRef, RemoteWorkspaceReference, RuntimeState, WorkStoreRepairOutcome, WorkspaceState,
    WorkspaceTemplateRef, live_claude_session_ids, new_local_id, reserve_saved_session_deletions,
    saved_session_deletion_pending,
};
pub use search::{PanelSearchResult, SearchMatch, SearchOptions, SearchResults, search_board};
pub use session_pickup::{PickupFolder, PickupList, PickupProgram, PickupRow, PickupState, READ_PROGRAMS};
pub use session_store::{
    ResolvedSession, SessionDeletionNotice, SessionLease, SessionOpenDisposition, SessionStore, SessionSummary,
    StartupChooser, StartupDecision, StartupPromptReason,
};
pub use shortcuts::{AppShortcuts, ShortcutBinding, ShortcutKey, ShortcutModifiers};
pub use ssh::{DiscoveredSshHost, SshConnection, SshConnectionStatus, discover_ssh_hosts};
pub use terminal::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, ClickableSpan, ClipboardTarget, ClipboardWrite, LineMarkJump,
    LineMarkStep, OutputWake, PtySizePolicy, ReportedTurn, SyncInputObserver, SyncTerminalHandle, Terminal,
    TerminalGridSize, TerminalSpawnOptions, TurnReport, Wake, clear_marker, file_url_to_path, open_url,
    resolve_pty_grid_size, reveal_path,
};
pub use transcript::PanelTranscript;
pub use util::truncate_chars;
pub use view::{CanvasViewState, DEFAULT_CANVAS_ZOOM, MAX_CANVAS_ZOOM, MIN_CANVAS_ZOOM, clamp_canvas_zoom};
pub use view_restore::{
    BoardViewsState, PendingViewRestore, SavedBoardView, SavedHomeBoardView, ViewRestore, ViewRestorePlan,
    WorkspaceFrame, plan_view_restore,
};
pub use window_close::{RunningPrograms, WindowCloseSetting};
pub use workspace::{WORKSPACE_COLORS, Workspace, WorkspaceId};
pub use workspace_order::{
    ACTIVE_NOW_WINDOW_MILLIS, EARLIER_TODAY_WINDOW_MILLIS, OLDER_THRESHOLD_DAYS, OLDER_THRESHOLD_MILLIS,
    SidebarWorkspaceOrder, WorkspaceActivityBucket, WorkspaceActivityGroup, WorkspaceActivityInput, WorkspaceFolder,
    classify_workspace_group, folder_activity_by_workspace, format_workspace_relative_time,
    group_workspaces_by_activity, panel_last_activity_millis, panel_since_millis, published_panel_activity_ms,
    workspace_folders_from_board, workspace_panel_activity_millis,
};
