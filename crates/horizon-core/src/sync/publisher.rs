#[cfg(all(test, unix))]
mod direct_input_tests;
mod panel_input;
mod pictures;
mod session;
#[cfg(all(test, unix))]
mod title_tests;
mod workspace_folder;

pub(crate) use self::pictures::PictureSlot;
use self::pictures::PictureTracker;
use self::session::{clamp_coord, clamp_size, clean_or};

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, FolderListRequest, InputOutcome,
    InputStatus, MAX_LABEL_CHARS, MAX_SYNC_MACHINE_SESSIONS, MAX_SYNC_MACHINES, MAX_SYNC_PANELS_PER_WORKSPACE,
    MAX_SYNC_TOTAL_PANELS, MAX_SYNC_WORKSPACES, MachineSessionSummary, MachineSummary, NodePublish, PanelFileChunk,
    PanelFileChunkAck, PanelFileDiscard, PanelKind, PanelSummary, PanelSyncCursor, PendingRestart, Pong, Welcome,
    WorkspaceSummary, clamp_machine_timestamp_ms, conversation_files_usable_on_connection,
    conversation_history_usable_on_connection, conversation_pictures_usable_on_connection,
    conversation_usable_on_connection, decode_and_sanitize_envelope, effective_client_input_ttl_ms,
    evaluate_node_input, sanitize_agent_context, sanitize_agent_why, sanitize_brief_field, sanitize_label,
    sanitize_path_display, sanitize_prompt_detail, sanitize_prompt_tool, validate_machine_name,
    validate_machine_session, validate_sync_id,
};
use tungstenite::{Error as WsErr, Message, WebSocket};

use self::panel_input::{HOLD_FULL_DETAIL, HeldPanelInputs, Hold, deliver_panel_input};
use super::agent_models::AgentModelCache;
use super::browser::{BROWSER_VIDEO_ADVERTISED, BrowserFrameExporter, can_advertise_browser_video};
use super::conversation::ConversationPublisher;
use super::device::DeviceFrameExporter;
use super::device_video::VideoCapabilities;
use super::device_video::budget::EncodeBudgetController;
use super::folder_list::FolderListNodeService;
use super::frame_pacing::earliest_wait;
use super::output_coalesce::OutputCoalescer;
use super::panel_file::PanelFileNodeService;
use super::pull_requests_node::PullRequestsNodeService;
use super::repo_clone_node::{DEFAULT_CLONE_SHUTDOWN_WAIT, RepoCloneNodeService};
use super::ws_poll::WsPoll;
use super::{
    MAX_INBOUND_BOARD_ACTIONS, PublisherSlot, SyncInboundBoardAction, SyncNodeCatalog, SyncPanelRegistration,
    SyncPublisherConfig, connect_node_ws, next_backoff_delay, send_payload,
};
use crate::current_unix_millis;
use crate::terminal::{GridScrollTracker, SyncWakeFn};

type Ws = WebSocket<TcpStream>;

const MAX_RECENT_INPUTS: usize = 256;
const MAX_PENDING_PROMPT_SUBMITS: usize = 64;
const MAX_TRACKED_EPOCHS: usize = MAX_SYNC_TOTAL_PANELS * 2;
const MAX_TRACKER_EPOCH: u64 = (i64::MAX as u64) / 2;

fn now_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

#[derive(Default)]
struct PanelTrack {
    term_id: u64,
    has_published: bool,
    grid: GridScrollTracker,
    last_gen: Option<u64>,
    hub_acked: PanelSyncCursor,
    sent: (u64, u64, u64),
    coalescer: OutputCoalescer,
}

impl PanelTrack {
    fn has_pending_history(&self) -> bool {
        !self.grid.alt_screen && self.sent.1 < self.grid.tail_line_no
    }

    fn needs_initial_or_epoch(&self) -> bool {
        !self.has_published || self.grid.epoch == 0 || self.sent.0 != self.grid.epoch
    }

    fn has_pending_export(&self) -> bool {
        self.has_pending_history() || self.sent.2 < self.grid.screen_rev || self.needs_initial_or_epoch()
    }
}

/// What the last summary publish held: workspaces, panels, machines and the agent model catalog generation.
type PublishSignature = (
    Vec<WorkspaceSummary>,
    Vec<PanelSummary>,
    Vec<MachineSummary>,
    u64,
    Option<PendingRestart>,
);

struct PendingPromptSubmit {
    panel_id: String,
    prompt_id: String,
    terminal: crate::SyncTerminalHandle,
    due_at: Instant,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct PublisherRuntime {
    store_id: Option<String>,
    initial_synced: bool,
    catalog_rev: Option<u64>,
    last_sig: Option<PublishSignature>,
    panels: HashMap<String, PanelTrack>,
    encode_budget: EncodeBudgetController,
    browser_exporter: BrowserFrameExporter,
    browser_pictures: PictureTracker,
    device_exporter: DeviceFrameExporter,
    device_pictures: PictureTracker,
    conversation: ConversationPublisher,
    conversation_usable: bool,
    conversation_pictures_usable: bool,
    conversation_files_usable: bool,
    conversation_history_usable: bool,
    panel_files: PanelFileNodeService,
    folder_lists: FolderListNodeService,
    repo_clones: RepoCloneNodeService,
    pull_requests: PullRequestsNodeService,
    hub_epochs: HashMap<String, u64>,
    recent_inputs: VecDeque<(String, u64, InputStatus)>,
    in_flight_board_actions: HashMap<(String, u64), Option<&'static str>>,
    held_inputs: HeldPanelInputs,
    pending_prompt_submits: Vec<PendingPromptSubmit>,
}

impl PublisherRuntime {
    fn on_welcome(&mut self, welcome: &Welcome, enable_conversation_sync: bool) {
        let store_changed = self.store_id.as_deref().is_some_and(|prev| prev != welcome.store_id);
        (self.store_id, self.last_sig, self.initial_synced) = (Some(welcome.store_id.clone()), None, false);
        self.browser_exporter.reset(&mut self.encode_budget);
        self.browser_pictures.clear(None);
        self.device_exporter.reset(&mut self.encode_budget);
        self.device_pictures.clear(None);
        self.conversation.reset();
        self.conversation_usable = conversation_usable_on_connection(enable_conversation_sync, &welcome.capabilities);
        self.conversation_pictures_usable =
            conversation_pictures_usable_on_connection(enable_conversation_sync, &welcome.capabilities);
        self.conversation_files_usable =
            conversation_files_usable_on_connection(enable_conversation_sync, &welcome.capabilities);
        self.conversation_history_usable =
            conversation_history_usable_on_connection(enable_conversation_sync, &welcome.capabilities);
        self.encode_budget.reset();
        self.panel_files.on_welcome(&welcome.capabilities);
        self.folder_lists.clear();
        if store_changed {
            (self.catalog_rev, self.hub_epochs, self.recent_inputs) = (None, HashMap::new(), VecDeque::new());
            self.in_flight_board_actions.clear();
            self.pending_prompt_submits.clear();
            for t in self.panels.values_mut() {
                (t.has_published, t.hub_acked) = (false, PanelSyncCursor::default());
                (t.grid.epoch_floor, t.grid.published_floor) = (t.grid.epoch, 0);
            }
        }
        for t in self.panels.values_mut() {
            let a = &t.hub_acked;
            let ok = t.has_published && a.epoch == t.grid.epoch;
            let resume = (a.epoch, a.acked_line_no, a.known_screen_rev);
            t.sent = if ok { resume } else { (0, 0, 0) };
            t.coalescer.reset();
        }
    }

