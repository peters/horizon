use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use horizon_core::agent_work::{LinkedPullRequest, SessionLinkedPullRequests};
use horizon_core::sync::{SyncPublisher, SyncPublisherConfig};

use super::super::{CtrlEvent, stop_old_pair};
use crate::app::test_support::test_app;

fn stub_publisher(device_id: &str) -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(
        "ws://127.0.0.1:9/sync",
        "tok_0123456789abcdef0123456789abcdef",
        device_id,
        "node-pr-test",
        "Test Home",
    );
    cfg.read_agent_models = false;
    SyncPublisher::start(cfg).expect("start stub publisher")
}

fn sample_links(number: u64) -> HashMap<String, SessionLinkedPullRequests> {
    let mut links = SessionLinkedPullRequests::default();
    links.record(LinkedPullRequest {
        repository: "example/board".into(),
        number,
        linked_at_ms: Some(1_000),
    });
    HashMap::from([("panel-claude".to_owned(), links)])
}

#[test]
fn replacing_standalone_publisher_pushes_existing_pr_links_to_new_publisher() {
    let (_tmp, mut app) = test_app();
    let expected = sample_links(42);
    app.attention.set_linked_pull_requests_for_test(expected.clone());

    let (evt_tx, evt_rx) = mpsc::channel();
    app.sync.worker.1 = Some(evt_rx);
    let generation = app.sync.cfg_gen.2;

    evt_tx
        .send(CtrlEvent::Configured(
            generation,
            (Some(stub_publisher("dev-1")), None),
            true,
            None,
            None,
        ))
        .expect("send initial Configured");
    app.sync.drain_events();
    app.sync_standalone_publisher(false);
    let first_snap = app
        .sync
        .pub_sub
        .0
        .as_ref()
        .expect("first publisher")
        .linked_pull_requests_snapshot();
    assert_eq!(*first_snap, expected);

    // Replace the standalone publisher through Configured while the attention Arc is unchanged.
    let old = app.sync.pub_sub.0.take();
    evt_tx
        .send(CtrlEvent::Configured(
            generation,
            (Some(stub_publisher("dev-2")), None),
            true,
            None,
            None,
        ))
        .expect("send replacement Configured");
    app.sync.drain_events();
    app.sync_standalone_publisher(false);
    let second_snap = app
        .sync
        .pub_sub
        .0
        .as_ref()
        .expect("second publisher")
        .linked_pull_requests_snapshot();
    assert_eq!(*second_snap, expected);
    stop_old_pair((old, None));

    // Also verify TokenSaved and FallbackPublisherStarted reset the marker when installing.
    let old = app.sync.pub_sub.0.take();
    evt_tx
        .send(CtrlEvent::TokenSaved(generation, Some(stub_publisher("dev-3")), None))
        .expect("send TokenSaved");
    app.sync.drain_events();
    app.sync_standalone_publisher(false);
    assert_eq!(
        *app.sync
            .pub_sub
            .0
            .as_ref()
            .expect("token publisher")
            .linked_pull_requests_snapshot(),
        expected
    );
    stop_old_pair((old, None));

    let old = app.sync.pub_sub.0.take();
    evt_tx
        .send(CtrlEvent::FallbackPublisherStarted(
            generation,
            Some(stub_publisher("dev-4")),
            None,
        ))
        .expect("send FallbackPublisherStarted");
    app.sync.drain_events();
    app.sync_standalone_publisher(false);
    assert_eq!(
        *app.sync
            .pub_sub
            .0
            .as_ref()
            .expect("fallback publisher")
            .linked_pull_requests_snapshot(),
        expected
    );
    stop_old_pair((old, None));

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}
