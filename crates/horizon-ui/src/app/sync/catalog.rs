//! Sync v2 local board catalog planning, fingerprinting, and publication.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{AgentBrief, AgentContextUse, BlockedCause, PromptDetail, published_agent_brief};

use horizon_core::browser::manifest::live_host;
use horizon_core::conversation_assets::PanelConversationAssetSource;
use horizon_core::sync::SyncPanelSummary;
use horizon_core::sync::{
    MAX_NODE_QUEUED_TEXT_BYTES, SyncAgentUpdateWait, SyncDesktopTarget, SyncDevicePanelMeta, SyncMachineSummary,
    SyncNodeCatalog, SyncPanelRegistration, SyncWorkspaceSummary, validate_sync_id,
};
use horizon_core::{
    Board, Config, DevicePanelState, Panel, PanelId, PanelKind, ReportedTurn, TitlePermission, WORKSPACE_COLORS,
    Workspace, WorkspaceId, browser_actor, published_panel_activity_ms, workspace_panel_activity_millis,
};

use super::message_queue::{message_queue_revision, published_message_queue};
use crate::app::HorizonApp;
use crate::app::agent_updates::UpdateWait;
use crate::app::panels::conversation_body::own_reported_turn;
use crate::device_widget::DeviceUiState;

fn f32_hash_bits(val: f32) -> u32 {
    if !val.is_finite() || val == 0.0 {
        0
    } else {
        val.to_bits()
    }
}

/// Minimum interval between brief-only catalog republishes for a single panel.
pub(super) const BRIEF_REPUBLISH_INTERVAL: Duration = Duration::from_secs(2);

/// Minimum interval between detail-only prompt republishes for a single panel.
pub(super) const PROMPT_DETAIL_REPUBLISH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Default)]
pub(super) struct PanelAttentionInfo {
    pub(super) att: horizon_core::Attention,
    since_ms: i64,
    cause: Option<BlockedCause>,
    screen: Option<TitlePermission>,
    prompt_number: Option<u64>,
    menu: Option<u64>,
    background_tasks: u32,
}

impl PanelAttentionInfo {
    pub(super) fn has_active_prompt(&self, panel: &Panel) -> bool {
        !panel.child_exited()
            && self.att == horizon_core::Attention::NeedsYou
            && panel.terminal().is_some()
            && (self.prompt_number.is_some() || self.screen.is_some())
    }

    fn hash_for_publish(&self, h: &mut DefaultHasher) {
        (self.att, self.since_ms, self.cause).hash(h);
        (self.prompt_number, self.menu, self.background_tasks).hash(h);
        self.screen.as_ref().map(TitlePermission::id).hash(h);
    }
}

impl HorizonApp {
    fn catalog_prompt_detail(&self, panel: &Panel, info: &PanelAttentionInfo, now: Instant) -> Option<PromptDetail> {
        let prompt_active = info.prompt_number.is_some() && !panel.child_exited() && panel.terminal().is_some();
        effective_prompt_detail_for_publish(
            prompt_active,
            self.attention.prompt_detail(&panel.local_id),
            info.cause,
            self.sync.published.prompt_details.get(&panel.local_id),
            now,
        )
    }

    pub(super) fn catalog_attention(&self, panel: &Panel) -> PanelAttentionInfo {
        let (att, since_ms) = self.panel_attention_and_since(panel);
        let source = self.attention.board();
        let title_wait = source.waits_on_title(&panel.local_id);
        let screen = if title_wait {
            self.published_title_permission(panel).cloned()
        } else {
            None
        };
        // A blocked turn can have no cause or detail. Only the turn state distinguishes it from a failure.
        let prompt_number =
            (!title_wait && self.panel_waits_for_input(panel, att)).then(|| source.prompt_number(&panel.local_id));
        let background_tasks = if !panel.child_exited()
            && panel.kind.is_agent()
            && !self.sync.is_mirror_panel(panel.id)
            && att == horizon_core::Attention::Background
        {
            source.background_tasks(&panel.local_id)
        } else {
            0
        };
        PanelAttentionInfo {
            att,
            since_ms,
            cause: source.needs_you_cause(&panel.local_id),
            screen,
            prompt_number,
            menu: source.open_menu(&panel.local_id),
            background_tasks,
        }
    }
}

type SyncAttentionMap = HashMap<PanelId, PanelAttentionInfo>;

/// The values that the last catalog published for each panel, by panel local id, with the time each value changed.
#[derive(Default)]
pub(super) struct PublishedPanelValues {
    briefs: HashMap<String, (AgentBrief, Instant)>,
    prompt_details: HashMap<String, (PromptDetail, Instant)>,
    contexts: HashMap<String, (AgentContextUse, Instant)>,
    pub(super) agent_why: super::agent_why::AgentWhyCache,
}