    fn record_epoch(&mut self, pid: &str, ep: u64) {
        if !(1..=MAX_TRACKER_EPOCH).contains(&ep) {
            return;
        }
        if let Some(prev) = self.hub_epochs.get_mut(pid) {
            *prev = (*prev).max(ep);
        } else if self.hub_epochs.len() < MAX_TRACKED_EPOCHS {
            self.hub_epochs.insert(pid.to_string(), ep);
        } else if let Some(evict) = self.hub_epochs.keys().find(|k| !self.panels.contains_key(*k)).cloned() {
            self.hub_epochs.remove(&evict);
            self.hub_epochs.insert(pid.to_string(), ep);
        }
    }

    fn rebase_track_above(&mut self, pid: &str, hub_ep: u64) {
        if !(1..=MAX_TRACKER_EPOCH).contains(&hub_ep) {
            return;
        }
        self.record_epoch(pid, hub_ep);
        let Some(t) = self.panels.get_mut(pid) else { return };
        t.grid.epoch_floor = t.grid.epoch_floor.max(hub_ep);
        let stale = t.grid.epoch > 0 && (t.grid.epoch < hub_ep || (!t.has_published && t.grid.epoch == hub_ep));
        if stale {
            t.grid.epoch = hub_ep + 1;
            (t.grid.epoch_floor, t.grid.published_floor) = (t.grid.epoch, 0);
            (t.hub_acked, t.sent) = (PanelSyncCursor::default(), (0, 0, 0));
        }
    }

    fn ensure_track(&mut self, pid: &str, term_id: u64) -> &mut PanelTrack {
        let prev_ep = self.panels.get(pid).map_or(0, |t| t.grid.epoch);
        self.record_epoch(pid, prev_ep);
        let floor = self.hub_epochs.get(pid).copied().unwrap_or(0).max(prev_ep);
        let t = self.panels.entry(pid.to_string()).or_default();
        if t.term_id != term_id {
            *t = PanelTrack::default();
            (t.term_id, t.grid.epoch_floor) = (term_id, floor);
        }
        t
    }

    fn flush_pending_prompt_submits(&mut self, now: Instant, catalog: Option<&SyncNodeCatalog>) {
        self.pending_prompt_submits.retain(|entry| {
            if now < entry.due_at {
                return true;
            }
            let prompt_still_active = catalog.is_some_and(|cat| {
                cat.panels.iter().any(|p| {
                    p.summary.panel_id == entry.panel_id
                        && p.current_prompt()
                            .is_some_and(|active| active.prompt_id == entry.prompt_id)
                })
            });
            if prompt_still_active && entry.terminal.is_live() {
                let _ = entry.terminal.write_input(&entry.bytes);
            }
            false
        });
    }

    fn queue_prompt_submit(
        &mut self,
        panel_id: String,
        prompt_id: String,
        terminal: crate::SyncTerminalHandle,
        due_at: Instant,
        bytes: Vec<u8>,
    ) {
        if self.pending_prompt_submits.len() >= MAX_PENDING_PROMPT_SUBMITS {
            self.pending_prompt_submits.remove(0);
        }
        self.pending_prompt_submits.push(PendingPromptSubmit {
            panel_id,
            prompt_id,
            terminal,
            due_at,
            bytes,
        });
    }

    fn apply_hub_cursors(&mut self, node_id: &str, cursors: Vec<PanelSyncCursor>) {
        for cur in cursors {
            if cur.node_id != node_id {
                continue;
            }
            self.rebase_track_above(&cur.panel_id, cur.epoch);
            let Some(t) = self.panels.get_mut(&cur.panel_id).filter(|t| t.has_published) else {
                continue;
            };
            if (cur.epoch, cur.acked_line_no) >= (t.hub_acked.epoch, t.hub_acked.acked_line_no) {
                t.hub_acked = cur.clone();
            }
            if cur.epoch == t.grid.epoch {
                let (l, r) = (t.sent.1.max(cur.acked_line_no), t.sent.2.max(cur.known_screen_rev));
                t.sent = (cur.epoch, l, r);
            }
        }
    }

    fn prune_missing_panels(&mut self, node_id: &str, live: &HashSet<&str>) -> Vec<EnvelopePayload> {
        let all: Vec<_> = self.panels.iter().map(|(k, t)| (k.clone(), t.grid.epoch)).collect();
        self.panels.retain(|id, _| live.contains(id.as_str()));
        self.browser_exporter.prune_missing(live, &mut self.encode_budget);
        self.device_exporter.prune_missing(live, &mut self.encode_budget);
        for (id, ep) in all {
            if !live.contains(id.as_str()) {
                self.record_epoch(&id, ep);
            }
        }
        self.conversation.prune_missing(node_id, live)
    }

