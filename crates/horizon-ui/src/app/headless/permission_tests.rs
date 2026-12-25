//! A home without a window closes an answered permission prompt.
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use horizon_core::{Attention, Config, RuntimeState, StartupDecision};

use super::tests::private_home;
use super::{HeadlessHomeOptions, HeadlessHomeRunner};
use crate::app::attention::permission_tests::{LIMIT, agent, approve, request_permission};
use crate::app::session_pickup::SessionPickup;

/// Ticks until the panel has `attention`. No timer of the loop helps, so each tick needs a wake.
fn tick_until(runner: &mut HeadlessHomeRunner, local: &str, attention: Attention) {
    let started = Instant::now();
    while runner.app().panel_attention(local) != attention
        || (attention == Attention::NeedsYou && runner.app().attention.board().open_menu(local).is_none())
    {
        assert!(started.elapsed() < LIMIT, "the panel never showed {attention:?}");
        let outcome = runner.step_tick();
        runner.wait_for_next_tick(outcome, &AtomicBool::new(false));
    }
}

#[test]
fn a_home_without_a_window_closes_an_answered_prompt() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (_, store, config_path) = private_home(&temp);
    let mut runner = HeadlessHomeRunner::with_startup(
        &Config::default(),
        config_path,
        store,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
        HeadlessHomeOptions {
            active_tick_interval: LIMIT + Duration::from_secs(1),
            idle_tick_interval: LIMIT + Duration::from_secs(1),
            manifest_root: Some(temp.path().join("manifests")),
            ..HeadlessHomeOptions::default()
        },
    )
    .expect("runner");
    runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));
    while !runner.step_tick().is_startup_complete() {
        std::thread::sleep(Duration::from_millis(5));
    }

    let directory = temp.path().join("agent");
    std::fs::create_dir(&directory).expect("directory");
    let panel = agent(runner.app_mut(), &directory);
    let local = request_permission(runner.app_mut(), &directory, panel);
    tick_until(&mut runner, &local, Attention::NeedsYou);
    approve(runner.app_mut(), &directory);
    tick_until(&mut runner, &local, Attention::Working);
    runner.shutdown();
}