struct PlannedWorkspace {
    id: WorkspaceId,
    sort_order: u32,
    panels: Vec<(PanelId, u32, Option<PanelId>)>,
}

fn effective_brief_for_publish(
    current: Option<&AgentBrief>,
    attention: horizon_core::Attention,
    last: Option<&(AgentBrief, Instant)>,
    now: Instant,
) -> Option<AgentBrief> {
    let current = current.filter(|brief| !brief.is_empty());
    let release_background_now = attention == horizon_core::Attention::Background
        && current.is_none_or(|brief| brief.now.is_empty())
        && last.is_some_and(|(prev, _)| !prev.now.is_empty());
    match (current, last) {
        (Some(cur), Some((prev, published_at))) => {
            if prev == cur
                || release_background_now
                || now.saturating_duration_since(*published_at) >= BRIEF_REPUBLISH_INTERVAL
            {
                Some(cur.clone())
            } else {
                Some(prev.clone())
            }
        }
        (Some(cur), None) => Some(cur.clone()),
        (None, Some((prev, published_at))) => {
            if !release_background_now
                && !prev.is_empty()
                && now.saturating_duration_since(*published_at) < BRIEF_REPUBLISH_INTERVAL
            {
                Some(prev.clone())
            } else {
                None
            }
        }
        (None, None) => None,
    }
}

/// The context use to publish for a panel. While the agent works, each request changes the size, so a changed
/// value waits for [`BRIEF_REPUBLISH_INTERVAL`] like a brief. After the turn, the value goes out at once: an away
/// device needs the cache time of the last request.
fn effective_context_for_publish(
    current: Option<AgentContextUse>,
    working: bool,
    last: Option<&(AgentContextUse, Instant)>,
    now: Instant,
) -> Option<AgentContextUse> {
    match (current, last) {
        (Some(cur), Some((prev, published_at)))
            if working && *prev != cur && now.saturating_duration_since(*published_at) < BRIEF_REPUBLISH_INTERVAL =>
        {
            Some(*prev)
        }
        (cur, _) => cur,
    }
}

fn set_summary_context(summary: &mut SyncPanelSummary, context: Option<AgentContextUse>) {
    if let Some(context) = context {
        summary.agent_context_tokens = context.context_tokens;
        summary.agent_cache_expires_at_ms = context.cache_expires_at_ms.unwrap_or(0);
    }
}

fn effective_prompt_detail_for_publish(
    prompt_active: bool,
    current: Option<&PromptDetail>,
    cause: Option<BlockedCause>,
    last: Option<&(PromptDetail, Instant)>,
    now: Instant,
) -> Option<PromptDetail> {
    if !prompt_active {
        return None;
    }
    let current = current.filter(|detail| !detail.is_empty()).map(|detail| {
        if cause == Some(BlockedCause::Question) {
            PromptDetail {
                harmless: false,
                ..detail.clone()
            }
        } else {
            detail.clone()
        }
    });
    match (current, last) {
        (Some(cur), Some((prev, published_at))) => {
            if prev == &cur || now.saturating_duration_since(*published_at) >= PROMPT_DETAIL_REPUBLISH_INTERVAL {
                Some(cur)
            } else {
                Some(prev.clone())
            }
        }
        (Some(cur), None) => Some(cur),
        (None, Some((prev, published_at))) => {
            if !prev.is_empty() && now.saturating_duration_since(*published_at) < PROMPT_DETAIL_REPUBLISH_INTERVAL {
                Some(prev.clone())
            } else {
                None
            }
        }
        (None, None) => None,
    }
}

fn agent_matches_actor(local_id: &str, actor: &str) -> bool {
    if !local_id.is_empty() && local_id.len() <= 120 && !local_id.chars().any(char::is_control) {
        actor.strip_prefix("horizon:") == Some(local_id)
    } else {
        browser_actor(local_id) == actor
    }
}

fn ordered_publishable_panels<'a>(
    ws: &Workspace,
    board: &'a Board,
    by_id: &HashMap<PanelId, &'a Panel>,
) -> Vec<&'a Panel> {
    let mut seen = HashSet::with_capacity(ws.panels.len());
    let mut out = Vec::with_capacity(ws.panels.len());
    for pid in &ws.panels {
        if let Some(&panel) = by_id.get(pid)
            && panel.workspace_id == ws.id
            && seen.insert(*pid)
        {
            out.push(panel);
        }
    }
    for panel in board
        .panels
        .iter()
        .filter(|p| p.workspace_id == ws.id && by_id.contains_key(&p.id) && seen.insert(p.id))
    {
        out.push(panel);
    }
    out
}

