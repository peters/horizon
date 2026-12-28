use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationPictureRequest, ConversationSubscribe, EnvelopePayload, FolderListReply, LineLogBatch,
    MAX_COORDINATE_MAGNITUDE, MAX_LABEL_CHARS, PanelFileRequest, Ping, RepoCloneCancel, RepoCloneProbeRequest,
    RepoCloneStart, RepoSearchRequest, ScreenSnapshot, StoryActionRequest, StoryFilmRequest, StoryListRequest,
    sanitize_label,
};

use super::super::device_video::{VideoCapabilities, video_capabilities_are_stale};
use super::super::folder_list::{DEFAULT_FOLDER_LIST_NODE_TIMEOUT, FolderListNodeService};
use super::super::frame_pacing::{publisher_read_poll, read_wait};
use super::super::output_coalesce::CoalesceDecision;
use super::super::panel_file::document::PanelDocumentPaths;
use super::super::pull_requests_node::PullRequestsNodeService;
use super::super::repo_clone_node::{RepoCloneNodeConfig, RepoCloneNodeService};
use super::super::stories_node::{StoriesNodeService, StoryActionContext};
use super::super::story_films_node::StoryFilmsNodeService;
use super::super::ws_poll::WsPoll;
use super::{PublisherRuntime, SessionCtx, Ws, current_video_capabilities, now_ms, send_payload};
use crate::sync::{PublisherSlot, SyncPanelRegistration, SyncPublisherConfig};
use crate::terminal::SyncWakeFn;

pub(super) type TerminalExport = (String, (Vec<LineLogBatch>, u64, Option<ScreenSnapshot>));

const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

pub(super) fn run_session(
    ws: &mut Ws,
    cfg: &SyncPublisherConfig,
    slot: &PublisherSlot,
    rt: &mut PublisherRuntime,
    sync_wake: &SyncWakeFn,
    advertised_video: VideoCapabilities,
) -> bool {
    let Ok(mut ws_poll) = WsPoll::new(ws) else { return false };
    let _wake_guard = slot.io_wake.attach(ws_poll.waker());
    let mut ctx = SessionCtx {
        ws,
        cfg,
        slot,
        rt,
        sync_wake,
    };
    let (mut last_rx, mut last_ping, mut seq) = (Instant::now(), Instant::now(), 0u64);
    let grace = Instant::now() + cfg.hello_timeout.min(Duration::from_millis(250));
    let mut reconnect_now = false;
    while !slot.is_stopped() && last_rx.elapsed() < cfg.silence_timeout {
        if let Some(sampler) = &mut ctx.rt.health_sampler {
            sampler.sample_if_due(&ctx.slot.home_health, Instant::now(), now_ms());
        }
        if last_ping.elapsed() >= cfg.ping_interval {
            (seq, last_ping) = (seq.saturating_add(1), Instant::now());
            let ping = Ping {
                seq,
                sent_at_ms: now_ms(),
                node_health: ctx.slot.home_health.snapshot(),
            };
            if send_payload(ctx.ws, EnvelopePayload::Ping(ping)).is_err() {
                break;
            }
        }
        let (alive, hit_would_block) = ctx.read_inbound_step(&mut last_rx);
        if !alive {
            break;
        }
        let now = Instant::now();
        if !ctx.finish_due_enters(now) {
            break;
        }
        step_story_notes(&mut ctx, now);
        ctx.rt.panel_files.sweep_expired(now);
        ctx.rt.pull_requests.poll(now);
        ctx.rt.story_films.poll(now);
        if !ctx.flush_direct_replies()
            || !ctx.flush_panel_file_opens()
            || !ctx.flush_folder_list_replies()
            || !flush_repo_clone_outputs(&mut ctx)
            || !flush_story_action_replies(&mut ctx)
            || !ctx.flush_board_action_results()
        {
            break;
        }
        let next_wake = if ctx.rt.initial_synced || now >= grace {
            let (alive, wake) = ctx.publish_step();
            if !alive {
                break;
            }
            wake
        } else {
            Some(grace)
        };
        let current_video = current_video_capabilities(cfg, slot);
        if video_capabilities_are_stale(advertised_video, current_video) {
            tracing::info!(
                device_video = current_video.device_video,
                browser_video = current_video.browser_video,
                "H.264 encoder state changed; reconnecting publisher once to advertise the current capabilities"
            );
            reconnect_now = true;
            break;
        }
        if hit_would_block && !slot.is_stopped() {
            let wait = next_poll_timeout(&ctx, last_ping, last_rx, next_wake);
            if !wait.is_zero() {
                ws_poll.wait(Some(wait));
            }
        }
    }
    WsPoll::restore_blocking(ctx.ws);
    reconnect_now
}

