//! Joins listed pull requests to the open, catalog-visible agent panel that linked them first.

use std::collections::{HashMap, HashSet};

use horizon_sync_protocol::{PanelKind, PullRequestRow, is_agent_panel_kind, validate_sync_id};

use crate::agent_work::SessionLinkedPullRequests;
use crate::sync::SyncNodeCatalog;
use crate::sync::catalog::published_panels;

/// Attaches the oldest matching agent panel ID from `links` to each row, considering only
/// agent panels that the catalog publishes to away devices.
pub(crate) fn attach_panel_ids_for_catalog(
    rows: &mut [PullRequestRow],
    links: &HashMap<String, SessionLinkedPullRequests>,
    catalog: &SyncNodeCatalog,
    direct: bool,
) {
    if rows.is_empty() || links.is_empty() {
        return;
    }
    let visible_agents: HashSet<&str> = published_panels(catalog, direct)
        .into_iter()
        .filter(|p| PanelKind::try_from(p.summary.kind).is_ok_and(is_agent_panel_kind))
        .map(|p| p.summary.panel_id.as_str())
        .collect();
    attach_panel_ids(rows, links, &visible_agents);
}

/// Sets `panel_id` on each row whose `(repository, number)` matches a linked pull request of a visible agent panel.
///
/// Repository names match without ASCII case. When two panels linked the same pull request, the oldest record wins
/// (a known timestamp beats a missing timestamp, with panel ID as a deterministic tie-breaker). Panels absent from
/// `visible_agents` are ignored so an away device never receives an ID outside its catalog.
pub(crate) fn attach_panel_ids(
    rows: &mut [PullRequestRow],
    links: &HashMap<String, SessionLinkedPullRequests>,
    visible_agents: &HashSet<&str>,
) {
    if rows.is_empty() || links.is_empty() || visible_agents.is_empty() {
        return;
    }
    let mut owners: HashMap<(String, u64), (i64, &str)> = HashMap::new();
    for (panel_id, panel_links) in links {
        if !visible_agents.contains(panel_id.as_str())
            || validate_sync_id(panel_id, "pull_request_row.panel_id").is_err()
        {
            continue;
        }
        for entry in panel_links.entries() {
            let key = (entry.repository.to_ascii_lowercase(), entry.number);
            let candidate = (entry.linked_at_ms.unwrap_or(i64::MAX), panel_id.as_str());
            owners
                .entry(key)
                .and_modify(|best| {
                    if candidate < *best {
                        *best = candidate;
                    }
                })
                .or_insert(candidate);
        }
    }
    if owners.is_empty() {
        return;
    }
    for row in rows {
        let key = (row.repository.to_ascii_lowercase(), row.number);
        if let Some(&(_, panel_id)) = owners.get(&key) {
            panel_id.clone_into(&mut row.panel_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{PullRequestChecks, PullRequestMerge, PullRequestReview, PullRequestState};

    use super::*;
    use crate::agent_work::LinkedPullRequest;

    fn pr_row(repository: &str, number: u64) -> PullRequestRow {
        PullRequestRow {
            repository: repository.into(),
            number,
            title: format!("Change {number}"),
            head_branch: format!("feat/change-{number}"),
            state: PullRequestState::Open as i32,
            checks: PullRequestChecks::None as i32,
            review: PullRequestReview::None as i32,
            updated_ms: 1_000,
            finished_ms: 0,
            summary: String::new(),
            has_picture: false,
            merge: PullRequestMerge::None as i32,
            panel_id: String::new(),
            reach: 0,
            test_build: String::new(),
        }
    }

    fn links_of(entries: &[(&str, u64, Option<i64>)]) -> SessionLinkedPullRequests {
        let mut set = SessionLinkedPullRequests::default();
        for &(repo, number, linked_at_ms) in entries {
            set.record(LinkedPullRequest {
                repository: repo.into(),
                number,
                linked_at_ms,
            });
        }
        set
    }

    #[test]
    fn sync_pull_requests_node_panel_join_matches_case_insensitively_and_picks_oldest_panel() {
        let mut links = HashMap::new();
        links.insert(
            "panel-newer".into(),
            links_of(&[("example/board", 42, Some(2_000)), ("Example/Other", 7, None)]),
        );
        links.insert(
            "panel-older".into(),
            links_of(&[("EXAMPLE/BOARD", 42, Some(1_000)), ("example/other", 7, Some(5_000))]),
        );

        let visible = HashSet::from(["panel-newer", "panel-older"]);
        let mut rows = vec![
            pr_row("Example/Board", 42),
            pr_row("example/other", 7),
            pr_row("example/board", 99),
        ];
        attach_panel_ids(&mut rows, &links, &visible);

        assert_eq!(rows[0].panel_id, "panel-older");
        assert_eq!(rows[1].panel_id, "panel-older");
        assert!(rows[2].panel_id.is_empty());
    }

    #[test]
    fn sync_pull_requests_node_panel_join_excludes_closed_hidden_and_invalid_panels() {
        let mut links = HashMap::new();
        links.insert("panel-closed".into(), links_of(&[("example/board", 42, Some(100))]));
        links.insert("panel-open".into(), links_of(&[("example/board", 42, Some(500))]));
        links.insert("bad panel id".into(), links_of(&[("example/board", 9, Some(10))]));

        let visible = HashSet::from(["panel-open", "bad panel id"]);
        let mut rows = vec![pr_row("example/board", 42), pr_row("example/board", 9)];
        attach_panel_ids(&mut rows, &links, &visible);

        assert_eq!(rows[0].panel_id, "panel-open");
        assert!(rows[1].panel_id.is_empty());

        // When the last panel closes, no panel ID is returned.
        let mut rows_after_close = vec![pr_row("example/board", 42)];
        attach_panel_ids(&mut rows_after_close, &links, &HashSet::new());
        assert!(rows_after_close[0].panel_id.is_empty());
    }

    #[test]
    fn sync_pull_requests_node_panel_join_accepts_all_published_agents() {
        use crate::sync::{SyncPanelKind, SyncPanelRegistration};

        let mut catalog = SyncNodeCatalog::default();
        let mut links = HashMap::new();
        let mut rows = Vec::new();
        for (number, kind) in (1_u64..).zip([
            SyncPanelKind::Claude,
            SyncPanelKind::Codex,
            SyncPanelKind::Agy,
            SyncPanelKind::Pi,
            SyncPanelKind::Grok,
        ]) {
            let id = format!("panel-{number}");
            catalog
                .panels
                .push(SyncPanelRegistration::new(&id, "ws", "Agent", kind, None));
            links.insert(id, links_of(&[("example/board", number, None)]));
            rows.push(pr_row("example/board", number));
        }
        attach_panel_ids_for_catalog(&mut rows, &links, &catalog, false);
        for row in rows {
            assert_eq!(row.panel_id, format!("panel-{}", row.number));
        }
    }

    #[test]
    fn sync_pull_requests_node_panel_join_uses_catalog_visibility_rules() {
        use horizon_sync_protocol::MAX_SYNC_PANELS_PER_WORKSPACE;

        use crate::sync::{SyncPanelKind, SyncPanelRegistration};

        let mut catalog = SyncNodeCatalog::default();
        // A shell panel in the catalog must not claim a pull request.
        catalog.panels.push(SyncPanelRegistration::new(
            "panel-shell",
            "ws-1",
            "Shell",
            SyncPanelKind::Shell,
            None,
        ));
        // Fill workspace ws-1 to MAX_SYNC_PANELS_PER_WORKSPACE so the trailing agent panel is excluded by catalog rules.
        for idx in 1..MAX_SYNC_PANELS_PER_WORKSPACE {
            catalog.panels.push(SyncPanelRegistration::new(
                &format!("panel-fill-{idx}"),
                "ws-1",
                "Fill",
                SyncPanelKind::Shell,
                None,
            ));
        }
        catalog.panels.push(SyncPanelRegistration::new(
            "panel-overflow",
            "ws-1",
            "Claude overflow",
            SyncPanelKind::Claude,
            None,
        ));
        catalog.panels.push(SyncPanelRegistration::new(
            "panel-visible",
            "ws-2",
            "Claude visible",
            SyncPanelKind::Claude,
            None,
        ));

        let mut links = HashMap::new();
        links.insert("panel-shell".into(), links_of(&[("example/board", 42, Some(10))]));
        links.insert("panel-overflow".into(), links_of(&[("example/board", 42, Some(20))]));
        links.insert("panel-visible".into(), links_of(&[("example/board", 42, Some(30))]));

        let mut rows = vec![pr_row("example/board", 42)];
        attach_panel_ids_for_catalog(&mut rows, &links, &catalog, false);
        assert_eq!(rows[0].panel_id, "panel-visible");
    }
}