fn hash_sync_machines(machines: &[SyncMachineSummary], h: &mut DefaultHasher) {
    for mc in machines {
        (
            &mc.name,
            &mc.provider,
            &mc.size,
            &mc.place,
            &mc.price_per_hour,
            &mc.folder,
            &mc.status,
            mc.started_at_ms,
            mc.last_agent_activity_ms,
        )
            .hash(h);
        for sess in &mc.sessions {
            (&sess.session, sess.attention, sess.agent_kind).hash(h);
        }
    }
}

/// Hash the facts of a browser panel that its `BrowserPanelMeta` publishes.
fn hash_browser_panel_meta(panel: &Panel, available_browser_engines: &[i32], h: &mut DefaultHasher) {
    let Some(br) = panel.browser() else {
        return;
    };
    (
        br.display_url(),
        br.title.as_str(),
        br.loading,
        horizon_core::browser::sync_browser_engine_from_backend(br.backend()) as i32,
        available_browser_engines,
        br.remote_host_target(),
        br.remote_host_profile(),
        // An away device compares the published page size with the size that
        // it requested, so a new size is a new catalog.
        br.sync_viewport_size(),
        br.sync_viewport_control() as i32,
        br.sync_handoff().map(|request| (request.token, request.failed)),
    )
        .hash(h);
}

impl HorizonApp {
    /// The session brief (for throttle tracking) and published brief (with
    /// background job count fallback) for panel `local_id`.
    fn brief_for_publish(
        &self,
        local_id: &str,
        info: &PanelAttentionInfo,
        now: Instant,
    ) -> (Option<AgentBrief>, Option<AgentBrief>) {
        let brief = effective_brief_for_publish(
            self.attention.brief(local_id),
            info.att,
            self.sync.published.briefs.get(local_id),
            now,
        );
        let published = published_agent_brief(brief.as_ref(), info.att, info.background_tasks);
        (brief, published)
    }

    /// The context use of the panel `local_id` that the next catalog carries, after the hold of a working agent.
    fn context_for_publish(
        &self,
        local_id: &str,
        attention: horizon_core::Attention,
        now: Instant,
    ) -> Option<AgentContextUse> {
        effective_context_for_publish(
            self.attention.git_facts(local_id).and_then(|facts| facts.context_use),
            attention == horizon_core::Attention::Working,
            self.sync.published.contexts.get(local_id),
            now,
        )
    }

    fn raw_sync_panel_owner_actor<'a>(&'a self, panel: &'a Panel) -> Option<&'a str> {
        match panel.kind {
            PanelKind::Browser => panel.browser().and_then(|br| br.owner.as_deref()),
            PanelKind::Device => self
                .panel_render_caches
                .device_ui_state
                .get(&panel.id)
                .and_then(|state| state.owner.as_deref()),
            _ => None,
        }
    }