fn next_poll_timeout(
    ctx: &SessionCtx<'_>,
    last_ping: Instant,
    last_rx: Instant,
    next_wake: Option<Instant>,
) -> Duration {
    let now = Instant::now();
    let mut wait = IDLE_POLL_CAP
        .min(ctx.cfg.ping_interval.saturating_sub(last_ping.elapsed()))
        .min(ctx.cfg.silence_timeout.saturating_sub(last_rx.elapsed()));
    if let Some(due) = next_wake {
        wait = wait.min(due.saturating_duration_since(now));
    }
    if let Some(due) = ctx.rt.held_inputs.next_wake() {
        wait = wait.min(due.saturating_duration_since(now));
    }
    if let Some(due) = ctx.rt.story_notes.next_wake() {
        wait = wait.min(due.saturating_duration_since(now));
    }
    if let Some(due) = ctx.rt.panel_files.next_open_deadline() {
        wait = wait.min(due.saturating_duration_since(now));
    }
    if let Some(due) = ctx.rt.repo_clones.next_wake(now) {
        wait = wait.min(due.saturating_duration_since(now));
    }
    if let Some(health_wait) = ctx.rt.health_sampler.as_ref().and_then(|s| s.next_wait(now)) {
        wait = wait.min(health_wait);
    }
    if ctx.rt.browser_exporter.has_active_watchers()
        || ctx.rt.device_exporter.has_active_watchers()
        || ctx.rt.panel_files.has_pending_opens()
        || ctx.rt.folder_lists.has_in_flight()
        || ctx.rt.repo_clones.has_active_work()
        || ctx.rt.story_films.has_active_jobs()
    {
        // A watched browser panel or H.264 device panel paces its frames on its own
        // schedule (`frame_pacing`): wait no longer than the time to its next due frame.
        let frame_wait = ctx.next_frame_wait(now);
        wait = wait.min(read_wait(publisher_read_poll(ctx.cfg.poll_interval), frame_wait));
    }
    if !ctx.slot.board_action_results_lock().is_empty()
        || ctx.slot.clone_workspaces.has_results()
        || ctx.rt.stories.has_action_replies()
    {
        return Duration::ZERO;
    }
    wait
}

pub(super) fn collect_terminal_exports(
    ctx: &mut SessionCtx<'_>,
    panels: &[&SyncPanelRegistration],
    now: Instant,
) -> (Vec<TerminalExport>, Option<Instant>) {
    let mut exports = Vec::new();
    let mut next_wake: Option<Instant> = None;
    for p in panels {
        let Some(term) = &p.terminal else { continue };
        let (pid, term_id, cur_gen) = (
            &p.summary.panel_id,
            term.output_wake.instance_id(),
            term.output_wake.generation(),
        );
        let is_new = ctx.rt.panels.get(pid).is_none_or(|t| t.term_id != term_id);
        let t = ctx.rt.ensure_track(pid, term_id);
        if is_new {
            term.output_wake.attach_sync_wake(ctx.sync_wake);
        }
        let initial_or_epoch = t.needs_initial_or_epoch();
        let has_change = t.last_gen != Some(cur_gen) || t.has_pending_history() || t.sent.2 < t.grid.screen_rev;
        let should_export = if initial_or_epoch {
            t.coalescer.mark_exported(now);
            true
        } else {
            match t.coalescer.check(has_change, now, ctx.cfg.poll_interval) {
                CoalesceDecision::Idle => {
                    term.output_wake.clear_sync_dirty();
                    if term.output_wake.generation() != cur_gen {
                        next_wake = Some(now);
                    }
                    false
                }
                CoalesceDecision::ExportNow => true,
                CoalesceDecision::WaitUntil(due) => {
                    next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                    false
                }
            }
        };
        if should_export {
            term.output_wake.clear_sync_dirty();
            let step = term.export_step(&ctx.cfg.node_id, pid, &mut t.grid, t.sent);
            exports.push((pid.clone(), step));
            t.last_gen = Some(cur_gen);
            if term.output_wake.generation() != cur_gen {
                let due = now + ctx.cfg.poll_interval;
                next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            }
        }
    }
    (exports, next_wake)
}

