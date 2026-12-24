//! The only away client loses its connection and comes back through a real hub (`SYNC-184`).

use super::*;

/// Start another connection of the same client. The home loses its last subscriber in between.
fn lose_the_connection(sub: &SyncSubscriber, seed: u64) {
    sub.set_simulated_link(Some(
        SimulatedLinkRequest::new(ProfileName::MidHaul)
            .with_duration(Duration::from_secs(120))
            .with_seed(seed),
    ));
}

fn conversation(sub: &SyncSubscriber) -> RemoteConversationSnapshot {
    sub.remote_conversation("node-home", "pa-1").expect("conversation")
}

#[test]
fn sync_resume_through_the_hub_gives_the_last_client_a_delta_and_no_full() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    let first = "\r\n\u{276f} Check tide-pool tests\r\n\r\n\u{23fa} Running the suite now.\r\n";
    write_and_wait_text(&mut term, first.as_bytes(), "Running the suite now.");
    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));
    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    let before_doc = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());
    let before = conversation(&sub);

    // Nothing changed: the next revision confirms the same document.
    lose_the_connection(&sub, 1);
    let same_doc = wait_doc(&sub, "pa-1", |d| d.revision > before_doc.revision);
    let same = conversation(&sub);
    assert_eq!(same_doc.blocks, before_doc.blocks);
    assert_eq!(same.stream_epoch, before.stream_epoch);
    assert_eq!(same.full_generation, before.full_generation);

    // The agent went on: the reply comes as a delta on the document that the client has.
    lose_the_connection(&sub, 2);
    write_and_wait_text(
        &mut term,
        "\r\n\u{23fa} All tests passed.\r\n".as_bytes(),
        "All tests passed.",
    );
    publisher.notify_output();
    wait_doc(&sub, "pa-1", |d| d.blocks.len() > before_doc.blocks.len());
    let after = conversation(&sub);
    assert_eq!(after.stream_epoch, before.stream_epoch);
    assert_eq!(after.full_generation, before.full_generation);

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

/// The panel leaves the screen of the only away client and comes back (`SYNC-197`).
#[test]
fn sync_a_panel_back_on_screen_shows_its_text_at_once_and_gets_what_it_missed() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    let first = "\r\n\u{276f} Check tide-pool tests\r\n\r\n\u{23fa} Running the suite now.\r\n";
    write_and_wait_text(&mut term, first.as_bytes(), "Running the suite now.");
    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));
    let cache = dir.path().join("sub.sqlite");
    let cfg = fast_sub_cfg(&url, &tok_away, cache, "dev-away", SyncDeviceRole::Full, true);
    let mut sub = SyncSubscriber::start(cfg).expect("sub");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    let before_doc = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());
    let before = conversation(&sub);

    sub.set_conversation_subscriptions(Vec::new());
    assert!(sub.remote_conversation("node-home", "pa-1").is_none());
    std::thread::sleep(ms(200));
    write_and_wait_text(
        &mut term,
        "\r\n\u{23fa} All tests passed.\r\n".as_bytes(),
        "All tests passed.",
    );
    publisher.notify_output();
    std::thread::sleep(ms(200));
    assert!(sub.remote_conversation("node-home", "pa-1").is_none());

    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    assert_eq!(
        conversation(&sub).stream_epoch,
        before.stream_epoch,
        "the old text at once"
    );
    wait_doc(&sub, "pa-1", |d| d.blocks.len() > before_doc.blocks.len());
    let after = conversation(&sub);
    assert!(!after.needs_resync);
    assert_eq!(after.stream_epoch, before.stream_epoch);
    assert_ne!(
        after.full_generation, before.full_generation,
        "the answer is a new baseline"
    );

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}
