//! Worker-thread execution of `stories-v1` actions on `horizon-stories`.
//!
//! Coordinates SQLite persistence, [`ActionResultMemory`] idempotency,
//! [`StartRateLimiter`], non-blocking UI panel open/lookup jobs, and initial
//! note queueing via [`StoryActionHandle`].

use std::collections::HashMap;
use std::path::PathBuf;

use horizon_sync_protocol::{
    STORY_ACTION_ID_BYTES, StoryActionHandOver, StoryActionKind, StoryActionReply, StoryActionSettings,
    StoryActionStart, StoryActionStatus, story_action_error_reply,
};

use super::action_bridge::{IncomingStoryAction, LoosePanelInfo, StoryActionHandle, StoryUiJob, StoryUiOutcome};
use super::actions::{
    ActionDispatch, ActionResultMemory, NoteBeforeYou, NoteInput, NotePieceTarget, StartRateLimiter,
    StoredStorySettings, StoryActionCachedResult, StoryNoteRecord, StoryNoteState, build_story_note,
    resolve_allowed_folder, validate_and_resolve_settings, validate_settings_update,
};
use super::model::{Story, StoryStepMark, story_agent_kind};
use super::store::{PanelStorySeed, StoryStore};
use super::worker_state::{WorkerContext, WorkerState, WorkerStore};
use crate::current_unix_millis;

#[derive(Clone, Debug)]
pub(super) struct ActionReplyTarget {
    pub node_id: String,
    pub request_id: u64,
}

struct PendingOpenPanelJob {
    action_id: [u8; STORY_ACTION_ID_BYTES],
    story_id: String,
    words: String,
    is_hand_over: bool,
    piece_id: String,
    step: String,
    settings: StoredStorySettings,
    agent_str: String,
}

#[derive(Clone, Copy)]
struct PendingLoosePanelJob {
    action_id: [u8; STORY_ACTION_ID_BYTES],
}

enum PendingUiJob {
    OpenPanel(Box<PendingOpenPanelJob>),
    LoosePanel(PendingLoosePanelJob),
}

struct ActionOutcome {
    status: StoryActionStatus,
    story_id: String,
    panel_id: String,
    persist: bool,
}

impl ActionOutcome {
    const fn ok(story_id: String, panel_id: String) -> Self {
        Self {
            status: StoryActionStatus::Ok,
            story_id,
            panel_id,
            persist: true,
        }
    }

    const fn err(status: StoryActionStatus, persist: bool) -> Self {
        Self {
            status,
            story_id: String::new(),
            panel_id: String::new(),
            persist,
        }
    }

    const fn err_with_story(status: StoryActionStatus, story_id: String, persist: bool) -> Self {
        Self {
            status,
            story_id,
            panel_id: String::new(),
            persist,
        }
    }
}

/// Worker-owned action state across requests.
#[derive(Default)]
pub(super) struct WorkerActionState {
    pub memory: ActionResultMemory<ActionReplyTarget>,
    pub start_rate: StartRateLimiter,
    pub seeded_from_store: bool,
    next_job_id: u64,
    pending_jobs: HashMap<u64, PendingUiJob>,
}

impl WorkerActionState {
    fn next_job_id(&mut self) -> u64 {
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        self.next_job_id
    }

    pub(super) fn seed_from_store(&mut self, store: &StoryStore, bridge: &StoryActionHandle, now_ms: i64) {
        if self.seeded_from_store {
            return;
        }
        self.seeded_from_store = true;
        if let Ok(results) = store.load_action_results(now_ms) {
            self.memory.seed(results, now_ms);
        }
        if let Ok(waiting) = store.load_waiting_notes() {
            bridge.replace_waiting_notes(waiting);
        }
    }
}

