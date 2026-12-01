use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::agent_work::{WorkStore, valid_observed_session_id};
use crate::config::Config;
use crate::folder_id::same_folder;
use crate::panel::{PanelKind, PanelResume};

use super::{
    AgentSessionBinding, AgentSessionBootstrapCatalog, AgentSessionKey, PanelState, RuntimeState, agent_sessions,
    normalize_cwd, saved_session_deletion_pending,
};

struct ProposedWorkStoreRepair {
    panel_index: usize,
    kind: PanelKind,
    target_session_id: String,
    updated_at: i64,
}

/// Result of repairing drifted persisted bindings from `WorkStore` before
/// loading [`AgentSessionBootstrapCatalog`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkStoreRepairOutcome {
    pub changed: bool,
    skip_assign_last: HashSet<String>,
}

impl RuntimeState {
    #[must_use]
    pub fn needs_agent_binding_bootstrap(&self) -> bool {
        self.workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .any(panel_needs_agent_binding_bootstrap)
    }

    #[must_use]
    pub fn needs_agent_binding_bootstrap_for(&self, kind: PanelKind) -> bool {
        self.workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .any(|panel| panel.kind == kind && panel_needs_agent_binding_bootstrap(panel))
    }

    /// Repairs exact bindings that reference parent-controlled threads,
    /// enforces provider-scoped binding uniqueness, then assigns catalog
    /// sessions to legacy `resume: last` panels that were persisted without a
    /// session binding.
    ///
    /// `busy_session_ids` lists sessions currently open in a running agent
    /// process (see [`super::live_claude_session_ids`]); those are never
    /// retained or assigned so a restored panel cannot attach to a
    /// conversation that is already open elsewhere.
    pub fn bootstrap_missing_agent_bindings(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        busy_session_ids: &HashSet<String>,
    ) -> bool {
        self.bootstrap_missing_agent_bindings_with_work_store(catalog, busy_session_ids, None)
    }

    /// Repairs drifted persisted bindings from `work_store` before the caller
    /// loads [`AgentSessionBootstrapCatalog`], so any repaired exact-validation
    /// session IDs (such as `Codex`) are included when the catalog validates
    /// exact bindings and computes `unavailable_exact_session_ids`.
    pub fn repair_drifted_bindings_from_work_store(
        &mut self,
        work_store: &WorkStore,
        busy_session_ids: &HashSet<String>,
    ) -> WorkStoreRepairOutcome {
        self.ensure_local_ids();
        let mut skip_assign_last = HashSet::new();
        let changed =
            self.repair_drifted_work_store_bindings(work_store, None, busy_session_ids, &mut skip_assign_last);
        WorkStoreRepairOutcome {
            changed,
            skip_assign_last,
        }
    }

    /// Completes agent binding bootstrap after
    /// [`Self::repair_drifted_bindings_from_work_store`] and
    /// [`super::AgentSessionCatalog::load_for_runtime_state`] have run.
    pub fn finish_agent_binding_bootstrap(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        busy_session_ids: &HashSet<String>,
        prior_repair: &WorkStoreRepairOutcome,
    ) -> bool {
        self.ensure_local_ids();
        self.finish_agent_binding_bootstrap_inner(catalog, busy_session_ids, &prior_repair.skip_assign_last)
    }

    /// Like [`Self::bootstrap_missing_agent_bindings`], additionally repairing
    /// persisted bindings that drifted behind their panel's `WorkStore` ledger.
    ///
    /// When a pre-loaded `catalog` is passed directly, exact-validation kinds
    /// (`Codex`) only accept a `WorkStore` target that `catalog` has already
    /// resolved (`Verified`, `Rebind`, or `Stale`). Two-phase startup callers
    /// should run [`Self::repair_drifted_bindings_from_work_store`] before
    /// loading the catalog so repaired IDs undergo full exact validation.
    pub fn bootstrap_missing_agent_bindings_with_work_store(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        busy_session_ids: &HashSet<String>,
        work_store: Option<&WorkStore>,
    ) -> bool {
        self.ensure_local_ids();

        let mut skip_assign_last = HashSet::new();
        let mut changed = work_store.is_some_and(|store| {
            self.repair_drifted_work_store_bindings(store, Some(catalog), busy_session_ids, &mut skip_assign_last)
        });
        changed |= self.finish_agent_binding_bootstrap_inner(catalog, busy_session_ids, &skip_assign_last);
        changed
    }