/// Sets the services that answer folder list, repository clone and pull request list requests.
pub(super) fn init_home_services(rt: &mut PublisherRuntime, cfg: &SyncPublisherConfig, sync_wake: &SyncWakeFn) {
    if let Some(home_dir) = &cfg.folder_list_home_dir {
        rt.folder_lists = FolderListNodeService::new(Some(home_dir.clone()), DEFAULT_FOLDER_LIST_NODE_TIMEOUT);
    }
    let gh_program = cfg.repo_clone_node.as_ref().and_then(|repo| repo.gh_program.clone());
    rt.pull_requests = PullRequestsNodeService::with_story_sink(gh_program.clone(), cfg.story_pull_requests.clone());
    rt.stories = StoriesNodeService::with_actions(
        cfg.story_feed.clone(),
        cfg.story_actions.clone(),
        Some(Arc::clone(sync_wake)),
    );
    rt.story_films = StoryFilmsNodeService::new(gh_program, cfg.horizon_root.as_deref());
    rt.repo_clones = if let Some(repo_cfg) = &cfg.repo_clone_node {
        RepoCloneNodeService::new(repo_cfg.clone())
    } else if let Some(home_dir) = &cfg.folder_list_home_dir {
        RepoCloneNodeService::new(RepoCloneNodeConfig {
            home_dir: Some(home_dir.clone()),
            ..RepoCloneNodeConfig::default()
        })
    } else {
        RepoCloneNodeService::default()
    };
}

pub(super) fn poll_offline_repo_clones(rt: &mut PublisherRuntime, slot: &PublisherSlot) {
    let now = Instant::now();
    rt.pull_requests.poll(now);
    rt.story_films.poll(now);
    for (request_id, ws_id) in slot.clone_workspaces.take_results() {
        let _ = rt.repo_clones.complete_workspace(request_id, ws_id.as_deref());
    }
    let out = rt.repo_clones.poll(Instant::now());
    for ws_req in out.workspace_requests {
        if !slot.clone_workspaces.push_request(ws_req.clone()) {
            let _ = rt.repo_clones.complete_workspace(ws_req.request_id, None);
        }
    }
}

pub(super) fn handle_repo_search(ctx: &mut SessionCtx<'_>, req: RepoSearchRequest) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    let reply = ctx.rt.repo_clones.handle_search(req, Instant::now());
    send_payload(ctx.ws, EnvelopePayload::RepoSearchReply(reply)).is_ok()
}

/// Answers a `stories-v1` request from the in-memory story feed.
pub(super) fn handle_stories(ctx: &mut SessionCtx<'_>, req: StoryListRequest) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    let reply = ctx.rt.stories.handle(req, now_ms());
    send_payload(ctx.ws, EnvelopePayload::StoryListReply(reply)).is_ok()
}

/// Answers a `story-films-v1` chunk request using the home-issued film key map.
pub(super) fn handle_story_film(ctx: &mut SessionCtx<'_>, req: StoryFilmRequest) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    let feed_state = ctx.rt.stories.feed_state_for_request();
    let reply = ctx.rt.story_films.handle(req, &feed_state, Instant::now());
    send_payload(ctx.ws, EnvelopePayload::StoryFilmReply(reply)).is_ok()
}

/// Validates and routes a `story-actions-v1` request without blocking the publisher.
pub(super) fn handle_story_action(ctx: &mut SessionCtx<'_>, req: StoryActionRequest) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    let (conn_id, device_id) = match ctx
        .cfg
        .story_action_session_lookup
        .as_ref()
        .and_then(|lookup| lookup(req.request_id))
    {
        Some((cid, dev)) => (Some(cid), dev),
        None => (None, String::new()),
    };
    let catalog = ctx.slot.catalog_lock().clone();
    let catalogs = ctx
        .slot
        .agent_models
        .as_ref()
        .map(|cache| cache.snapshot().catalogs.to_vec())
        .unwrap_or_default();
    let now_i64 = crate::current_unix_millis();
    let active_lookup = ctx.cfg.session_active_lookup.as_ref();
    let action_ctx = StoryActionContext {
        conn_id,
        device_id,
        catalog: catalog.as_ref(),
        catalogs,
        now_ms: now_i64,
    };
    if let Some(reply) = ctx
        .rt
        .stories
        .handle_action(req, action_ctx, |cid| active_lookup.is_none_or(|check| check(cid)))
    {
        return send_payload(ctx.ws, EnvelopePayload::StoryActionReply(reply)).is_ok();
    }
    true
}