/// Processes queued note timeouts, UI job completions, and inbound actions on the stories worker.
pub(super) fn process_pending_actions(ctx: &WorkerContext<'_>, state: &mut WorkerState) {
    let bridge = ctx.actions;
    let now_ms = current_unix_millis();
    let timed_out_notes = bridge.drain_note_not_sent();
    let ui_outcomes = bridge.drain_ui_outcomes();
    let incoming = bridge.drain_incoming();

    if timed_out_notes.is_empty() && ui_outcomes.is_empty() && incoming.is_empty() {
        if !state.actions.seeded_from_store {
            let _ = state.ensure_open(ctx.path, ctx.max_stories, Some(ctx.feed_writer), Some(bridge));
        }
        return;
    }

    if !state.ensure_open(ctx.path, ctx.max_stories, Some(ctx.feed_writer), Some(bridge)) {
        for item in incoming {
            bridge.push_reply(story_action_error_reply(
                item.node_id,
                item.request_id,
                &item.req.action_id,
                StoryActionStatus::Unavailable,
            ));
        }
        return;
    }

    for (panel, at_ms) in timed_out_notes {
        if let WorkerStore::Open(opened) = &mut state.store
            && opened.mark_note_not_sent(&panel, at_ms).unwrap_or(false)
        {
            state.snapshot_dirty = true;
        }
        bridge.remove_waiting_note(&panel);
    }

    for outcome in ui_outcomes {
        handle_ui_outcome(state, bridge, outcome, now_ms);
    }

    for item in incoming {
        handle_incoming_action(state, bridge, item);
    }
}

/// Commits `waiting -> sent` in SQLite before the publisher writes Enter (`SYNC-231`).
pub(super) fn commit_note_sent_in_store(
    ctx: &WorkerContext<'_>,
    state: &mut WorkerState,
    panel: &str,
    now_ms: i64,
) -> bool {
    if !state.ensure_open(ctx.path, ctx.max_stories, Some(ctx.feed_writer), Some(ctx.actions)) {
        return false;
    }
    let committed = match &mut state.store {
        WorkerStore::Open(opened) => opened.mark_note_sent(panel, now_ms).unwrap_or(false),
        _ => false,
    };
    if committed {
        ctx.actions.remove_waiting_note(panel);
        state.snapshot_dirty = true;
    }
    committed
}

fn handle_incoming_action(state: &mut WorkerState, bridge: &StoryActionHandle, item: IncomingStoryAction) {
    let Ok(action_id): Result<[u8; STORY_ACTION_ID_BYTES], _> = item.req.action_id.as_slice().try_into() else {
        bridge.push_reply(story_action_error_reply(
            item.node_id,
            item.request_id,
            &item.req.action_id,
            StoryActionStatus::Invalid,
        ));
        return;
    };
    let target = ActionReplyTarget {
        node_id: item.node_id.clone(),
        request_id: item.request_id,
    };

    match state.actions.memory.begin_or_attach(action_id, target, item.now_ms) {
        ActionDispatch::Cached(cached) => {
            bridge.push_reply(reply_from_cached(&item.node_id, item.request_id, &cached));
            return;
        }
        ActionDispatch::JoinedInFlight => return,
        ActionDispatch::Busy => {
            bridge.push_reply(story_action_error_reply(
                item.node_id,
                item.request_id,
                &item.req.action_id,
                StoryActionStatus::Unavailable,
            ));
            return;
        }
        ActionDispatch::Start => {}
    }

    let immediate = match item.req.action.clone() {
        None => Some(ActionOutcome::err(StoryActionStatus::Invalid, true)),
        Some(StoryActionKind::Start(start)) => start_action(state, bridge, action_id, &item, &start).err(),
        Some(StoryActionKind::HandOver(ho)) => hand_over_action(state, bridge, action_id, &item, &ho).err(),
        Some(StoryActionKind::Settings(s)) => Some(settings_action(state, bridge, &item, &s)),
        Some(StoryActionKind::MakeFromPanel(m)) => make_from_panel_action(state, bridge, action_id, &m.panel_id).err(),
    };
    if let Some(outcome) = immediate {
        finish_action(state, bridge, action_id, outcome, item.now_ms);
    }
}