    fn refresh_offline_grids(&mut self, catalog: Option<&SyncNodeCatalog>) {
        let Some(cat) = catalog else { return };
        let live: HashSet<&str> = cat.panels.iter().map(|p| p.summary.panel_id.as_str()).collect();
        let _ = self.prune_missing_panels("", &live);
        for p in &cat.panels {
            let Some(term) = &p.terminal else { continue };
            let cur_gen = term.output_wake.generation();
            let t = self.ensure_track(&p.summary.panel_id, term.output_wake.instance_id());
            if t.last_gen != Some(cur_gen) {
                term.refresh_tracker(&mut t.grid);
                t.last_gen = Some(cur_gen);
            }
        }
    }
}

pub(super) fn current_video_capabilities(cfg: &SyncPublisherConfig, slot: &PublisherSlot) -> VideoCapabilities {
    let library_ready = slot.device_video_library.is_ready();
    #[cfg(test)]
    let browser_video_enabled = slot.browser_video_test_override.is_some() || BROWSER_VIDEO_ADVERTISED;
    #[cfg(not(test))]
    let browser_video_enabled = BROWSER_VIDEO_ADVERTISED;
    VideoCapabilities {
        device_video: cfg.device_mirror.video_codec.allows_h264() && library_ready,
        browser_video: can_advertise_browser_video(cfg.device_mirror, library_ready, browser_video_enabled),
    }
}

pub(super) fn run_publisher_worker(cfg: &SyncPublisherConfig, slot: &Arc<PublisherSlot>) {
    let fold = cfg.node_id.bytes().fold(0u64, |a, b| a.rotate_left(5) ^ u64::from(b));
    let (mut delay, mut rng) = (cfg.reconnect_min, (now_ms() ^ fold) | 1);
    #[cfg(test)]
    let browser_exporter = if let Some(factory) = &slot.browser_video_test_override {
        BrowserFrameExporter::with_test_config(
            cfg.device_mirror,
            true,
            Arc::clone(&slot.device_video_library),
            Some(Arc::clone(factory)),
        )
    } else {
        BrowserFrameExporter::new(cfg.device_mirror, Arc::clone(&slot.device_video_library))
    };
    #[cfg(not(test))]
    let browser_exporter = BrowserFrameExporter::new(cfg.device_mirror, Arc::clone(&slot.device_video_library));
    let mut rt = PublisherRuntime {
        encode_budget: EncodeBudgetController::new(cfg.device_mirror.encode_budget_percent),
        browser_exporter,
        device_exporter: DeviceFrameExporter::new(cfg.device_mirror, Arc::clone(&slot.device_video_library)),
        ..PublisherRuntime::default()
    };
    if let Some(policy) = &cfg.panel_file_policy {
        rt.panel_files = PanelFileNodeService::new(policy.clone());
    }
    rt.conversation.set_upload_policy(rt.panel_files.policy().clone());
    session::init_home_services(&mut rt, cfg);
    let sync_wake: SyncWakeFn = {
        let s = Arc::clone(slot);
        Arc::new(move || s.wake())
    };
    rt.device_exporter.set_sync_wake(Some(Arc::clone(&sync_wake)));

    while !slot.is_stopped() {
        let known = rt.store_id.clone().unwrap_or_default();
        let video_caps = current_video_capabilities(cfg, slot);
        match connect_node_ws(cfg, &known, video_caps) {
            Ok((mut ws, welcome)) => {
                let connected_at = Instant::now();
                slot.set_status(true, None);
                rt.on_welcome(&welcome, cfg.enable_conversation_sync);
                let reconnect_now = session::run_session(&mut ws, cfg, slot, &mut rt, &sync_wake, video_caps);
                rt.browser_exporter.reset(&mut rt.encode_budget);
                rt.browser_pictures.clear(Some(&slot.browser_pictures));
                rt.device_exporter.reset(&mut rt.encode_budget);
                rt.device_pictures.clear(Some(&slot.device_pictures));
                rt.conversation.reset();
                rt.conversation_usable = false;
                rt.conversation_pictures_usable = false;
                rt.conversation_files_usable = false;
                rt.conversation_history_usable = false;
                rt.encode_budget.reset();
                slot.set_online(false);
                let _ = ws.close(None);
                if slot.is_stopped() {
                    break;
                }
                if reconnect_now {
                    delay = cfg.reconnect_min;
                    continue;
                }
                if connected_at.elapsed() >= cfg.reconnect_min {
                    delay = cfg.reconnect_min;
                }
            }
            Err(err) => {
                let msg = err.to_string();
                let should_stop = cfg.stop_on_identity_mismatch && msg.contains("identity_mismatch");
                slot.set_status(false, Some(msg));
                if should_stop {
                    slot.stop.store(true, std::sync::atomic::Ordering::Release);
                    break;
                }
            }
        }
        let wait = next_backoff_delay(&mut delay, cfg.reconnect_min, cfg.reconnect_max, &mut rng);
        wait_offline_backoff(slot, cfg.poll_interval, &mut rt, wait);
    }
    rt.repo_clones.cancel_all_and_wait(DEFAULT_CLONE_SHUTDOWN_WAIT);
}

fn wait_offline_backoff(slot: &PublisherSlot, step: Duration, rt: &mut PublisherRuntime, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !slot.is_stopped() {
        let cat = slot.catalog_lock().clone();
        rt.flush_pending_prompt_submits(Instant::now(), cat.as_ref());
        rt.refresh_offline_grids(cat.as_ref());
        session::poll_offline_repo_clones(rt, slot);
        let wait = step.min(deadline.saturating_duration_since(Instant::now()));
        let guard = slot.catalog_lock();
        if !slot.is_stopped() {
            let _ = slot.condvar.wait_timeout(guard, wait);
        }
    }
}

struct SessionCtx<'a> {
    ws: &'a mut Ws,
    cfg: &'a SyncPublisherConfig,
    slot: &'a PublisherSlot,
    rt: &'a mut PublisherRuntime,
    sync_wake: &'a SyncWakeFn,
}