    fn resolve_sync_owner_panel<'a>(
        &'a self,
        panel: &Panel,
        publishable_by_id: &HashMap<PanelId, &'a Panel>,
        live_ws_ids: &HashSet<WorkspaceId>,
    ) -> Option<(PanelId, &'a str)> {
        let actor = self.raw_sync_panel_owner_actor(panel)?;
        if actor.is_empty() || live_host::is_external_actor(actor) {
            return None;
        }
        let session_key = live_host::parse_session_panel_actor(actor);
        let owner = publishable_by_id.values().copied().find(|candidate| {
            candidate.id != panel.id
                && candidate.local_id != panel.local_id
                && live_ws_ids.contains(&candidate.workspace_id)
                && validate_sync_id(&candidate.local_id, "panel_summary.owner_panel_id").is_ok()
                && if let Some(panel_key) = session_key {
                    matches!(candidate.kind, PanelKind::Shell | PanelKind::Command)
                        && (candidate.local_id == panel_key
                            || live_host::panel_actor_key(&candidate.local_id) == panel_key)
                } else {
                    candidate.kind.is_agent() && agent_matches_actor(&candidate.local_id, actor)
                }
        })?;
        Some((owner.id, owner.local_id.as_str()))
    }

    fn plan_sync_catalog(
        &self,
        machines: &[SyncMachineSummary],
        desktops: &[SyncDesktopTarget],
        available_browser_engines: &[i32],
        now: Instant,
    ) -> (u64, Vec<PlannedWorkspace>) {
        let b = &self.board;
        let panel_by_id: HashMap<PanelId, &Panel> = b
            .panels
            .iter()
            .filter(|p| !p.transient && p.visible)
            // A mirror sends its viewport immediately. A launch failure must
            // not be overwritten by input to a panel that never became ready.
            .filter(|p| !self.browser_create_host.home_starts.contains_key(&p.id))
            .map(|p| (p.id, p))
            .collect();
        let live_ws_ids: HashSet<WorkspaceId> = b.workspaces.iter().map(|ws| ws.id).collect();

        let mut planned = Vec::with_capacity(b.workspaces.len());
        let mut h = DefaultHasher::new();
        self.template_config.sync.effective_node_id().hash(&mut h);
        self.attention.version().hash(&mut h);
        self.machine_watch.snapshot.version.hash(&mut h);
        hash_sync_machines(machines, &mut h);
        for desktop in desktops {
            (
                &desktop.target_id,
                desktop.reach,
                desktop.last_seen_ms,
                &desktop.panel_id,
            )
                .hash(&mut h);
        }

        for ws in &b.workspaces {
            let ws_panels = ordered_publishable_panels(ws, b, &panel_by_id);
            if ws.transient && ws_panels.is_empty() {
                continue;
            }
            let ws_sort = u32::try_from(planned.len()).unwrap_or(u32::MAX);
            let ws_layout = Config::to_sync_workspace_layout(b.workspace_layout_value(ws.id)) as i32;
            (
                ws_sort,
                ws.id.0,
                &ws.local_id,
                &ws.name,
                &ws.cwd,
                ws.color_idx,
                f32_hash_bits(ws.position[0]),
                f32_hash_bits(ws.position[1]),
                ws_layout,
            )
                .hash(&mut h);

            let mut panel_slots = Vec::with_capacity(ws_panels.len());
            for (idx, p) in ws_panels.into_iter().enumerate() {
                let p_sort = u32::try_from(idx).unwrap_or(u32::MAX);
                let title = p.display_title();
                (
                    p_sort,
                    p.id.0,
                    &p.local_id,
                    p.workspace_id.0,
                    p.kind,
                    title.as_ref(),
                    p.child_exited(),
                    f32_hash_bits(p.layout.position[0]),
                    f32_hash_bits(p.layout.position[1]),
                    f32_hash_bits(p.layout.size[0]),
                    f32_hash_bits(p.layout.size[1]),
                )
                    .hash(&mut h);
                p.launch_cwd.hash(&mut h);
                p.attached_files_version().hash(&mut h);
                (p.is_starting(), p.launched_at_millis).hash(&mut h);
                let info = self.catalog_attention(p);
                info.hash_for_publish(&mut h);
                published_panel_activity_ms(workspace_panel_activity_millis(p, info.since_ms)).hash(&mut h);
                self.local_agent_update_wait(p).hash(&mut h);
                self.effective_panel_model_for_publish(p)
                    .as_ref()
                    .map(|m| (m.model.as_str(), m.effort.as_str()))
                    .hash(&mut h);
                self.context_for_publish(&p.local_id, info.att, now).hash(&mut h);
                hash_browser_panel_meta(p, available_browser_engines, &mut h);
                self.hash_device_panel_meta(p, &mut h);
                let owner = self.resolve_sync_owner_panel(p, &panel_by_id, &live_ws_ids);
                owner.map(|(_, local_id)| local_id).hash(&mut h);
                let (_, published_brief) = self.brief_for_publish(&p.local_id, &info, now);
                published_brief.hash(&mut h);
                let show_question = super::agent_why::panel_allows_plain_question(p, &info);
                self.sync
                    .published
                    .agent_why
                    .fingerprint(&p.local_id, show_question)
                    .hash(&mut h);
                self.sync.model_waits.hash_published(p.id, &mut h);
                message_queue_revision(p).hash(&mut h);
                own_reported_turn(p).hash(&mut h);
                self.catalog_prompt_detail(p, &info, now).hash(&mut h);
                panel_slots.push((p.id, p_sort, owner.map(|(oid, _)| oid)));
            }
            planned.push(PlannedWorkspace {
                id: ws.id,
                sort_order: ws_sort,
                panels: panel_slots,
            });
        }
        (h.finish(), planned)
    }

    fn hash_device_panel_meta(&self, panel: &Panel, h: &mut DefaultHasher) {
        let Some(dev) = panel.device() else {
            return;
        };
        let ui_state = self.panel_render_caches.device_ui_state.get(&panel.id);
        let meta = device_panel_meta(dev, ui_state);
        (
            meta.framebuffer_width,
            meta.framebuffer_height,
            meta.connected,
            meta.desktop_name.as_str(),
            meta.desktop_control,
            meta.view_only,
        )
            .hash(h);
    }

    /// Syncs session status and watcher-demanded source rate for all local
    /// device panels without converting or uploading frames. Returns `true`
    /// when any panel's connection status changed.
    pub(in crate::app) fn sync_undrawn_device_sessions(&mut self) -> bool {
        let mut status_changed = false;
        for state in self.panel_render_caches.device_ui_state.values_mut() {
            status_changed |= state.sync_session_status();
            state.sync_demanded_source_rate();
        }
        status_changed
    }

    /// Publishes an updated sync catalog when a home or publisher is active and
    /// startup is complete, without blocking the UI thread.
    pub(in crate::app) fn publish_sync_catalog_if_changed(&mut self) {
        if self.startup_receiver.is_some() {
            return;
        }
        if let Some(home) = self.sync.home_service.clone() {
            if let Some(cat) = self.next_home_catalog() {
                if let Ok(svc) = home.try_lock() {
                    // A previous deferred catalog must never bring back a removed panel.
                    self.sync.home.pending_catalog = None;
                    svc.set_catalog(cat);
                } else {
                    self.sync.home.pending_catalog = Some(cat);
                }
            }
        } else if self.sync.pub_sub.0.is_some()
            && let (Some(cat), Some(pub_ref)) = (self.next_sync_catalog(), &self.sync.pub_sub.0)
        {
            pub_ref.set_catalog(cat);
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn next_home_catalog(&mut self) -> Option<SyncNodeCatalog> {
        self.next_sync_catalog()
    }

    pub(in crate::app) fn next_sync_catalog(&mut self) -> Option<SyncNodeCatalog> {
        self.next_sync_catalog_at(Instant::now())
    }

    fn collect_planned_workspaces_and_attention(
        &self,
        planned: &[PlannedWorkspace],
    ) -> (
        Vec<SyncWorkspaceSummary>,
        HashMap<WorkspaceId, String>,
        SyncAttentionMap,
    ) {
        let mut workspaces = Vec::with_capacity(planned.len());
        let mut ws_local_ids = HashMap::with_capacity(planned.len());
        let mut att_by_id = HashMap::new();
        for plan in planned {
            if let Some(ws) = self.board.workspace(plan.id) {
                let mut s = SyncWorkspaceSummary::default();
                (s.workspace_id, s.name) = (ws.local_id.clone(), ws.name.clone());
                s.cwd = ws.cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                s.color_idx = u32::try_from(ws.color_idx % WORKSPACE_COLORS.len()).unwrap_or(0);
                (s.position_x, s.position_y) = (ws.position[0], ws.position[1]);
                s.sort_order = plan.sort_order;
                s.layout = Config::to_sync_workspace_layout(self.board.workspace_layout_value(ws.id)) as i32;
                ws_local_ids.insert(ws.id, ws.local_id.clone());
                workspaces.push(s);
            }
            for &(pid, _, _) in &plan.panels {
                if let Some(panel) = self.board.panel(pid) {
                    att_by_id.insert(pid, self.catalog_attention(panel));
                }
            }
        }
        (workspaces, ws_local_ids, att_by_id)
    }

    pub(in crate::app) fn next_sync_catalog_at(&mut self, now: Instant) -> Option<SyncNodeCatalog> {
        self.refresh_agent_why_for_sync(now);
        let available_browser_engines = self.sync.available_browser_engines();
        let machines = self.collect_sync_machines();
        let desktops = self.collect_sync_desktops();
        let (fp, planned) = self.plan_sync_catalog(&machines, &desktops, &available_browser_engines, now);
        if self.sync.cursors.1 == Some(fp) {
            return None;
        }
        self.sync.cursors.1 = Some(fp);

        let (workspaces, ws_local_ids, att_by_id) = self.collect_planned_workspaces_and_attention(&planned);
        let panels = self.collect_sync_panels(planned, &ws_local_ids, &att_by_id, &available_browser_engines, now);

        Some(SyncNodeCatalog {
            workspaces,
            panels,
            machines,
            pending_restart: self.pending_restart_for_sync(),
            desktops,
        })
    }

    fn collect_sync_panels(
        &mut self,
        planned: Vec<PlannedWorkspace>,
        ws_local_ids: &HashMap<WorkspaceId, String>,
        att_by_id: &SyncAttentionMap,
        available_browser_engines: &[i32],
        now: Instant,
    ) -> Vec<SyncPanelRegistration> {
        let panel_idx_map: HashMap<PanelId, usize> = self
            .board
            .panels
            .iter()
            .enumerate()
            .map(|(idx, panel)| (panel.id, idx))
            .collect();
        let owner_local_ids: HashMap<PanelId, String> = planned
            .iter()
            .flat_map(|w| w.panels.iter())
            .filter_map(|&(_, _, owner_pid)| {
                let oid = owner_pid?;
                let local_id = self.board.panel(oid)?.local_id.clone();
                Some((oid, local_id))
            })
            .collect();
        let local_node_id = self.template_config.sync.effective_node_id();
        let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0);
        let mut next_published_owners: HashMap<PanelId, (String, u64)> = HashMap::new();
        let mut next_published_briefs: HashMap<String, (AgentBrief, Instant)> = HashMap::new();
        let mut next_contexts: HashMap<String, (AgentContextUse, Instant)> = HashMap::new();
        let mut next_published_prompt_details: HashMap<String, (PromptDetail, Instant)> = HashMap::new();
        let total_panels: usize = planned.iter().map(|w| w.panels.len()).sum();
        let mut panels = Vec::with_capacity(total_panels);
        let mut queued_text_budget = MAX_NODE_QUEUED_TEXT_BYTES;

        for plan in planned {
            let ws_id = ws_local_ids.get(&plan.id).map_or("default", String::as_str);
            for (pid, sort_order, owner_pid) in plan.panels {
                let Some(&idx) = panel_idx_map.get(&pid) else { continue };
                let att_info = att_by_id.get(&pid).cloned().unwrap_or_default();
                let owner = owner_pid.and_then(|oid| owner_local_ids.get(&oid)).map(|owner_id| {
                    let updated_at_ms = match self.sync.published_owners.get(&pid) {
                        Some((prev_owner, prev_ts)) if prev_owner == owner_id => *prev_ts,
                        _ => now_ms,
                    };
                    next_published_owners.insert(pid, (owner_id.clone(), updated_at_ms));
                    (owner_id.as_str(), updated_at_ms)
                });
                let device_ui = self.panel_render_caches.device_ui_state.get(&pid);
                let local_id = self.board.panels[idx].local_id.clone();
                let model_in_use = self.effective_panel_model_for_publish(&self.board.panels[idx]);
                let prev_context = self.sync.published.contexts.get(&local_id);
                let context = self.context_for_publish(&local_id, att_info.att, now);
                record_throttled_publish(&local_id, context.as_ref(), prev_context, now, &mut next_contexts);
                let prev_brief = self.sync.published.briefs.get(&local_id);
                let (brief, published_brief) = self.brief_for_publish(&local_id, &att_info, now);
                record_throttled_publish(&local_id, brief.as_ref(), prev_brief, now, &mut next_published_briefs);
                let prev_prompt_detail = self.sync.published.prompt_details.get(&local_id);
                let prompt_detail = self.catalog_prompt_detail(&self.board.panels[idx], &att_info, now);
                let agent_update_wait = self.local_agent_update_wait(&self.board.panels[idx]);
                let agent_why = self.published_agent_why(&self.board.panels[idx]);
                let p = &mut self.board.panels[idx];
                record_throttled_publish(
                    &local_id,
                    prompt_detail.as_ref(),
                    prev_prompt_detail,
                    now,
                    &mut next_published_prompt_details,
                );
                let mut reg = build_sync_panel_registration(
                    p,
                    ws_id,
                    sort_order,
                    att_info,
                    SyncPanelMetaInputs {
                        local_node_id: &local_node_id,
                        owner,
                        device_ui,
                        brief: published_brief.as_ref(),
                        prompt_detail: prompt_detail.as_ref(),
                        available_browser_engines,
                        agent_update_wait,
                    },
                );
                if let Some(in_use) = model_in_use {
                    reg.summary.agent_model = in_use.model;
                    reg.summary.agent_effort = in_use.effort;
                }
                set_summary_context(&mut reg.summary, context);
                reg.summary.agent_why = agent_why;
                reg.summary.agent_model_wait = self.sync.model_waits.published(pid);
                reg.summary.message_queue = published_message_queue(p, &mut queued_text_budget);
                reg.summary.agent_turn = ReportedTurn::to_sync(own_reported_turn(p)) as i32;
                panels.push(reg);
            }
        }
        self.sync.published_owners = next_published_owners;
        self.sync.published.briefs = next_published_briefs;
        self.sync.published.contexts = next_contexts;
        self.sync.published.prompt_details = next_published_prompt_details;
        panels
    }

    pub(super) fn effective_panel_model_for_publish(
        &self,
        panel: &Panel,
    ) -> Option<horizon_core::agent_work::AgentModelInUse> {
        let transcript = self
            .attention
            .git_facts(&panel.local_id)
            .and_then(|facts| facts.model_in_use.clone());
        let Some(screen_info) = panel
            .conversation()
            .model_info()
            .or_else(|| panel.conversation().last_known_model_info())
        else {
            return transcript;
        };
        let screen_label = screen_info.display_label();
        let sync_kind = horizon_core::Config::to_sync_panel_kind(panel.kind);
        let Some(catalog) = self.sync.agent_model_catalog(sync_kind) else {
            return transcript;
        };
        let matched = horizon_core::match_current_label(Some(screen_label.as_str()), &catalog);
        let Some(model_id) = matched.model_id else {
            return transcript;
        };
        let effort = matched.effort.or_else(|| {
            transcript
                .as_ref()
                .filter(|t| t.model == model_id && !t.effort.is_empty())
                .map(|t| t.effort.clone())
        });
        Some(horizon_core::agent_work::AgentModelInUse {
            model: model_id,
            effort: effort.unwrap_or_default(),
        })
    }
}

