use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_core::machine_watch::{
    MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
};
use horizon_core::{PanelKind, RemoteHostCatalog};

use super::sample_registered_host;
use crate::app::test_support::test_app;

#[test]
fn home_collect_sync_machines_tracks_start_time_and_real_agent_activity_without_flooding() {
    let (_tmp, mut app) = test_app();
    let started_ms: i64 = 1_700_000_000_000;
    let first_obs_ms: i64 = 1_700_003_600_000;
    let transition_ms: i64 = 1_700_003_900_000;
    let exit_ms: i64 = 1_700_004_200_000;

    let mut known_host = sample_registered_host("gpu-box");
    if let Some(facts) = known_host.machine_facts.as_mut() {
        facts.started_at_millis = Some(started_ms);
    }
    let unknown_host = sample_registered_host("gpu-unknown");
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![known_host, unknown_host],
        refreshed_at: None,
    };

    let make_snap = |version: u64, state: Option<WatchedAgentState>| {
        let sessions = state
            .map(|agent_state| {
                vec![WatchedSession {
                    name: "train_1".to_owned(),
                    agent: Some(WatchedAgent {
                        kind: PanelKind::Codex,
                        state: agent_state,
                        label: "ml".to_owned(),
                    }),
                    folder: Some("ml".to_owned()),
                    command: Some("codex".to_owned()),
                }]
            })
            .unwrap_or_default();
        Arc::new(MachineWatchSnapshot {
            version,
            machines: vec![MachineWatchState {
                machine: "gpu-box".to_owned(),
                link: MachineWatchLink::Connected,
                sessions,
            }],
            needs_you: 0,
            done: 0,
        })
    };

    // Restart case: first observation of a running agent is NOT real activity -> 0.
    app.observe_machine_watch_snapshot_at(make_snap(1, Some(WatchedAgentState::Working)), first_obs_ms);
    let t0 = Instant::now();
    let initial_cat = app.next_sync_catalog_at(t0).expect("initial catalog publish");
    let gpu_box = initial_cat
        .machines
        .iter()
        .find(|m| m.name == "gpu-box")
        .expect("gpu-box");
    assert_eq!(gpu_box.started_at_ms, u64::try_from(started_ms).expect("u64"));
    assert_eq!(gpu_box.last_agent_activity_ms, 0);
    let gpu_unknown = initial_cat
        .machines
        .iter()
        .find(|m| m.name == "gpu-unknown")
        .expect("gpu-unknown");
    assert_eq!(gpu_unknown.started_at_ms, 0);
    assert_eq!(gpu_unknown.last_agent_activity_ms, 0);

    // No per-second republish when nothing changes.
    assert!(app.next_sync_catalog_at(t0 + Duration::from_secs(5)).is_none());

    // Real state transition (Working -> Done) records activity and triggers one republish.
    app.observe_machine_watch_snapshot_at(make_snap(2, Some(WatchedAgentState::Done)), transition_ms);
    let after_transition = app
        .next_sync_catalog_at(t0 + Duration::from_secs(6))
        .expect("republish on state transition");
    let gpu_box = after_transition
        .machines
        .iter()
        .find(|m| m.name == "gpu-box")
        .expect("gpu-box");
    assert_eq!(
        gpu_box.last_agent_activity_ms,
        u64::try_from(transition_ms).expect("u64")
    );
    assert!(app.next_sync_catalog_at(t0 + Duration::from_secs(12)).is_none());

    // Agent exit preserves per-machine activity time and republishes the updated time.
    app.observe_machine_watch_snapshot_at(make_snap(3, None), exit_ms);
    let after_exit = app
        .next_sync_catalog_at(t0 + Duration::from_secs(13))
        .expect("republish on agent exit");
    let gpu_box = after_exit
        .machines
        .iter()
        .find(|m| m.name == "gpu-box")
        .expect("gpu-box");
    assert!(gpu_box.sessions.is_empty());
    assert_eq!(gpu_box.last_agent_activity_ms, u64::try_from(exit_ms).expect("u64"));
    assert!(app.next_sync_catalog_at(t0 + Duration::from_secs(20)).is_none());
}