pub(super) fn flush_story_action_replies(ctx: &mut SessionCtx<'_>) -> bool {
    for reply in ctx.rt.stories.take_action_replies() {
        if send_payload(ctx.ws, EnvelopePayload::StoryActionReply(reply)).is_err() {
            return false;
        }
    }
    true
}

pub(super) fn step_story_notes(ctx: &mut SessionCtx<'_>, now: Instant) {
    let Some(actions) = ctx.rt.stories.actions() else {
        return;
    };
    let catalog = ctx.slot.catalog_lock().clone();
    ctx.rt.story_notes.step(
        actions,
        catalog.as_ref(),
        &mut ctx.rt.held_inputs,
        now,
        crate::current_unix_millis(),
    );
}

pub(super) fn step_story_notes_offline(rt: &mut PublisherRuntime, slot: &PublisherSlot, now: Instant) {
    let Some(actions) = rt.stories.actions() else {
        return;
    };
    let catalog = slot.catalog_lock().clone();
    rt.story_notes.step(
        actions,
        catalog.as_ref(),
        &mut rt.held_inputs,
        now,
        crate::current_unix_millis(),
    );
}

pub(super) fn note_folder_list_request(ctx: &mut SessionCtx<'_>, request_id: u64) {
    let conn_id = ctx
        .cfg
        .folder_list_session_lookup
        .as_ref()
        .and_then(|lookup| lookup(request_id))
        .map(|(cid, _)| cid);
    ctx.rt.stories.record_folder_list_request(request_id, conn_id);
}

pub(super) fn note_folder_list_reply(ctx: &mut SessionCtx<'_>, reply: &FolderListReply) {
    let active_lookup = ctx.cfg.session_active_lookup.as_ref();
    ctx.rt
        .stories
        .record_folder_list_reply(reply, |cid| active_lookup.is_none_or(|check| check(cid)));
}

/// Answers a request about pull requests, and ignores each other message.
pub(super) fn handle_pull_requests(ctx: &mut SessionCtx<'_>, payload: EnvelopePayload) -> bool {
    let node_id = &ctx.cfg.node_id;
    let reply = match payload {
        EnvelopePayload::PullRequestListRequest(req) if req.node_id == *node_id => {
            EnvelopePayload::PullRequestListReply(ctx.rt.pull_requests.handle(req, Instant::now()))
        }
        EnvelopePayload::PullRequestPictureRequest(req) if req.node_id == *node_id => {
            let story_pr = ctx.rt.stories.story_pr_meta(&req.repository, req.number);
            EnvelopePayload::PullRequestPictureReply(ctx.rt.pull_requests.handle_picture_for_story(
                req,
                story_pr,
                Instant::now(),
            ))
        }
        EnvelopePayload::GithubReferenceRequest(req) if req.node_id == *node_id => {
            EnvelopePayload::GithubReferenceReply(ctx.rt.pull_requests.handle_reference(req, Instant::now()))
        }
        _ => return true,
    };
    send_payload(ctx.ws, reply).is_ok()
}

pub(super) fn handle_repo_probe(ctx: &mut SessionCtx<'_>, req: RepoCloneProbeRequest) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    if let Some(reply) = ctx.rt.repo_clones.submit_probe(req, Instant::now()) {
        return send_payload(ctx.ws, EnvelopePayload::RepoCloneProbeReply(reply)).is_ok();
    }
    true
}

pub(super) fn handle_panel_file_request(ctx: &mut SessionCtx<'_>, req: PanelFileRequest, scoped: bool) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    let allow_enabled = ctx.slot.allow_panel_file_fetch();
    let registration = allow_enabled.then(|| ctx.file_panel(&req.panel_id)).flatten();
    let terminal = registration.as_ref().and_then(|p| p.terminal.clone());
    let cwd = registration.and_then(|p| p.file_working_dir);
    // Without a working folder here, the paths of the document belong to another computer.
    let document = cwd.clone().and_then(|cwd| {
        let document = ctx.rt.conversation.current_document(&req.panel_id)?;
        Some(PanelDocumentPaths { document, cwd })
    });
    let client = super::super::panel_file::PanelFileClientMeta::from_pair(
        ctx.cfg
            .panel_file_client_lookup
            .as_ref()
            .and_then(|f| f(req.request_id)),
    );
    let open_ctx = super::super::panel_file::PanelFileOpenContext {
        allow_enabled,
        scoped,
        terminal,
        cwd,
        document,
        client,
    };
    if let Some(chunk) = ctx.rt.panel_files.submit_open(req, open_ctx, Arc::clone(ctx.sync_wake)) {
        return send_payload(ctx.ws, EnvelopePayload::PanelFileChunk(chunk)).is_ok();
    }
    true
}