fn record_throttled_publish<T: Clone + PartialEq>(
    local_id: &str,
    current: Option<&T>,
    previous: Option<&(T, Instant)>,
    now: Instant,
    next: &mut HashMap<String, (T, Instant)>,
) {
    if let Some(value) = current {
        let published_at = match previous {
            Some((prev, ts)) if prev == value => *ts,
            _ => now,
        };
        next.insert(local_id.to_owned(), (value.clone(), published_at));
    }
}

#[derive(Clone, Copy)]
struct SyncPanelMetaInputs<'a> {
    local_node_id: &'a str,
    owner: Option<(&'a str, u64)>,
    device_ui: Option<&'a DeviceUiState>,
    brief: Option<&'a AgentBrief>,
    prompt_detail: Option<&'a PromptDetail>,
    available_browser_engines: &'a [i32],
    agent_update_wait: Option<UpdateWait>,
}

fn device_panel_meta(device: &DevicePanelState, ui: Option<&DeviceUiState>) -> SyncDevicePanelMeta {
    let connected = ui.is_some_and(DeviceUiState::sync_connected);
    if device.is_shared_desktop() {
        // Local viewer dimensions belong to that grant only.
        return device.sync_device_meta(None, connected, None);
    }
    device.sync_device_meta(
        ui.and_then(DeviceUiState::sync_framebuffer_size),
        connected,
        ui.and_then(DeviceUiState::sync_desktop_name),
    )
}