impl SessionCtx<'_> {
    fn publish_step(&mut self) -> (bool, Option<Instant>) {
        let Some(cat) = self.slot.catalog_lock().clone() else {
            return (true, None);
        };
        let workspaces = build_workspace_summaries(&self.cfg.node_id, &cat.workspaces);
        let panels = clamp_panels(&cat);
        let live: HashSet<&str> = panels.iter().map(|p| p.summary.panel_id.as_str()).collect();
        for payload in self.rt.prune_missing_panels(&self.cfg.node_id, &live) {
            if send_payload(self.ws, payload).is_err() {
                return (false, None);
            }
        }
        let all_panels = cat.panels.iter().map(|p| p.summary.panel_id.as_str());
        let now = Instant::now();
        self.rt.panel_files.keep_uploads(&self.cfg.node_id, all_panels, now);
        let (exports, mut next_wake) = session::collect_terminal_exports(self, &panels, now);

        let (panel_summaries, sig_panels) = build_panel_summaries(&self.cfg.node_id, &panels, &self.rt.panels);
        let machines = build_machine_summaries(&self.cfg.node_id, &cat.machines);
        let models = self
            .slot
            .agent_models
            .as_ref()
            .map(AgentModelCache::snapshot)
            .unwrap_or_default();
        let next_sig = (
            workspaces.clone(),
            sig_panels,
            machines.clone(),
            models.generation,
            cat.pending_restart.clone(),
        );
        if self.rt.last_sig.as_ref() != Some(&next_sig) {
            let mut msg = NodePublish::default();
            (msg.node_id, msg.catalog_rev) = (self.cfg.node_id.clone(), self.rt.catalog_rev.unwrap_or(0));
            (msg.workspaces, msg.panels, msg.machines) = (workspaces, panel_summaries, machines);
            msg.agent_models = models.catalogs.to_vec();
            msg.pending_restart.clone_from(&cat.pending_restart);
            for catalog in &mut msg.agent_models {
                catalog.node_id.clone_from(&self.cfg.node_id);
            }
            if send_payload(self.ws, EnvelopePayload::NodePublish(msg)).is_err() {
                return (false, None);
            }
            if let Some(rev) = &mut self.rt.catalog_rev {
                *rev = rev.saturating_add(1);
            }
            self.rt.last_sig = Some(next_sig);
        }

        for (panel_id, (batches, next_line, snap)) in exports {
            for batch in batches {
                if send_payload(self.ws, EnvelopePayload::LineLogBatch(batch)).is_err() {
                    return (false, None);
                }
            }
            let sent_scr = snap.as_ref().map(|s| s.screen_rev);
            if let Some(scr) = snap
                && send_payload(self.ws, EnvelopePayload::ScreenSnapshot(scr)).is_err()
            {
                return (false, None);
            }
            let mut pub_ep = 0;
            if let Some(t) = self.rt.panels.get_mut(&panel_id) {
                (t.has_published, pub_ep) = (true, t.grid.epoch);
                t.sent = (pub_ep, next_line, sent_scr.unwrap_or(t.sent.2));
                if t.has_pending_export() {
                    next_wake = Some(next_wake.map_or(now, |prev| prev.min(now)));
                }
            }
            self.rt.record_epoch(&panel_id, pub_ep);
        }
        let now = Instant::now();
        let browser_frames =
            self.rt
                .browser_exporter
                .export_due_frames(&self.cfg.node_id, &panels, now, &mut self.rt.encode_budget);
        self.rt
            .browser_pictures
            .sync(&self.rt.browser_exporter, &panels, &self.slot.browser_pictures);
        for frame in browser_frames {
            if send_payload(self.ws, EnvelopePayload::BrowserFrame(frame)).is_err() {
                return (false, None);
            }
        }
        let device_frames =
            self.rt
                .device_exporter
                .export_due_frames(&self.cfg.node_id, &panels, now, &mut self.rt.encode_budget);
        self.rt
            .device_pictures
            .sync(&self.rt.device_exporter, &panels, &self.slot.device_pictures);
        for frame in device_frames {
            if send_payload(self.ws, EnvelopePayload::DeviceFrame(frame)).is_err() {
                return (false, None);
            }
        }
        if !session::publish_conversation_step(self, &panels, now, &mut next_wake) {
            return (false, None);
        }
        (true, next_wake)
    }

    /// The time until the publisher must look at a browser page or an H.264 device panel
    /// again, so that a stream keeps its frame rate. `None` gives the usual poll time.
    fn next_frame_wait(&self, now: Instant) -> Option<Duration> {
        earliest_wait(
            self.rt.browser_exporter.next_frame_wait(now, &self.rt.encode_budget),
            self.rt.device_exporter.next_h264_frame_due_in(now),
        )
    }

    fn read_inbound_step(&mut self, last_rx: &mut Instant) -> (bool, bool) {
        WsPoll::prepare_read(self.ws);
        for _ in 0..16 {
            match self.ws.read() {
                Ok(Message::Binary(bytes)) => {
                    *last_rx = Instant::now();
                    let Ok(env) = decode_and_sanitize_envelope(&bytes) else {
                        return (false, false);
                    };
                    let ok = match env.payload {
                        Some(EnvelopePayload::Ping(p)) => {
                            let (seq, sent_at_ms) = (p.seq, p.sent_at_ms);
                            send_payload(self.ws, EnvelopePayload::Pong(Pong { seq, sent_at_ms })).is_ok()
                        }
                        Some(EnvelopePayload::BoardSummary(b)) => {
                            for p in b.panels.into_iter().filter(|p| p.node_id == self.cfg.node_id) {
                                self.rt.rebase_track_above(&p.panel_id, p.epoch);
                            }
                            if self.rt.last_sig.is_some() {
                                self.rt.catalog_rev.get_or_insert(1);
                            }
                            self.rt.initial_synced = true;
                            true
                        }
                        Some(EnvelopePayload::PanelSyncRequest(req)) => {
                            self.rt.apply_hub_cursors(&self.cfg.node_id, req.cursors);
                            self.rt.initial_synced = true;
                            true
                        }
                        Some(EnvelopePayload::BrowserWatchDemand(demand)) => {
                            if demand.node_id == self.cfg.node_id {
                                self.rt
                                    .browser_exporter
                                    .apply_demand(demand, &mut self.rt.encode_budget);
                            }
                            true
                        }
                        Some(EnvelopePayload::DeviceWatchDemand(demand)) => {
                            if demand.node_id == self.cfg.node_id {
                                self.rt.device_exporter.apply_demand(demand, &mut self.rt.encode_budget);
                            }
                            true
                        }
                        Some(EnvelopePayload::ClientInput(inp)) => self.handle_client_input(inp),
                        Some(EnvelopePayload::PanelFileRequest(req)) => {
                            session::handle_panel_file_request(self, req, false)
                        }
                        Some(EnvelopePayload::PanelFilePreview(req)) => {
                            session::handle_panel_file_request(self, req, true)
                        }
                        Some(EnvelopePayload::PanelFileUpload(chunk)) => self.handle_panel_upload(&chunk),
                        Some(EnvelopePayload::PanelFileDiscard(req)) => self.handle_panel_discard(&req),
                        Some(EnvelopePayload::PanelFileChunkAck(ack)) => self.handle_panel_file_chunk_ack(&ack),
                        Some(EnvelopePayload::FolderListRequest(req)) => self.handle_folder_list_request(req),
                        Some(EnvelopePayload::RepoSearchRequest(req)) => session::handle_repo_search(self, req),
                        Some(EnvelopePayload::PullRequestListRequest(req)) => session::handle_pull_requests(self, req),
                        Some(EnvelopePayload::RepoCloneProbeRequest(req)) => session::handle_repo_probe(self, req),
                        Some(EnvelopePayload::RepoCloneStart(req)) => session::handle_repo_start(self, req),
                        Some(EnvelopePayload::RepoCloneCancel(req)) => session::handle_repo_cancel(self, &req),
                        Some(
                            payload @ (EnvelopePayload::ConversationSubscribe(_)
                            | EnvelopePayload::ConversationUnsubscribe(_)
                            | EnvelopePayload::ConversationResync(_)
                            | EnvelopePayload::ConversationPictureRequest(_)
                            | EnvelopePayload::ConversationPictureCancel(_)
                            | EnvelopePayload::ConversationFileRequest(_)
                            | EnvelopePayload::ConversationFileChunkAck(_)
                            | EnvelopePayload::ConversationFileCancel(_)
                            | EnvelopePayload::ConversationHistoryRequest(_)),
                        ) => session::handle_conversation_inbound(self, &payload),
                        Some(EnvelopePayload::Error(err)) => {
                            let is_mismatch = err.code == "identity_mismatch";
                            self.slot.set_error(Some(format!("{}: {}", err.code, err.message)));
                            if self.cfg.stop_on_identity_mismatch && is_mismatch {
                                self.slot.stop.store(true, std::sync::atomic::Ordering::Release);
                            }
                            !err.fatal
                        }
                        _ => true,
                    };
                    if !ok {
                        return (false, false);
                    }
                    WsPoll::prepare_read(self.ws);
                }
                Ok(Message::Ping(_)) => {
                    *last_rx = Instant::now();
                    WsPoll::restore_blocking(self.ws);
                    let _ = self.ws.flush();
                    WsPoll::prepare_read(self.ws);
                }
                Ok(Message::Pong(_)) => *last_rx = Instant::now(),
                Ok(Message::Frame(_)) => {}
                Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return (true, true);
                }
                Ok(Message::Close(_) | Message::Text(_)) | Err(_) => return (false, false),
            }
        }
        (true, false)
    }

    fn flush_board_action_results(&mut self) -> bool {
        let now = Instant::now();
        self.rt.held_inputs.take_overdue_and_queue(now);
        for ready in self.rt.held_inputs.take_ready_board_actions(now) {
            self.slot.board_actions_lock().push_back(ready);
        }
        if !self.deliver_due_held_inputs(now) {
            return false;
        }
        let mut pending = self.slot.sweep_expired_board_actions(now_ms());
        pending.extend(self.slot.board_action_results_lock().drain(..));
        for mut status in pending {
            let key = (status.device_id.clone(), status.input_seq);
            let folder_notice = self.rt.in_flight_board_actions.remove(&key).flatten();
            if status.outcome == InputOutcome::Delivered as i32
                && let Some(notice) = folder_notice
            {
                status.detail = notice.into();
            }
            self.record_recent_input(status.device_id.clone(), status.input_seq, status.clone());
            if send_payload(self.ws, EnvelopePayload::InputStatus(status)).is_err() {
                return false;
            }
            let release_now = Instant::now();
            self.rt.held_inputs.finish_and_queue(&key, release_now);
            if !self.deliver_due_held_inputs(release_now) {
                return false;
            }
        }
        true
    }

    fn deliver_due_held_inputs(&mut self, now: Instant) -> bool {
        let mut cursor = now;
        while let Some(held) = self.rt.held_inputs.pop_next_due_release(cursor) {
            if !deliver_panel_input(self, held.input, now_ms()) {
                return false;
            }
            cursor = Instant::now();
        }
        true
    }

    fn record_recent_input(&mut self, device_id: String, input_seq: u64, status: InputStatus) {
        if self.rt.recent_inputs.len() >= MAX_RECENT_INPUTS {
            self.rt.recent_inputs.pop_front();
        }
        self.rt.recent_inputs.push_back((device_id, input_seq, status));
    }

    fn handle_client_input(&mut self, inp: ClientInput) -> bool {
        if inp.target_node_id != self.cfg.node_id {
            return true;
        }
        if let Some((_, _, s)) = self
            .rt
            .recent_inputs
            .iter()
            .find(|t| t.0 == inp.device_id && t.1 == inp.input_seq)
        {
            return send_payload(self.ws, EnvelopePayload::InputStatus(s.clone())).is_ok();
        }
        if let Some(ClientInputPayload::BoardAction(action)) = &inp.payload {
            let key = (inp.device_id.clone(), inp.input_seq);
            if self.rt.in_flight_board_actions.contains_key(&key) {
                return true;
            }
            let oc = evaluate_node_input(DeviceRole::Full, &inp, now_ms(), true, None);
            if oc != InputOutcome::Delivered {
                let status = InputStatus {
                    device_id: inp.device_id.clone(),
                    input_seq: inp.input_seq,
                    outcome: oc as i32,
                    detail: String::new(),
                };
                self.record_recent_input(inp.device_id, inp.input_seq, status.clone());
                return send_payload(self.ws, EnvelopePayload::InputStatus(status)).is_ok();
            }
            if self.slot.board_actions_lock().len() + self.rt.held_inputs.deferred_board_actions_len()
                >= MAX_INBOUND_BOARD_ACTIONS
            {
                let status = InputStatus {
                    device_id: inp.device_id.clone(),
                    input_seq: inp.input_seq,
                    outcome: InputOutcome::TargetMissing as i32,
                    detail: "board action queue full".into(),
                };
                self.record_recent_input(inp.device_id, inp.input_seq, status.clone());
                return send_payload(self.ws, EnvelopePayload::InputStatus(status)).is_ok();
            }
            let expires_at_ms = inp
                .created_at_ms
                .saturating_add(u64::from(effective_client_input_ttl_ms(&inp)));
            let mut action = action.clone();
            let folder_notice = workspace_folder::prepare(&mut action);
            let item = SyncInboundBoardAction {
                device_id: inp.device_id,
                input_seq: inp.input_seq,
                action,
            };
            if let Some(queued) = self
                .rt
                .held_inputs
                .begin_or_defer(key.clone(), item, expires_at_ms, Instant::now())
            {
                self.slot.board_actions_lock().push_back(queued);
            }
            self.rt.in_flight_board_actions.insert(key, folder_notice);
            return true;
        }
        match self.rt.held_inputs.try_hold_at(inp, Instant::now()) {
            Hold::Deliver(inp) => deliver_panel_input(self, inp, now_ms()),
            Hold::Held => true,
            Hold::Full(inp) => {
                let status = InputStatus {
                    device_id: inp.device_id.clone(),
                    input_seq: inp.input_seq,
                    outcome: InputOutcome::Refused as i32,
                    detail: HOLD_FULL_DETAIL.into(),
                };
                self.record_recent_input(inp.device_id, inp.input_seq, status.clone());
                send_payload(self.ws, EnvelopePayload::InputStatus(status)).is_ok()
            }
        }
    }

    fn flush_panel_file_opens(&mut self) -> bool {
        for chunk in self.rt.panel_files.take_ready_opens(Instant::now()) {
            if send_payload(self.ws, EnvelopePayload::PanelFileChunk(chunk)).is_err() {
                return false;
            }
        }
        true
    }

    fn file_panel(&self, id: &str) -> Option<super::SyncPanelRegistration> {
        self.slot
            .catalog_lock()
            .as_ref()?
            .panels
            .iter()
            .find(|p| p.summary.panel_id == id)
            .cloned()
    }

    fn handle_panel_upload(&mut self, chunk: &PanelFileChunk) -> bool {
        if chunk.node_id != self.cfg.node_id {
            return true;
        }
        let allowed = self.slot.allow_panel_file_fetch();
        let local = allowed
            && self
                .file_panel(&chunk.panel_id)
                .is_some_and(|p| p.terminal.is_some() && p.file_working_dir.is_some());
        let reply = self.rt.panel_files.upload(chunk, allowed, local);
        send_payload(self.ws, EnvelopePayload::PanelFileUploadReply(reply)).is_ok()
    }

    fn handle_panel_discard(&mut self, req: &PanelFileDiscard) -> bool {
        if req.node_id != self.cfg.node_id {
            return true;
        }
        let allowed = self.slot.allow_panel_file_fetch();
        let local = allowed
            && self
                .file_panel(&req.panel_id)
                .is_some_and(|p| p.terminal.is_some() && p.file_working_dir.is_some());
        let reply = self.rt.panel_files.discard(req, allowed, local);
        send_payload(self.ws, EnvelopePayload::PanelFileDiscardReply(reply)).is_ok()
    }

    fn handle_panel_file_chunk_ack(&mut self, ack: &PanelFileChunkAck) -> bool {
        if ack.node_id != self.cfg.node_id {
            return true;
        }
        if let Some(chunk) = self.rt.panel_files.handle_ack(ack) {
            return send_payload(self.ws, EnvelopePayload::PanelFileChunk(chunk)).is_ok();
        }
        true
    }

    fn handle_folder_list_request(&mut self, req: FolderListRequest) -> bool {
        if req.node_id != self.cfg.node_id {
            return true;
        }
        let recent_candidates = if req.path.is_empty() {
            self.collect_recent_folder_candidates()
        } else {
            Vec::new()
        };
        if let Some(immediate) = self.rt.folder_lists.submit(req, recent_candidates) {
            return send_payload(self.ws, EnvelopePayload::FolderListReply(immediate)).is_ok();
        }
        true
    }

    fn collect_recent_folder_candidates(&self) -> Vec<PathBuf> {
        let Some(cat) = self.slot.catalog_lock().clone() else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for ws in cat.workspaces.iter().rev() {
            if !ws.cwd.is_empty() {
                candidates.push(PathBuf::from(&ws.cwd));
            }
        }
        for panel in cat.panels.iter().rev() {
            if let Some(dir) = &panel.file_working_dir {
                candidates.push(dir.clone());
            }
        }
        candidates
    }

    fn flush_folder_list_replies(&mut self) -> bool {
        for reply in self.rt.folder_lists.take_ready(Instant::now()) {
            if send_payload(self.ws, EnvelopePayload::FolderListReply(reply)).is_err() {
                return false;
            }
        }
        true
    }
}