pub(super) fn handle_repo_start(ctx: &mut SessionCtx<'_>, req: RepoCloneStart) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    if let Some(event) = ctx.rt.repo_clones.handle_start(req, Instant::now()) {
        return send_payload(ctx.ws, EnvelopePayload::RepoCloneEvent(event)).is_ok();
    }
    true
}

pub(super) fn handle_repo_cancel(ctx: &mut SessionCtx<'_>, req: &RepoCloneCancel) -> bool {
    if req.node_id != ctx.cfg.node_id {
        return true;
    }
    if let Some(event) = ctx.rt.repo_clones.handle_cancel(req) {
        return send_payload(ctx.ws, EnvelopePayload::RepoCloneEvent(event)).is_ok();
    }
    true
}

pub(super) fn flush_repo_clone_outputs(ctx: &mut SessionCtx<'_>) -> bool {
    for (request_id, ws_id) in ctx.slot.clone_workspaces.take_results() {
        if let Some(event) = ctx.rt.repo_clones.complete_workspace(request_id, ws_id.as_deref())
            && send_payload(ctx.ws, EnvelopePayload::RepoCloneEvent(event)).is_err()
        {
            return false;
        }
    }
    let out = ctx.rt.repo_clones.poll(Instant::now());
    for reply in out.probe_replies {
        if send_payload(ctx.ws, EnvelopePayload::RepoCloneProbeReply(reply)).is_err() {
            return false;
        }
    }
    for ws_req in out.workspace_requests {
        if !ctx.slot.clone_workspaces.push_request(ws_req.clone())
            && let Some(event) = ctx.rt.repo_clones.complete_workspace(ws_req.request_id, None)
            && send_payload(ctx.ws, EnvelopePayload::RepoCloneEvent(event)).is_err()
        {
            return false;
        }
    }
    for event in out.events {
        if send_payload(ctx.ws, EnvelopePayload::RepoCloneEvent(event)).is_err() {
            return false;
        }
    }
    true
}

pub(super) fn handle_conversation_inbound(ctx: &mut SessionCtx<'_>, payload: &EnvelopePayload) -> bool {
    match payload {
        EnvelopePayload::ConversationSubscribe(sub) if ctx.rt.conversation_usable => {
            handle_conversation_subscribe(ctx, sub)
        }
        EnvelopePayload::ConversationUnsubscribe(unsub) if ctx.rt.conversation_usable => {
            ctx.rt.conversation.handle_unsubscribe(&ctx.cfg.node_id, unsub);
            true
        }
        EnvelopePayload::ConversationResync(resync) if ctx.rt.conversation_usable => {
            ctx.rt.conversation.handle_resync(&ctx.cfg.node_id, resync);
            true
        }
        EnvelopePayload::ConversationPictureRequest(req) if ctx.rt.conversation_pictures_usable => {
            handle_conversation_picture_request(ctx, req)
        }
        EnvelopePayload::ConversationPictureCancel(cancel) if ctx.rt.conversation_pictures_usable => {
            tracing::debug!(
                request_id = cancel.request_id,
                "home received conversation picture cancel"
            );
            ctx.rt.conversation.handle_picture_cancel(&ctx.cfg.node_id, cancel);
            true
        }
        EnvelopePayload::ConversationFileRequest(req) if ctx.rt.conversation_files_usable => {
            handle_conversation_file_request(ctx, req)
        }
        EnvelopePayload::ConversationFileChunkAck(ack) if ctx.rt.conversation_files_usable => {
            let next = ctx
                .rt
                .conversation
                .handle_file_chunk_ack(&ctx.cfg.node_id, ack, Instant::now());
            next.into_iter().all(|p| send_payload(ctx.ws, p).is_ok())
        }
        EnvelopePayload::ConversationFileCancel(cancel) if ctx.rt.conversation_files_usable => {
            tracing::debug!(request_id = cancel.request_id, "home received conversation file cancel");
            ctx.rt.conversation.handle_file_cancel(&ctx.cfg.node_id, cancel);
            true
        }
        EnvelopePayload::ConversationHistoryRequest(req) if ctx.rt.conversation_history_usable => {
            let immediate = ctx.rt.conversation.handle_history_request(&ctx.cfg.node_id, req);
            immediate.into_iter().all(|p| send_payload(ctx.ws, p).is_ok())
        }
        _ => true,
    }
}