    fn finish_agent_binding_bootstrap_inner(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        busy_session_ids: &HashSet<String>,
        skip_assign_last: &HashSet<String>,
    ) -> bool {
        let mut exact_session_keys: HashSet<_> = busy_session_ids
            .iter()
            .map(|session_id| AgentSessionKey::new(PanelKind::Claude, session_id))
            .collect();
        let mut changed = self.validate_verified_bindings(catalog, &mut exact_session_keys);
        changed |= self.repair_parent_controlled_exact_bindings(catalog, &mut exact_session_keys);

        let mut used_session_keys: HashSet<_> = busy_session_ids
            .iter()
            .map(|session_id| AgentSessionKey::new(PanelKind::Claude, session_id))
            .collect();
        changed |= self.normalize_agent_bindings_with_used(&mut used_session_keys, Some(catalog));
        changed |= self.assign_last_bindings(catalog, &mut used_session_keys, skip_assign_last);
        changed
    }

    /// Materialize configured exact resumes and enforce provider-scoped
    /// uniqueness without consulting external provider catalogs.
    ///
    /// Callers handling a catalog failure must first neutralize any exact IDs
    /// that could not be validated.
    pub fn normalize_agent_bindings(&mut self, busy_session_ids: &HashSet<String>) -> bool {
        self.ensure_local_ids();
        let mut used_session_keys = busy_session_ids
            .iter()
            .map(|session_id| AgentSessionKey::new(PanelKind::Claude, session_id))
            .collect();
        self.normalize_agent_bindings_with_used(&mut used_session_keys, None)
    }

    fn collect_work_store_repairs(
        &self,
        store: &WorkStore,
        catalog: Option<&AgentSessionBootstrapCatalog>,
    ) -> (Vec<ProposedWorkStoreRepair>, HashSet<usize>) {
        let mut repairs = Vec::new();
        let mut repaired_indices = HashSet::new();

        for (index, panel) in self
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .enumerate()
        {
            if !panel.kind.supports_session_binding()
                || panel.local_id.is_empty()
                || panel.remote_workspace.is_some()
                || (panel.stored_session_id().is_none() && matches!(panel.resume, PanelResume::Fresh))
            {
                continue;
            }
            let Some(record) = store.read_report(&panel.local_id).ok().flatten() else {
                continue;
            };
            if record.kind != panel.kind
                || !record.ledger.heard_an_event()
                || !valid_observed_session_id(panel.kind, &record.ledger.session_id)
                || saved_session_deletion_pending(panel.kind, &record.ledger.session_id)
            {
                continue;
            }
            if let Some(catalog) = catalog
                && panel.kind.requires_exact_session_validation()
                && matches!(
                    catalog.exact_resolution(panel.kind, &record.ledger.session_id),
                    agent_sessions::ExactSessionResolution::Unavailable
                )
            {
                continue;
            }
            if let Some(cwd) = panel.cwd.as_deref().filter(|cwd| !cwd.is_empty())
                && !same_folder(&record.cwd, &Config::expand_tilde(cwd))
            {
                continue;
            }
            let binding_ts = panel.session_binding.as_ref().and_then(|binding| binding.updated_at);
            if binding_ts.is_some_and(|ts| record.ledger.updated_at_millis < ts) {
                continue;
            }
            if panel.stored_session_id() == Some(record.ledger.session_id.as_str()) {
                continue;
            }
            repaired_indices.insert(index);
            repairs.push(ProposedWorkStoreRepair {
                panel_index: index,
                kind: panel.kind,
                target_session_id: record.ledger.session_id,
                updated_at: record.ledger.updated_at_millis,
            });
        }

        (repairs, repaired_indices)
    }