fn start_action(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    action_id: [u8; STORY_ACTION_ID_BYTES],
    item: &IncomingStoryAction,
    start: &StoryActionStart,
) -> Result<(), ActionOutcome> {
    if !state.actions.start_rate.check_and_record(&item.device_id, item.now_ms) {
        return Err(ActionOutcome::err(StoryActionStatus::Unavailable, false));
    }
    let cwd = resolve_allowed_folder(
        &start.cwd,
        item.workspace_cwd.as_deref(),
        &item.active_folders,
        &item.granted_folders,
    )
    .map_err(|status| ActionOutcome::err(status, true))?;

    let presets = bridge.presets();
    let resolved = validate_and_resolve_settings(start.settings.as_ref(), None, &presets, |kind| {
        item.catalogs.iter().find(|c| c.kind == kind as i32).cloned()
    })
    .map_err(|status| ActionOutcome::err(status, true))?;

    let cwd_str = cwd.to_string_lossy().into_owned();
    let WorkerStore::Open(opened) = &mut state.store else {
        return Err(ActionOutcome::err(StoryActionStatus::Unavailable, false));
    };
    let story_id = opened
        .create_story_from_action(&start.words, &cwd_str, &resolved.stored, item.now_ms)
        .map_err(|_| ActionOutcome::err(StoryActionStatus::Unavailable, false))?;
    state.snapshot_dirty = true;

    let agent_str = story_agent_kind(resolved.preset.kind).unwrap_or_default().to_owned();
    let job_id = state.actions.next_job_id();
    let stored = resolved.stored.clone();
    if !bridge.push_ui_job(StoryUiJob::OpenPanel {
        job_id,
        workspace_id: start.workspace_id.clone(),
        resolved: Box::new(resolved),
        cwd,
    }) {
        let _ = opened.set_story_waits(&story_id, "panel action queue is full", item.now_ms);
        return Err(ActionOutcome::err_with_story(
            StoryActionStatus::Unavailable,
            story_id,
            true,
        ));
    }
    state.actions.pending_jobs.insert(
        job_id,
        PendingUiJob::OpenPanel(Box::new(PendingOpenPanelJob {
            action_id,
            story_id,
            words: start.words.clone(),
            is_hand_over: false,
            piece_id: String::new(),
            step: String::new(),
            settings: stored,
            agent_str,
        })),
    );
    Ok(())
}

fn hand_over_action(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    action_id: [u8; STORY_ACTION_ID_BYTES],
    item: &IncomingStoryAction,
    hand_over: &StoryActionHandOver,
) -> Result<(), ActionOutcome> {
    if !state.actions.start_rate.check_and_record(&item.device_id, item.now_ms) {
        return Err(ActionOutcome::err(StoryActionStatus::Unavailable, false));
    }
    let WorkerStore::Open(opened) = &mut state.store else {
        return Err(ActionOutcome::err(StoryActionStatus::Unavailable, false));
    };
    let story = opened
        .load_story(&hand_over.story_id)
        .map_err(|_| ActionOutcome::err(StoryActionStatus::Unavailable, false))?
        .ok_or_else(|| ActionOutcome::err(StoryActionStatus::NotFound, true))?;

    let cwd = resolve_hand_over_folder(&story, item)
        .map_err(|status| ActionOutcome::err_with_story(status, story.id.clone(), true))?;
    let presets = bridge.presets();
    let resolved = validate_and_resolve_settings(hand_over.settings.as_ref(), story.settings.as_ref(), &presets, |k| {
        item.catalogs.iter().find(|c| c.kind == k as i32).cloned()
    })
    .map_err(|status| ActionOutcome::err_with_story(status, story.id.clone(), true))?;

    opened
        .update_story_newest_words(&story.id, &hand_over.words, item.now_ms)
        .map_err(|_| ActionOutcome::err_with_story(StoryActionStatus::Unavailable, story.id.clone(), false))?;
    state.snapshot_dirty = true;

    let agent_str = story_agent_kind(resolved.preset.kind).unwrap_or_default().to_owned();
    let job_id = state.actions.next_job_id();
    let stored = resolved.stored.clone();
    if !bridge.push_ui_job(StoryUiJob::OpenPanel {
        job_id,
        workspace_id: String::new(),
        resolved: Box::new(resolved),
        cwd,
    }) {
        return Err(ActionOutcome::err_with_story(
            StoryActionStatus::Unavailable,
            story.id,
            true,
        ));
    }
    state.actions.pending_jobs.insert(
        job_id,
        PendingUiJob::OpenPanel(Box::new(PendingOpenPanelJob {
            action_id,
            story_id: story.id,
            words: hand_over.words.clone(),
            is_hand_over: true,
            piece_id: hand_over.piece_id.clone(),
            step: hand_over.step.clone(),
            settings: stored,
            agent_str,
        })),
    );
    Ok(())
}