pub(super) fn handle_conversation_subscribe(ctx: &mut SessionCtx<'_>, sub: &ConversationSubscribe) -> bool {
    let cat = ctx.slot.catalog_lock().clone();
    let immediate = match cat.as_ref() {
        Some(cat) => {
            let panels = super::clamp_panels(cat);
            ctx.rt.conversation.handle_subscribe(&ctx.cfg.node_id, sub, &panels)
        }
        None => ctx.rt.conversation.defer_subscribe(&ctx.cfg.node_id, sub),
    };
    immediate.into_iter().all(|p| send_payload(ctx.ws, p).is_ok())
}

pub(super) fn handle_conversation_picture_request(ctx: &mut SessionCtx<'_>, req: &ConversationPictureRequest) -> bool {
    tracing::debug!(
        request_id = req.request_id,
        panel_id = %req.panel_id,
        stream_epoch = req.stream_epoch,
        revision = req.revision,
        block_id = req.block_id,
        embed_index = req.embed_index,
        max_side = req.max_side,
        "home received conversation picture request"
    );
    let cat = ctx.slot.catalog_lock().clone();
    let panels = cat.as_ref().map(super::clamp_panels).unwrap_or_default();
    ctx.rt.conversation.set_files_allowed(ctx.slot.allow_panel_file_fetch());
    let immediate =
        ctx.rt
            .conversation
            .handle_picture_request(&ctx.cfg.node_id, req, &panels, Some(Arc::clone(ctx.sync_wake)));
    immediate.into_iter().all(|p| send_payload(ctx.ws, p).is_ok())
}

pub(super) fn handle_conversation_file_request(
    ctx: &mut SessionCtx<'_>,
    req: &horizon_sync_protocol::ConversationFileRequest,
) -> bool {
    tracing::debug!(
        request_id = req.request_id,
        panel_id = %req.panel_id,
        stream_epoch = req.stream_epoch,
        revision = req.revision,
        block_id = req.block_id,
        embed_index = req.embed_index,
        max_bytes = req.max_bytes,
        "home received conversation file request"
    );
    let cat = ctx.slot.catalog_lock().clone();
    let panels = cat.as_ref().map(super::clamp_panels).unwrap_or_default();
    let immediate = ctx.rt.conversation.handle_file_request(
        &ctx.cfg.node_id,
        req,
        &panels,
        Some(Arc::clone(ctx.sync_wake)),
        Instant::now(),
    );
    immediate.into_iter().all(|p| send_payload(ctx.ws, p).is_ok())
}

pub(super) fn publish_conversation_step(
    ctx: &mut SessionCtx<'_>,
    panels: &[&SyncPanelRegistration],
    now: Instant,
    next_wake: &mut Option<Instant>,
) -> bool {
    if !ctx.rt.conversation_usable {
        return true;
    }
    for payload in ctx.rt.conversation.flush_deferred_subscribes(&ctx.cfg.node_id, panels) {
        if send_payload(ctx.ws, payload).is_err() {
            return false;
        }
    }
    if !ctx.rt.conversation.has_active_subscriptions() {
        return true;
    }
    ctx.rt.conversation.set_files_allowed(ctx.slot.allow_panel_file_fetch());
    let (convo_out, convo_wake) = ctx.rt.conversation.step(&ctx.cfg.node_id, panels, ctx.sync_wake, now);
    for payload in convo_out {
        if send_payload(ctx.ws, payload).is_err() {
            return false;
        }
    }
    if let Some(due) = convo_wake {
        *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
    }
    true
}

pub(super) fn clean_or(raw: &str, fallback: &str) -> String {
    let clean = sanitize_label(raw, MAX_LABEL_CHARS);
    if clean.is_empty() { fallback.into() } else { clean }
}

pub(super) fn clamp_coord(val: f32) -> f32 {
    let lim = MAX_COORDINATE_MAGNITUDE;
    if !val.is_finite() {
        return 0.0;
    }
    let clamped = val.clamp(-lim, lim);
    if clamped == 0.0 { 0.0 } else { clamped }
}

pub(super) fn clamp_size(val: f32) -> f32 {
    let lim = MAX_COORDINATE_MAGNITUDE;
    if !val.is_finite() || val <= 0.0 {
        return 0.0;
    }
    val.min(lim)
}

#[cfg(test)]
mod tests;