    fn repair_drifted_work_store_bindings(
        &mut self,
        store: &WorkStore,
        catalog: Option<&AgentSessionBootstrapCatalog>,
        busy_session_ids: &HashSet<String>,
        skip_assign_last: &mut HashSet<String>,
    ) -> bool {
        let (repairs, repaired_indices) = self.collect_work_store_repairs(store, catalog);
        if repairs.is_empty() {
            return false;
        }

        let mut reserved_keys: HashSet<AgentSessionKey> = busy_session_ids
            .iter()
            .map(|session_id| AgentSessionKey::new(PanelKind::Claude, session_id))
            .collect();
        for (index, panel) in self
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .enumerate()
        {
            if !repaired_indices.contains(&index)
                && panel.kind.supports_session_binding()
                && let Some(session_id) = panel.stored_session_id()
            {
                reserved_keys.insert(AgentSessionKey::new(panel.kind, session_id));
            }
        }

        let mut flat_panels: Vec<&mut PanelState> = self
            .workspaces
            .iter_mut()
            .flat_map(|workspace| &mut workspace.panels)
            .collect();
        let mut changed = false;
        for repair in repairs {
            let panel = &mut *flat_panels[repair.panel_index];
            let target_key = AgentSessionKey::new(repair.kind, &repair.target_session_id);
            if reserved_keys.insert(target_key) {
                panel.session_binding = Some(AgentSessionBinding::new(
                    panel.kind,
                    repair.target_session_id.clone(),
                    panel.cwd.clone(),
                    None,
                    Some(repair.updated_at),
                ));
                if matches!(panel.resume, PanelResume::Session { .. }) {
                    panel.resume = PanelResume::Session {
                        session_id: repair.target_session_id,
                    };
                }
                changed = true;
            } else if panel.kind == PanelKind::Claude {
                let fresh_id = loop {
                    let candidate = Uuid::new_v4().to_string();
                    if reserved_keys.insert(AgentSessionKey::new(PanelKind::Claude, &candidate)) {
                        break candidate;
                    }
                };
                panel.session_binding = Some(AgentSessionBinding::new(
                    PanelKind::Claude,
                    fresh_id,
                    panel.cwd.clone(),
                    None,
                    Some(repair.updated_at),
                ));
                if matches!(panel.resume, PanelResume::Session { .. }) {
                    panel.resume = PanelResume::Fresh;
                }
                changed = true;
            } else {
                changed |= neutralize_session_binding(panel);
                skip_assign_last.insert(panel.local_id.clone());
            }
        }
        changed
    }