fn build_sync_panel_registration(
    p: &mut Panel,
    ws_id: &str,
    sort_order: u32,
    PanelAttentionInfo {
        att,
        since_ms,
        cause,
        screen,
        prompt_number,
        menu,
        background_tasks: _,
    }: PanelAttentionInfo,
    inputs: SyncPanelMetaInputs<'_>,
) -> SyncPanelRegistration {
    let title = p.display_title().into_owned();
    let exited = p.child_exited();
    let att_ms = u64::try_from(since_ms.max(0)).unwrap_or(0);
    let layout = p.layout;
    let mut reg = if let Some(br) = p.browser_mut() {
        let meta = br.sync_browser_meta_with_available(inputs.available_browser_engines);
        let handle = br.sync_handle();
        SyncPanelRegistration::new_browser(&p.local_id, ws_id, &title, meta, handle)
    } else if let Some(dev) = p.device() {
        let meta = device_panel_meta(dev, inputs.device_ui);
        if dev.is_shared_desktop() {
            let handle = inputs.device_ui.and_then(DeviceUiState::direct_desktop_handle);
            SyncPanelRegistration::new_direct_desktop(&p.local_id, ws_id, &title, meta, handle)
        } else {
            SyncPanelRegistration::new_device(&p.local_id, ws_id, &title, meta, dev.sync_handle())
        }
    } else {
        let kind = Config::to_sync_panel_kind(p.kind);
        let th = p.terminal().map(horizon_core::Terminal::sync_handle);
        let mut reg = SyncPanelRegistration::new(&p.local_id, ws_id, &title, kind, th);
        reg.conversation_assets = PanelConversationAssetSource::from_panel_for_node(p, inputs.local_node_id);
        if let Some(term) = p.terminal() {
            if p.kind != PanelKind::Ssh && p.remote_workspace().is_none() && p.machine().is_none() && !exited {
                reg.file_working_dir = Some(p.launch_cwd.clone().unwrap_or_else(|| std::path::PathBuf::from(".")));
            }
            reg.summary.rows = u32::from(term.rows());
            reg.summary.cols = u32::from(term.cols());
            reg.summary.scrollback_limit = u32::try_from(term.scrollback_limit()).unwrap_or(u32::MAX);
            reg.summary.history_lines = term.history_size() as u64;
        }
        reg
    };
    if let Some((owner_id, updated_at_ms)) = inputs.owner {
        owner_id.clone_into(&mut reg.summary.owner_panel_id);
        reg.summary.owner_updated_at_ms = updated_at_ms;
    }
    if let Some(brief) = inputs.brief {
        brief.goal.clone_into(&mut reg.summary.brief_goal);
        brief.now.clone_into(&mut reg.summary.brief_now);
        brief.result.clone_into(&mut reg.summary.brief_result);
    }
    reg.summary.attention = Config::to_sync_attention(exited, att) as i32;
    reg.summary.attention_updated_at_ms = att_ms;
    reg.summary.last_activity_at_ms = published_panel_activity_ms(workspace_panel_activity_millis(p, since_ms));
    reg.summary.agent_update_wait = inputs
        .agent_update_wait
        .map_or(SyncAgentUpdateWait::None, UpdateWait::to_sync) as i32;
    if !exited && att == horizon_core::Attention::NeedsYou && p.terminal().is_some() {
        if let Some(number) = prompt_number {
            reg.active_prompt = Some(Config::sync_active_prompt_for_attention(
                p.kind,
                &p.local_id,
                att_ms,
                number,
                cause,
            ));
            reg.prompt_menu = menu;
        } else if let Some(approval) = screen {
            reg.active_prompt = Some(approval.prompt());
            reg.title_permission = Some(approval);
        }
        if let Some(detail) = inputs.prompt_detail {
            detail.detail.clone_into(&mut reg.summary.prompt_detail);
            detail.tool.clone_into(&mut reg.summary.prompt_tool);
            reg.summary.prompt_harmless = detail.harmless;
        }
    }
    reg.summary.sort_order = sort_order;
    (reg.summary.position_x, reg.summary.position_y) = (layout.position[0], layout.position[1]);
    (reg.summary.width, reg.summary.height) = (layout.size[0], layout.size[1]);
    reg
}