fn build_workspace_summaries(node_id: &str, workspaces: &[WorkspaceSummary]) -> Vec<WorkspaceSummary> {
    let mut seen = HashSet::new();
    workspaces
        .iter()
        .filter(|w| validate_sync_id(&w.workspace_id, "id").is_ok() && seen.insert(w.workspace_id.as_str()))
        .take(MAX_SYNC_WORKSPACES)
        .map(|raw| {
            let mut w = raw.clone();
            (w.node_id, w.name) = (node_id.into(), clean_or(&w.name, &w.workspace_id));
            w.cwd = sanitize_path_display(&w.cwd);
            w.origin_label = sanitize_label(&w.origin_label, MAX_LABEL_CHARS);
            (w.position_x, w.position_y) = (clamp_coord(w.position_x), clamp_coord(w.position_y));
            w
        })
        .collect()
}

fn clamp_panels(cat: &SyncNodeCatalog) -> Vec<&SyncPanelRegistration> {
    let (mut seen, mut per_ws, mut out) = (HashSet::new(), HashMap::new(), Vec::new());
    for p in &cat.panels {
        let s = &p.summary;
        let valid = validate_sync_id(&s.panel_id, "id").is_ok() && validate_sync_id(&s.workspace_id, "id").is_ok();
        if out.len() >= MAX_SYNC_TOTAL_PANELS || !valid || !seen.insert(s.panel_id.as_str()) {
            continue;
        }
        let cnt = per_ws.entry(s.workspace_id.as_str()).or_insert(0usize);
        if *cnt < MAX_SYNC_PANELS_PER_WORKSPACE {
            *cnt += 1;
            out.push(p);
        }
    }
    out
}