    fn validate_verified_bindings(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        used_session_keys: &mut HashSet<AgentSessionKey>,
    ) -> bool {
        let mut changed = false;
        for panel in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.panels) {
            if !panel.kind.requires_exact_session_validation() {
                continue;
            }
            let Some(session_id) = panel.stored_session_id().map(str::to_owned) else {
                continue;
            };
            if !matches!(
                catalog.exact_resolution(panel.kind, &session_id),
                agent_sessions::ExactSessionResolution::Verified
            ) {
                continue;
            }
            if used_session_keys.insert(AgentSessionKey::new(panel.kind, &session_id)) {
                changed |= panel.ensure_session_binding(&session_id);
            } else {
                tracing::warn!(session_id, "discarding a duplicate exact session binding");
                changed |= neutralize_session_binding(panel);
            }
        }
        changed
    }

    fn repair_parent_controlled_exact_bindings(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        used_session_keys: &mut HashSet<AgentSessionKey>,
    ) -> bool {
        let mut changed = false;
        for panel in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.panels) {
            if !panel.kind.requires_exact_session_validation() {
                continue;
            }
            let Some(session_id) = panel.stored_session_id().map(str::to_owned) else {
                continue;
            };
            match catalog.exact_resolution(panel.kind, &session_id) {
                agent_sessions::ExactSessionResolution::Rebind(canonical_binding)
                    if used_session_keys.insert(AgentSessionKey::new(panel.kind, &canonical_binding.session_id)) =>
                {
                    changed |= panel.replace_session_binding(canonical_binding);
                }
                agent_sessions::ExactSessionResolution::Rebind(canonical_binding) => {
                    tracing::warn!(
                        child_session_id = session_id,
                        canonical_session_id = canonical_binding.session_id,
                        "discarding a parent-controlled binding because its root is already in use"
                    );
                    changed |= neutralize_session_binding(panel);
                }
                agent_sessions::ExactSessionResolution::Stale => {
                    tracing::info!(session_id, "discarding a stale exact session binding");
                    changed |= neutralize_session_binding(panel);
                }
                // Leave unverified ids intact. The caller must block startup
                // until the operator retries validation or explicitly chooses
                // the scoped safe-open recovery path.
                agent_sessions::ExactSessionResolution::Verified
                | agent_sessions::ExactSessionResolution::Unavailable => {}
            }
        }
        changed
    }

    fn normalize_agent_bindings_with_used(
        &mut self,
        used_session_keys: &mut HashSet<AgentSessionKey>,
        catalog: Option<&AgentSessionBootstrapCatalog>,
    ) -> bool {
        let mut changed = false;
        for panel in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.panels) {
            if !panel.kind.supports_session_binding() {
                continue;
            }
            if catalog.is_some_and(|catalog| {
                panel.kind.requires_exact_session_validation()
                    && panel.stored_session_id().is_some_and(|session_id| {
                        matches!(
                            catalog.exact_resolution(panel.kind, session_id),
                            agent_sessions::ExactSessionResolution::Unavailable
                                | agent_sessions::ExactSessionResolution::Stale
                        )
                    })
            }) {
                continue;
            }
            if panel.session_binding.is_none()
                && let PanelResume::Session { session_id } = &panel.resume
            {
                panel.session_binding = Some(AgentSessionBinding::new(
                    panel.kind,
                    session_id.clone(),
                    panel.cwd.clone(),
                    Some(panel.name.clone()),
                    None,
                ));
                changed = true;
            }
            let Some(session_key) = panel
                .session_binding
                .as_ref()
                .map(|binding| AgentSessionKey::new(panel.kind, &binding.session_id))
            else {
                continue;
            };
            if used_session_keys.insert(session_key) {
                continue;
            }
            tracing::warn!(
                provider = panel.kind.display_name(),
                session_id = panel.stored_session_id(),
                "discarding a duplicate session binding"
            );
            changed |= neutralize_session_binding(panel);
        }
        changed
    }

    fn assign_last_bindings(
        &mut self,
        catalog: &AgentSessionBootstrapCatalog,
        used_session_keys: &mut HashSet<AgentSessionKey>,
        skip_local_ids: &HashSet<String>,
    ) -> bool {
        let mut pending_by_group: HashMap<(PanelKind, String), Vec<&mut PanelState>> = HashMap::new();
        for panel in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.panels) {
            if panel.kind.supports_session_binding()
                && panel.session_binding.is_none()
                && matches!(panel.resume, PanelResume::Last)
                && !skip_local_ids.contains(&panel.local_id)
            {
                let cwd = normalize_cwd(panel.cwd.as_deref()).unwrap_or_default();
                pending_by_group.entry((panel.kind, cwd)).or_default().push(panel);
            }
        }

        let mut pending_groups: Vec<_> = pending_by_group.into_iter().collect();
        pending_groups.sort_by(|((left_kind, left_cwd), _), ((right_kind, right_cwd), _)| {
            left_cwd
                .is_empty()
                .cmp(&right_cwd.is_empty())
                .then_with(|| left_kind.display_name().cmp(right_kind.display_name()))
                .then_with(|| left_cwd.cmp(right_cwd))
        });

        let mut changed = false;
        for ((kind, cwd), panels) in pending_groups {
            let mut candidates = catalog.recent_for(kind, empty_to_none(&cwd));
            candidates
                .retain(|candidate| !used_session_keys.contains(&AgentSessionKey::new(kind, &candidate.session_id)));
            for (panel, candidate) in panels.into_iter().zip(candidates) {
                used_session_keys.insert(AgentSessionKey::new(kind, &candidate.session_id));
                panel.session_binding = Some(candidate.into_binding());
                changed = true;
            }
        }
        changed
    }

    /// Remove only exact resumes that could not be validated.
    ///
    /// This is the explicit recovery path offered after startup validation
    /// fails. Explicit session requests become fresh launches; `resume: last`
    /// remains configured but loses the unsafe captured binding.
    pub fn neutralize_unverified_session_bindings(&mut self, unavailable_session_ids: &HashSet<String>) -> bool {
        let mut changed = false;
        for panel in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.panels) {
            if !panel.kind.requires_exact_session_validation()
                || !panel
                    .stored_session_id()
                    .is_some_and(|session_id| unavailable_session_ids.contains(session_id))
            {
                continue;
            }
            changed |= neutralize_session_binding(panel);
        }
        changed
    }

    /// All persisted exact ids whose provider requires validation before
    /// launch. This is the conservative recovery scope when validation stops
    /// before it can report per-id results.
    #[must_use]
    pub fn exact_session_ids_requiring_validation(&self) -> HashSet<String> {
        self.workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .filter(|panel| panel.kind.requires_exact_session_validation())
            .filter_map(PanelState::stored_session_id)
            .map(str::to_owned)
            .collect()
    }
}