fn settings_action(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    item: &IncomingStoryAction,
    req: &StoryActionSettings,
) -> ActionOutcome {
    let Some(proto_settings) = &req.settings else {
        return ActionOutcome::err(StoryActionStatus::Invalid, true);
    };
    let presets = bridge.presets();
    let stored = match validate_settings_update(proto_settings, &presets, |kind| {
        item.catalogs.iter().find(|c| c.kind == kind as i32).cloned()
    }) {
        Ok(s) => s,
        Err(status) => return ActionOutcome::err(status, true),
    };
    let WorkerStore::Open(opened) = &mut state.store else {
        return ActionOutcome::err(StoryActionStatus::Unavailable, false);
    };
    match opened.update_story_settings(&req.story_id, &stored, item.now_ms) {
        Ok(true) => {
            state.snapshot_dirty = true;
            ActionOutcome::ok(req.story_id.clone(), String::new())
        }
        Ok(false) => ActionOutcome::err(StoryActionStatus::NotFound, true),
        Err(_) => ActionOutcome::err(StoryActionStatus::Unavailable, false),
    }
}

fn make_from_panel_action(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    action_id: [u8; STORY_ACTION_ID_BYTES],
    panel_id: &str,
) -> Result<(), ActionOutcome> {
    let job_id = state.actions.next_job_id();
    if !bridge.push_ui_job(StoryUiJob::LookupLoosePanel {
        job_id,
        panel_id: panel_id.to_owned(),
    }) {
        return Err(ActionOutcome::err(StoryActionStatus::Unavailable, false));
    }
    state
        .actions
        .pending_jobs
        .insert(job_id, PendingUiJob::LoosePanel(PendingLoosePanelJob { action_id }));
    Ok(())
}

fn handle_ui_outcome(state: &mut WorkerState, bridge: &StoryActionHandle, outcome: StoryUiOutcome, now_ms: i64) {
    match outcome {
        StoryUiOutcome::PanelOpened { job_id, result } => {
            if let Some(PendingUiJob::OpenPanel(job)) = state.actions.pending_jobs.remove(&job_id) {
                complete_open_panel_job(state, bridge, *job, result, now_ms);
            }
        }
        StoryUiOutcome::LoosePanel { job_id, info } => {
            if let Some(PendingUiJob::LoosePanel(job)) = state.actions.pending_jobs.remove(&job_id) {
                complete_loose_panel_job(state, bridge, job, info, now_ms);
            }
        }
    }
}

fn complete_open_panel_job(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    job: PendingOpenPanelJob,
    result: Result<String, (StoryActionStatus, String)>,
    now_ms: i64,
) {
    let outcome = match result {
        Ok(panel_id) => {
            let note_text = build_note_from_store(&state.store, &job);
            let record = StoryNoteRecord {
                panel: panel_id.clone(),
                story_id: job.story_id.clone(),
                agent: job.agent_str,
                state: StoryNoteState::Waiting,
                note_text,
                queued_ms: now_ms,
                updated_ms: now_ms,
            };
            if let WorkerStore::Open(opened) = &mut state.store {
                let _ = opened.queue_story_note(&record);
            }
            bridge.upsert_waiting_note(record);
            state.snapshot_dirty = true;
            ActionOutcome::ok(job.story_id, panel_id)
        }
        Err((status, reason)) => {
            if !job.is_hand_over
                && let WorkerStore::Open(opened) = &mut state.store
            {
                let _ = opened.set_story_waits(&job.story_id, &reason, now_ms);
                state.snapshot_dirty = true;
            }
            ActionOutcome::err_with_story(status, job.story_id, true)
        }
    };
    finish_action(state, bridge, job.action_id, outcome, now_ms);
}

fn complete_loose_panel_job(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    job: PendingLoosePanelJob,
    info: Option<LoosePanelInfo>,
    now_ms: i64,
) {
    let outcome = match info {
        None => ActionOutcome::err(StoryActionStatus::NotFound, true),
        Some(info) => match &mut state.store {
            WorkerStore::Open(opened) => match opened.create_story_from_panel(&PanelStorySeed {
                panel: &info.panel_id,
                title: &info.title,
                words: &info.words,
                agent: &info.agent,
                session_id: &info.session_id,
                folder: &info.folder,
                now_ms,
            }) {
                Ok(Some(story_id)) => {
                    state.snapshot_dirty = true;
                    ActionOutcome::ok(story_id, info.panel_id)
                }
                Ok(None) => ActionOutcome::err(StoryActionStatus::NotFound, true),
                Err(_) => ActionOutcome::err(StoryActionStatus::Unavailable, false),
            },
            _ => ActionOutcome::err(StoryActionStatus::Unavailable, false),
        },
    };
    finish_action(state, bridge, job.action_id, outcome, now_ms);
}