fn build_panel_summaries(
    node_id: &str,
    panels: &[&SyncPanelRegistration],
    tracks: &HashMap<String, PanelTrack>,
) -> (Vec<PanelSummary>, Vec<PanelSummary>) {
    let (mut wire, mut sig) = (Vec::with_capacity(panels.len()), Vec::with_capacity(panels.len()));
    let now = now_ms();
    for p in panels {
        let mut item = p.summary.clone();
        item.last_activity_at_ms = clamp_machine_timestamp_ms(item.last_activity_at_ms, now);
        (item.agent_context_tokens, item.agent_cache_expires_at_ms) =
            sanitize_agent_context(item.agent_context_tokens, item.agent_cache_expires_at_ms, now);
        item.agent_update_wait =
            horizon_sync_protocol::AgentUpdateWait::try_from(item.agent_update_wait).map_or(0, |v| v as i32);
        let tr = tracks.get(&item.panel_id);
        (item.node_id, item.name) = (node_id.into(), clean_or(&item.name, &item.panel_id));
        item.title = sanitize_label(&item.title, MAX_LABEL_CHARS);
        (item.rows, item.cols) = tr.map_or((24, 80), |t| t.grid.prev_dims);
        (item.epoch, item.tail_line_no, item.screen_rev) =
            tr.map_or((0, 0, 0), |t| (t.grid.epoch, t.grid.tail_line_no, t.grid.screen_rev));
        if let Some(term) = &p.terminal {
            item.scrollback_limit = term.scrollback_limit();
        }
        if let Some(t) = tr {
            item.history_lines = t.grid.history_lines();
        }
        (item.position_x, item.position_y) = (clamp_coord(item.position_x), clamp_coord(item.position_y));
        (item.width, item.height) = (clamp_size(item.width), clamp_size(item.height));
        (item.active_prompt_id, item.active_prompt_label) = match p.current_prompt() {
            Some(pr) if validate_sync_id(&pr.prompt_id, "id").is_ok() => {
                item.prompt_detail = sanitize_prompt_detail(&item.prompt_detail);
                item.prompt_tool = sanitize_prompt_tool(&item.prompt_tool);
                (pr.prompt_id.clone(), sanitize_label(&pr.label, MAX_LABEL_CHARS))
            }
            _ => {
                item.prompt_detail.clear();
                item.prompt_tool.clear();
                item.prompt_harmless = false;
                (String::new(), String::new())
            }
        };
        if item.owner_panel_id.is_empty()
            || item.owner_panel_id == item.panel_id
            || validate_sync_id(&item.owner_panel_id, "panel_summary.owner_panel_id").is_err()
        {
            item.owner_panel_id.clear();
            item.owner_updated_at_ms = 0;
        }
        item.brief_goal = sanitize_brief_field(&item.brief_goal);
        item.brief_now = sanitize_brief_field(&item.brief_now);
        item.brief_result = sanitize_brief_field(&item.brief_result);
        item.agent_why = sanitize_agent_why(item.agent_why.take());
        // Keep brief_goal, brief_now, and brief_result in the republish signature
        // so brief updates trigger catalog publication; rapid brief-only updates
        // are throttled in the home producer to at most once every 2 s per panel.
        let mut norm = item.clone();
        (
            norm.tail_line_no,
            norm.screen_rev,
            norm.attention_updated_at_ms,
            norm.history_lines,
            norm.owner_updated_at_ms,
        ) = (0, 0, 0, 0, 0);
        wire.push(item);
        sig.push(norm);
    }
    (wire, sig)
}