impl super::SyncController {
    /// Forces the next sync tick to republish the node catalog (for example
    /// after an async panel start or restart swaps in a new `Terminal` handle).
    pub(in crate::app) fn invalidate_catalog(&mut self) {
        self.cursors.1 = None;
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{PanelKind, PanelOptions};

    use super::*;
    use crate::app::test_support::test_app;

    #[test]
    fn catalog_conversation_assets_scope_own_upload_and_republish_on_node_id_change() {
        let (_tmp, mut app) = test_app();
        app.template_config.sync.node_id = "tide-home-a".into();
        let ws = app.board.create_workspace("Work");
        let pid = app
            .board
            .create_panel(
                PanelOptions {
                    name: Some("Agent".into()),
                    kind: PanelKind::Claude,
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create panel");
        let panel_local_id = app.board.panel(pid).expect("panel").local_id.clone();

        let cat1 = app.next_sync_catalog().expect("initial catalog");
        let reg1 = cat1.panels.iter().find(|p| p.summary.name == "Agent").expect("agent");
        let scope1 = reg1
            .conversation_assets
            .panel_upload
            .as_ref()
            .expect("panel upload scope populated");
        assert_eq!(scope1.node_id(), "tide-home-a");
        assert_eq!(scope1.panel_id(), panel_local_id);

        app.template_config.sync.node_id = "tide-home-b".into();
        let cat2 = app
            .next_sync_catalog()
            .expect("republish catalog when local node_id changes");
        let reg2 = cat2.panels.iter().find(|p| p.summary.name == "Agent").expect("agent");
        let scope2 = reg2
            .conversation_assets
            .panel_upload
            .as_ref()
            .expect("updated panel upload scope");
        assert_eq!(scope2.node_id(), "tide-home-b");
        assert_eq!(scope2.panel_id(), panel_local_id);
    }

    fn context(tokens: u64) -> AgentContextUse {
        AgentContextUse {
            context_tokens: tokens,
            cache_expires_at_ms: Some(1_796_904_300_000),
        }
    }

    #[test]
    fn a_changed_context_waits_while_the_agent_works_and_goes_out_at_once_after_the_turn() {
        let t0 = Instant::now();
        let published = (context(200_000), t0);
        let soon = t0 + Duration::from_millis(900);
        let later = t0 + BRIEF_REPUBLISH_INTERVAL;

        assert_eq!(
            effective_context_for_publish(Some(context(1)), true, None, t0),
            Some(context(1))
        );
        assert_eq!(
            effective_context_for_publish(Some(context(204_000)), true, Some(&published), soon),
            Some(context(200_000)),
            "a new request of a working agent waits for the interval"
        );
        assert_eq!(
            effective_context_for_publish(Some(context(204_000)), true, Some(&published), later),
            Some(context(204_000))
        );
        assert_eq!(
            effective_context_for_publish(Some(context(204_000)), false, Some(&published), soon),
            Some(context(204_000)),
            "the last request of a turn goes out at once"
        );
        assert_eq!(effective_context_for_publish(None, true, Some(&published), soon), None);
    }
}