fn resolve_hand_over_folder(story: &Story, item: &IncomingStoryAction) -> Result<PathBuf, StoryActionStatus> {
    if !story.folder.trim().is_empty() {
        let canon = std::fs::canonicalize(story.folder.trim()).map_err(|_| StoryActionStatus::BadFolder)?;
        if canon.is_dir() {
            return Ok(canon);
        }
    }
    resolve_allowed_folder(
        "",
        item.workspace_cwd.as_deref(),
        &item.active_folders,
        &item.granted_folders,
    )
}

fn build_note_from_store(store: &WorkerStore, job: &PendingOpenPanelJob) -> String {
    let loaded = match store {
        WorkerStore::Open(opened) => opened.load_story(&job.story_id).ok().flatten(),
        _ => None,
    };
    let (title, slug, open_steps, piece_target, before_you) = match &loaded {
        Some(row) => {
            let slug = row
                .slug
                .clone()
                .unwrap_or_else(|| job.story_id.chars().take(12).collect());
            let open_steps: Vec<String> = row
                .plan
                .iter()
                .filter(|s| s.mark != StoryStepMark::Done)
                .map(|s| s.text.clone())
                .collect();
            let piece_target = job
                .is_hand_over
                .then(|| resolve_hand_over_target(row, &job.piece_id, &job.step))
                .flatten();
            let before_you = row.pieces.last().map(|piece| {
                let pr_key = match (&piece.repository, piece.number) {
                    (Some(repo), Some(num)) => Some(format!("{repo}#{num}")),
                    _ => None,
                };
                (piece.title.clone(), pr_key)
            });
            (row.title.clone(), slug, open_steps, piece_target, before_you)
        }
        None => (
            String::new(),
            job.story_id.chars().take(12).collect(),
            Vec::new(),
            None,
            None,
        ),
    };

    let target_ref = piece_target.as_ref().map(|(num, name)| NotePieceTarget {
        number: *num,
        name: name.as_str(),
    });
    let before_ref = before_you.as_ref().map(|(sentence, pr)| NoteBeforeYou {
        sentence: sentence.as_str(),
        pr_key: pr.as_deref(),
    });
    build_story_note(&NoteInput {
        words: &job.words,
        story_title: &title,
        slug: &slug,
        hand_over_piece: target_ref,
        last_finished_piece: before_ref,
        open_steps: &open_steps,
        settings: &job.settings,
    })
}

fn resolve_hand_over_target(story: &Story, piece_id: &str, step_name: &str) -> Option<(usize, String)> {
    if !piece_id.is_empty()
        && let Some((idx, piece)) = story.pieces.iter().enumerate().find(|(_, p)| p.id == piece_id)
    {
        return Some((idx + 1, piece.title.clone()));
    }
    let wanted = step_name.trim();
    if !wanted.is_empty() {
        if let Some((idx, step)) = story
            .plan
            .iter()
            .enumerate()
            .find(|(_, s)| s.text.trim().eq_ignore_ascii_case(wanted))
        {
            return Some((idx + 1, step.text.clone()));
        }
        return Some((0, wanted.to_owned()));
    }
    story
        .plan
        .iter()
        .enumerate()
        .find(|(_, s)| s.mark != StoryStepMark::Done)
        .map(|(idx, s)| (idx + 1, s.text.clone()))
}

fn finish_action(
    state: &mut WorkerState,
    bridge: &StoryActionHandle,
    action_id: [u8; STORY_ACTION_ID_BYTES],
    outcome: ActionOutcome,
    now_ms: i64,
) {
    let cached = StoryActionCachedResult {
        action_id,
        status: outcome.status,
        story_id: outcome.story_id,
        panel_id: outcome.panel_id,
        created_ms: now_ms,
    };
    if outcome.persist
        && let WorkerStore::Open(opened) = &mut state.store
    {
        let _ = opened.record_action_result(&cached, now_ms);
    }
    let waiters = state
        .actions
        .memory
        .finish(action_id, cached.clone(), outcome.persist, now_ms);
    for waiter in waiters {
        bridge.push_reply(reply_from_cached(&waiter.node_id, waiter.request_id, &cached));
    }
}

fn reply_from_cached(node_id: &str, request_id: u64, cached: &StoryActionCachedResult) -> StoryActionReply {
    StoryActionReply {
        node_id: node_id.to_owned(),
        request_id,
        action_id: cached.action_id.to_vec(),
        status: cached.status as i32,
        story_id: cached.story_id.clone(),
        panel_id: cached.panel_id.clone(),
    }
}