fn build_machine_summaries(node_id: &str, machines: &[MachineSummary]) -> Vec<MachineSummary> {
    let now = now_ms();
    let mut seen = HashSet::new();
    machines
        .iter()
        .filter(|m| validate_machine_name(&m.name, "machine.name").is_ok() && seen.insert(m.name.to_ascii_lowercase()))
        .take(MAX_SYNC_MACHINES)
        .map(|raw| {
            let mut seen_sessions = HashSet::new();
            let sessions: Vec<MachineSessionSummary> = raw
                .sessions
                .iter()
                .filter(|s| {
                    validate_machine_session(&s.session, "machine.session").is_ok()
                        && seen_sessions.insert(s.session.as_str())
                })
                .take(MAX_SYNC_MACHINE_SESSIONS)
                .map(|s| MachineSessionSummary {
                    session: s.session.clone(),
                    attention: Attention::try_from(s.attention).map_or(0, |v| v as i32),
                    agent_kind: PanelKind::try_from(s.agent_kind).map_or(0, |v| v as i32),
                })
                .collect();
            MachineSummary {
                node_id: node_id.into(),
                name: raw.name.clone(),
                provider: sanitize_label(&raw.provider, MAX_LABEL_CHARS),
                size: sanitize_label(&raw.size, MAX_LABEL_CHARS),
                place: sanitize_label(&raw.place, MAX_LABEL_CHARS),
                price_per_hour: sanitize_label(&raw.price_per_hour, MAX_LABEL_CHARS),
                folder: sanitize_path_display(&raw.folder),
                status: sanitize_label(&raw.status, MAX_LABEL_CHARS),
                sessions,
                started_at_ms: clamp_machine_timestamp_ms(raw.started_at_ms, now),
                last_agent_activity_ms: clamp_machine_timestamp_ms(raw.last_agent_activity_ms, now),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::panel_input::resolve_input_bytes;
    use super::*;
    use crate::sync::{SyncActivePrompt, split_prompt_submit_bytes};
    use horizon_sync_protocol::PanelKind;

    fn sample_catalog() -> SyncNodeCatalog {
        let ws = WorkspaceSummary {
            workspace_id: "ws-z".into(),
            name: "Zeta".into(),
            color_idx: 2,
            position_x: 100.0,
            position_y: 200.0,
            sort_order: 1,
            ..Default::default()
        };
        let mut reg = SyncPanelRegistration::new("p-1", "ws-z", "colors", PanelKind::Command, None);
        reg.summary.sort_order = 3;
        reg.summary.position_x = 120.0;
        reg.summary.position_y = 260.0;
        reg.summary.width = 900.0;
        reg.summary.height = 420.0;
        SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![reg],
            machines: Vec::new(),
            pending_restart: None,
        }
    }

    fn catalog_sig(cat: &SyncNodeCatalog) -> (Vec<WorkspaceSummary>, Vec<PanelSummary>) {
        let workspaces = build_workspace_summaries("rig-home", &cat.workspaces);
        let clamped = clamp_panels(cat);
        let (_, sig_panels) = build_panel_summaries("rig-home", &clamped, &HashMap::new());
        (workspaces, sig_panels)
    }

    #[test]
    fn summaries_preserve_sort_order_and_layout_and_detect_mutations() {
        let base = sample_catalog();
        let ws_out = build_workspace_summaries("rig-home", &base.workspaces);
        assert_eq!(ws_out[0].sort_order, 1);
        assert_eq!((ws_out[0].position_x, ws_out[0].position_y), (100.0, 200.0));
        assert_eq!(ws_out[0].color_idx, 2);

        let clamped = clamp_panels(&base);
        let (wire_panels, _) = build_panel_summaries("rig-home", &clamped, &HashMap::new());
        assert_eq!(wire_panels[0].sort_order, 3);
        assert_eq!((wire_panels[0].position_x, wire_panels[0].position_y), (120.0, 260.0));
        assert_eq!((wire_panels[0].width, wire_panels[0].height), (900.0, 420.0));

        let base_sig = catalog_sig(&base);

        let mut ws_sort = base.clone();
        ws_sort.workspaces[0].sort_order = 0;
        assert_ne!(catalog_sig(&ws_sort), base_sig);

        let mut ws_pos = base.clone();
        ws_pos.workspaces[0].position_x = 450.0;
        assert_ne!(catalog_sig(&ws_pos), base_sig);

        let mut ws_color = base.clone();
        ws_color.workspaces[0].color_idx = 5;
        assert_ne!(catalog_sig(&ws_color), base_sig);

        let mut pn_sort = base.clone();
        pn_sort.panels[0].summary.sort_order = 0;
        assert_ne!(catalog_sig(&pn_sort), base_sig);

        let mut pn_pos = base.clone();
        pn_pos.panels[0].summary.position_y = 600.0;
        assert_ne!(catalog_sig(&pn_pos), base_sig);

        let mut pn_size = base.clone();
        pn_size.panels[0].summary.width = 640.0;
        pn_size.panels[0].summary.height = 360.0;
        assert_ne!(catalog_sig(&pn_size), base_sig);

        // Non-structural fields (attention_updated_at_ms, owner_updated_at_ms) do not trigger catalog republish.
        let mut noisy = base.clone();
        noisy.panels[0].summary.attention_updated_at_ms = 99_999;
        assert_eq!(catalog_sig(&noisy), base_sig);

        // Ownership changes trigger republish; invalid or self-owning IDs are cleared cleanly.
        let mut owned_a = base.clone();
        owned_a.panels[0].summary.owner_panel_id = "agent-a".into();
        owned_a.panels[0].summary.owner_updated_at_ms = 1_700_000_100;
        let sig_a = catalog_sig(&owned_a);
        assert_ne!(sig_a, base_sig);

        let mut owned_a_ts = owned_a.clone();
        owned_a_ts.panels[0].summary.owner_updated_at_ms = 1_700_000_200;
        assert_eq!(catalog_sig(&owned_a_ts), sig_a);

        let mut owned_b = owned_a.clone();
        owned_b.panels[0].summary.owner_panel_id = "agent-b".into();
        assert_ne!(catalog_sig(&owned_b), sig_a);

        let mut self_owned = base.clone();
        self_owned.panels[0].summary.owner_panel_id = "p-1".into();
        self_owned.panels[0].summary.owner_updated_at_ms = 1_700_000_300;
        let clamped_self = clamp_panels(&self_owned);
        let (wire_self, _) = build_panel_summaries("rig-home", &clamped_self, &HashMap::new());
        assert_eq!(
            (wire_self[0].owner_panel_id.as_str(), wire_self[0].owner_updated_at_ms),
            ("", 0)
        );
        assert_eq!(catalog_sig(&self_owned), base_sig);

        let mut invalid_owner = base;
        invalid_owner.panels[0].summary.owner_panel_id = "bad space".into();
        invalid_owner.panels[0].summary.owner_updated_at_ms = 1_700_000_400;
        let clamped_invalid = clamp_panels(&invalid_owner);
        let (wire_invalid, _) = build_panel_summaries("rig-home", &clamped_invalid, &HashMap::new());
        assert_eq!(
            (
                wire_invalid[0].owner_panel_id.as_str(),
                wire_invalid[0].owner_updated_at_ms
            ),
            ("", 0)
        );
        assert_eq!(catalog_sig(&invalid_owner), base_sig);
    }

    #[test]
    fn resolve_input_bytes_rejects_empty_approve_or_reject_bytes_while_allowing_reply() {
        use horizon_sync_protocol::PromptDecision;
        let question_prompt = SyncActivePrompt {
            prompt_id: "prompt:p1:1".into(),
            label: crate::SYNC_PROMPT_LABEL_QUESTION.into(),
            approve_bytes: Vec::new(),
            reject_bytes: Vec::new(),
        };
        let make_action = |decision: PromptDecision, reply: &str| ClientInput {
            payload: Some(ClientInputPayload::PromptAction(horizon_sync_protocol::PromptAction {
                prompt_id: "prompt:p1:1".into(),
                decision: decision as i32,
                reply_text: reply.into(),
            })),
            ..ClientInput::default()
        };

        assert_eq!(
            resolve_input_bytes(&make_action(PromptDecision::Approve, ""), Some(&question_prompt)),
            None
        );
        assert_eq!(
            resolve_input_bytes(&make_action(PromptDecision::Reject, ""), Some(&question_prompt)),
            None
        );
        assert_eq!(
            resolve_input_bytes(
                &make_action(PromptDecision::ReplyText, "core-tests"),
                Some(&question_prompt)
            ),
            Some(b"core-tests\r".to_vec())
        );

        let perm_prompt = SyncActivePrompt {
            approve_bytes: b"y\r".to_vec(),
            reject_bytes: b"n\r".to_vec(),
            ..question_prompt
        };
        assert_eq!(
            resolve_input_bytes(&make_action(PromptDecision::Approve, ""), Some(&perm_prompt)),
            Some(b"y\r".to_vec())
        );
        assert_eq!(
            resolve_input_bytes(&make_action(PromptDecision::Reject, ""), Some(&perm_prompt)),
            Some(b"n\r".to_vec())
        );
    }

    #[test]
    fn build_panel_summaries_preserves_question_options_prompt_detail_and_clears_without_prompt() {
        let menu = "Pick target\n1. alpha\n2. beta\n3. gamma\n4. delta\n5. epsilon\n6. zeta\n7. eta\n8. theta\n9. iota";
        let mut catalog = SyncNodeCatalog::default();
        let mut panel = SyncPanelRegistration {
            summary: horizon_sync_protocol::PanelSummary {
                panel_id: "p1".into(),
                workspace_id: "w1".into(),
                name: "Claude".into(),
                prompt_detail: menu.into(),
                prompt_tool: "AskUserQuestion".into(),
                prompt_harmless: false,
                ..Default::default()
            },
            terminal: None,
            browser: None,
            device: None,
            file_working_dir: None,
            conversation_assets: crate::conversation_assets::PanelConversationAssetSource::disallowed(),
            title_permission: None,
            active_prompt: Some(SyncActivePrompt {
                prompt_id: "prompt:p1:1".into(),
                label: crate::SYNC_PROMPT_LABEL_QUESTION.into(),
                approve_bytes: Vec::new(),
                reject_bytes: Vec::new(),
            }),
        };
        catalog.panels.push(panel.clone());

        let clamped = clamp_panels(&catalog);
        let (wire_active, _) = build_panel_summaries("rig-home", &clamped, &HashMap::new());
        assert_eq!(wire_active[0].prompt_detail, menu);
        assert_eq!(wire_active[0].prompt_tool, "AskUserQuestion");
        assert!(!wire_active[0].prompt_harmless);

        panel.active_prompt = None;
        catalog.panels = vec![panel];
        let clamped_idle = clamp_panels(&catalog);
        let (wire_idle, _) = build_panel_summaries("rig-home", &clamped_idle, &HashMap::new());
        assert_eq!(wire_idle[0].prompt_detail, "");
        assert_eq!(wire_idle[0].prompt_tool, "");
        assert!(!wire_idle[0].prompt_harmless);
    }

    #[test]
    fn split_prompt_submit_bytes_separates_trailing_cr_only_when_preceded_by_text() {
        assert_eq!(split_prompt_submit_bytes(b"y\r"), (&b"y"[..], Some(&b"\r"[..])));
        assert_eq!(split_prompt_submit_bytes(b"n\r"), (&b"n"[..], Some(&b"\r"[..])));
        assert_eq!(split_prompt_submit_bytes(b"yes\r"), (&b"yes"[..], Some(&b"\r"[..])));
        assert_eq!(split_prompt_submit_bytes(b"\r"), (&b"\r"[..], None));
        assert_eq!(split_prompt_submit_bytes(b"y"), (&b"y"[..], None));
        assert_eq!(
            split_prompt_submit_bytes(b"printf 'ok'\n"),
            (&b"printf 'ok'\n"[..], None)
        );
        assert_eq!(split_prompt_submit_bytes(b""), (&b""[..], None));
    }

    #[test]
    fn pending_prompt_submit_drops_when_prompt_resolves_before_due() {
        let (term, _mirror) = crate::Terminal::spawn_synced_mirror(4, 20, 16);
        let mut rt = PublisherRuntime::default();
        let now = Instant::now();
        rt.queue_prompt_submit(
            "p1".into(),
            "prompt:p1:1".into(),
            term.sync_handle(),
            now + Duration::from_millis(250),
            b"\r".to_vec(),
        );
        // Before due: stays queued even if catalog is empty.
        rt.flush_pending_prompt_submits(now + Duration::from_millis(100), None);
        assert_eq!(rt.pending_prompt_submits.len(), 1);

        // At due with resolved prompt (no active_prompt in catalog): dropped without writing.
        let mut cat = SyncNodeCatalog::default();
        cat.panels.push(SyncPanelRegistration {
            summary: horizon_sync_protocol::PanelSummary {
                panel_id: "p1".into(),
                workspace_id: "w1".into(),
                ..Default::default()
            },
            terminal: Some(term.sync_handle()),
            browser: None,
            device: None,
            file_working_dir: None,
            conversation_assets: crate::conversation_assets::PanelConversationAssetSource::disallowed(),
            active_prompt: None,
            title_permission: None,
        });
        rt.flush_pending_prompt_submits(now + Duration::from_millis(250), Some(&cat));
        assert!(rt.pending_prompt_submits.is_empty());
    }

    #[test]
    fn panel_track_pending_export_covers_scrollback_screen_and_epoch() {
        let mut t = PanelTrack {
            has_published: true,
            sent: (2, 100, 5),
            ..PanelTrack::default()
        };
        t.grid.epoch = 2;
        t.grid.tail_line_no = 100;
        t.grid.screen_rev = 5;
        assert!(!t.has_pending_export());

        // Pending scrollback after a partial export wakes on the primary screen, not alt screen.
        t.grid.tail_line_no = 2_500;
        assert!(t.has_pending_export());
        t.grid.alt_screen = true;
        assert!(!t.has_pending_export());
        t.grid.alt_screen = false;
        t.grid.tail_line_no = 100;

        // Pending screen snapshot wakes.
        t.grid.screen_rev = 6;
        assert!(t.has_pending_export());
        t.grid.screen_rev = 5;

        // Epoch change or unpublished state wakes.
        t.grid.epoch = 3;
        assert!(t.has_pending_export());
        t.grid.epoch = 2;
        t.has_published = false;
        assert!(t.has_pending_export());
    }
}