fn neutralize_session_binding(panel: &mut PanelState) -> bool {
    let mut changed = panel.session_binding.take().is_some();
    if matches!(panel.resume, PanelResume::Session { .. }) {
        panel.resume = PanelResume::Fresh;
        changed = true;
    }
    changed
}

fn panel_needs_agent_binding_bootstrap(panel: &PanelState) -> bool {
    panel.kind.supports_session_binding()
        && (panel.stored_session_id().is_some()
            || (panel.session_binding.is_none() && matches!(panel.resume, PanelResume::Last)))
}

fn empty_to_none(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use uuid::Uuid;

    use super::super::{
        AgentSessionBinding, AgentSessionBootstrapCatalog, AgentSessionRecord, PanelState, RuntimeState,
        WorkspaceState, normalize_cwd,
    };
    use crate::agent_work::{HookInput, WorkStore};
    use crate::panel::{PanelKind, PanelResume};

    fn apply_clear(store: &WorkStore, panel: &str, owner: &str, repo: &std::path::Path, target_sid: &str, at: i64) {
        let transcript = repo.join("t.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        store
            .register_owner(panel, PanelKind::Claude, owner, Some("s-old"), repo)
            .expect("register");
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": target_sid,
            "hook_event_name": "SessionStart",
            "source": "clear",
            "cwd": repo,
            "transcript_path": transcript,
        }))
        .expect("hook input");
        store
            .apply_hook(panel, PanelKind::Claude, owner, &input, at)
            .expect("apply clear");
    }

    fn claude_panel(
        local_id: &str,
        cwd: Option<String>,
        resume: PanelResume,
        sid: Option<&str>,
        at: Option<i64>,
    ) -> PanelState {
        PanelState {
            local_id: local_id.into(),
            kind: PanelKind::Claude,
            cwd: cwd.clone(),
            resume,
            session_binding: sid.map(|id| AgentSessionBinding::new(PanelKind::Claude, id.into(), cwd, None, at)),
            ..PanelState::default()
        }
    }

    #[test]
    fn work_store_repairs_drifted_persisted_binding_and_preserves_newer_live_binding() {
        let temp = tempfile::tempdir().expect("fixture");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let store = WorkStore::new(temp.path());
        apply_clear(&store, "panel-drifted", "owner-1", &repo, "s-new", 200);
        apply_clear(&store, "panel-newer", "owner-2", &repo, "s-older-ledger", 100);

        let cwd = Some(repo.display().to_string());
        let mut state = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws".into(),
                cwd: cwd.clone(),
                panels: vec![
                    claude_panel(
                        "panel-drifted",
                        cwd.clone(),
                        PanelResume::Session {
                            session_id: "s-old".into(),
                        },
                        Some("s-old"),
                        Some(100),
                    ),
                    claude_panel(
                        "panel-newer",
                        cwd,
                        PanelResume::Session {
                            session_id: "s-pid-newer".into(),
                        },
                        Some("s-pid-newer"),
                        Some(500),
                    ),
                ],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };

        let catalog = AgentSessionBootstrapCatalog::from_records_for_test(Vec::new());
        assert!(state.bootstrap_missing_agent_bindings_with_work_store(&catalog, &HashSet::new(), Some(&store)));

        let panels = &state.workspaces[0].panels;
        assert_eq!(panels[0].stored_session_id(), Some("s-new"));
        assert_eq!(
            panels[0].resume,
            PanelResume::Session {
                session_id: "s-new".into()
            }
        );
        assert_eq!(panels[1].stored_session_id(), Some("s-pid-newer"));
        assert_eq!(
            panels[1].resume,
            PanelResume::Session {
                session_id: "s-pid-newer".into()
            }
        );
    }

    #[test]
    fn drifted_panel_never_clobbers_other_panel_or_falls_back_to_stale_or_busy_session() {
        let temp = tempfile::tempdir().expect("fixture");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let store = WorkStore::new(temp.path());
        apply_clear(&store, "panel-a", "owner-a", &repo, "s-a-moved", 300);
        apply_clear(&store, "panel-conflict", "owner-c", &repo, "s-busy", 300);

        let cwd = Some(repo.display().to_string());
        let mut state = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws".into(),
                cwd: cwd.clone(),
                panels: vec![
                    claude_panel("panel-a", cwd.clone(), PanelResume::Last, Some("s-shared"), Some(100)),
                    claude_panel(
                        "panel-b",
                        cwd.clone(),
                        PanelResume::Session {
                            session_id: "s-shared".into(),
                        },
                        Some("s-shared"),
                        Some(200),
                    ),
                    claude_panel(
                        "panel-conflict",
                        cwd.clone(),
                        PanelResume::Last,
                        Some("s-old"),
                        Some(100),
                    ),
                ],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };

        let catalog = AgentSessionBootstrapCatalog::from_records_for_test(vec![AgentSessionRecord {
            kind: PanelKind::Claude,
            session_id: "s-old".into(),
            cwd: normalize_cwd(cwd.as_deref()),
            label: None,
            updated_at: 250,
            interactive: true,
        }]);
        let busy = HashSet::from(["s-busy".to_string()]);
        assert!(state.bootstrap_missing_agent_bindings_with_work_store(&catalog, &busy, Some(&store)));

        let panels = &state.workspaces[0].panels;
        assert_eq!(panels[0].stored_session_id(), Some("s-a-moved"));
        assert_eq!(panels[1].stored_session_id(), Some("s-shared"));
        assert_eq!(
            panels[1].resume,
            PanelResume::Session {
                session_id: "s-shared".into()
            }
        );
        let conflict_sid = panels[2].stored_session_id().expect("fresh replacement binding");
        assert_ne!(conflict_sid, "s-old");
        assert_ne!(conflict_sid, "s-busy");
        assert_ne!(conflict_sid, "s-shared");
        assert!(Uuid::parse_str(conflict_sid).is_ok());
    }

    fn apply_codex_clear(store: &WorkStore, panel: &str, owner: &str, repo: &std::path::Path, sid: &str, at: i64) {
        let transcript = repo.join("codex.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        store
            .register_owner(panel, PanelKind::Codex, owner, Some("c1"), repo)
            .expect("register codex");
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": sid,
            "hook_event_name": "SessionStart",
            "source": "clear",
            "cwd": repo,
            "transcript_path": transcript,
        }))
        .expect("hook input");
        store
            .apply_hook(panel, PanelKind::Codex, owner, &input, at)
            .expect("apply codex clear");
    }

    fn seed_codex_threads_db(sqlite_path: &std::path::Path, repo: &std::path::Path) {
        let conn = rusqlite::Connection::open(sqlite_path).expect("open sqlite");
        conn.execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                rollout_path TEXT NOT NULL,
                source TEXT NOT NULL,
                title TEXT NOT NULL,
                cwd TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                archived INTEGER NOT NULL
            );",
        )
        .expect("create threads table");
        let rollout = repo.join("rollout.jsonl").display().to_string();
        let cwd = repo.display().to_string();
        for (id, source, at) in [
            ("c1", "cli", 100_i64),
            ("c-other", "cli", 110_i64),
            ("c-root", "cli", 150_i64),
            (
                "c2",
                r#"{"subagent":{"thread_spawn":{"parent_thread_id":"c-root"}}}"#,
                200_i64,
            ),
            (
                "c-bad",
                r#"{"subagent":{"thread_spawn":{"parent_thread_id":"c-missing-root"}}}"#,
                210_i64,
            ),
        ] {
            conn.execute(
                "INSERT INTO threads (id, rollout_path, source, title, cwd, updated_at, archived)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
                rusqlite::params![id, rollout, source, id, cwd, at],
            )
            .expect("insert thread");
        }
    }

    #[test]
    fn codex_work_store_repair_runs_through_exact_validation_and_guards_preloaded_catalogs() {
        let temp = tempfile::tempdir().expect("fixture");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let sqlite_path = temp.path().join("state_5.sqlite");
        seed_codex_threads_db(&sqlite_path, &repo);

        let store = WorkStore::new(temp.path());
        apply_codex_clear(&store, "codex-rebind", "owner-1", &repo, "c2", 300);
        apply_codex_clear(&store, "codex-unavail", "owner-2", &repo, "c-bad", 310);

        let cwd = Some(repo.display().to_string());
        let codex_panel = |local_id: &str, sid: &str| PanelState {
            local_id: local_id.into(),
            kind: PanelKind::Codex,
            cwd: cwd.clone(),
            resume: PanelResume::Session { session_id: sid.into() },
            session_binding: Some(AgentSessionBinding::new(
                PanelKind::Codex,
                sid.into(),
                cwd.clone(),
                None,
                Some(100),
            )),
            ..PanelState::default()
        };
        let initial_state = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws".into(),
                cwd: cwd.clone(),
                panels: vec![
                    codex_panel("codex-rebind", "c1"),
                    codex_panel("codex-unavail", "c-other"),
                ],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };

        // Direct caller with a pre-loaded catalog (validated before WorkStore repair) refuses unvalidated c2 / c-bad.
        let mut direct_state = initial_state.clone();
        let preloaded = AgentSessionBootstrapCatalog::from_codex_sqlite_for_test(&sqlite_path, &direct_state);
        let _ =
            direct_state.bootstrap_missing_agent_bindings_with_work_store(&preloaded, &HashSet::new(), Some(&store));
        assert_eq!(direct_state.workspaces[0].panels[0].stored_session_id(), Some("c1"));
        assert_eq!(
            direct_state.workspaces[0].panels[1].stored_session_id(),
            Some("c-other")
        );

        // Two-phase startup repairs before loading the catalog so c2 rebinds to c-root and c-bad reports Unavailable.
        let mut startup_state = initial_state;
        let repair = startup_state.repair_drifted_bindings_from_work_store(&store, &HashSet::new());
        assert!(repair.changed);
        assert_eq!(
            startup_state.exact_session_ids_requiring_validation(),
            HashSet::from(["c2".to_string(), "c-bad".to_string()])
        );
        let validated = AgentSessionBootstrapCatalog::from_codex_sqlite_for_test(&sqlite_path, &startup_state);
        assert_eq!(
            validated.unavailable_exact_session_ids(),
            &HashSet::from(["c-bad".to_string()])
        );
        assert!(startup_state.finish_agent_binding_bootstrap(&validated, &HashSet::new(), &repair));
        assert_eq!(
            startup_state.workspaces[0].panels[0].stored_session_id(),
            Some("c-root")
        );
        assert_eq!(
            startup_state.workspaces[0].panels[0].resume,
            PanelResume::Session {
                session_id: "c-root".into()
            }
        );
        assert_eq!(startup_state.workspaces[0].panels[1].stored_session_id(), Some("c-bad"));
    }
}
