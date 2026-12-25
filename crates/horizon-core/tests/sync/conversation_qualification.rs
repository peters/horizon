use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};
use horizon_conversation::{
    AgentKind, Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, Question, QuestionFocus,
    QuestionOption, StatusLine, changed_blocks, document,
};
use horizon_core::sync::{
    DeltaApplyOutcome, ProfileName, RemoteConversationState, RemoteConversationStatus, SyncDeviceRole,
    SyncInputOutcome, SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration, SyncPublisher,
    SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{ConversationScrollTracker, Terminal, TerminalSpawnOptions, extract_grid_snapshot};
use horizon_hub::{HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_netsim::{LinkProxy, ProxyConfig};
use horizon_sync_protocol::{
    ClientInputPayload, ConversationFallbackReason, DEFAULT_INPUT_TTL_MS, conversation_delta_from_diff,
    conversation_full_chunks_from_document,
};
use tempfile::tempdir;

const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

fn panel_ref(panel_id: &str) -> SyncPanelRef {
    SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: panel_id.into(),
    }
}

fn test_hub_config(db: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::loopback_default(db);
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg
}

fn spawn_cat_terminal(dir: &Path) -> Terminal {
    let mut term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; printf '__READY__\\r\\n'; exec cat".into()],
        cwd: Some(dir.to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 4_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn terminal");
    let handle = term.sync_handle();
    let deadline = Instant::now() + ms(4_000);
    while Instant::now() < deadline {
        let _ = term.process_events();
        if handle.contains_output_text("__READY__") {
            let _ = term.process_events();
            return term;
        }
        sleep(ms(5));
    }
    panic!("cat terminal never became ready");
}

fn write_and_wait_text(term: &mut Terminal, bytes: &[u8], needle: &str) {
    term.write_input(bytes);
    let handle = term.sync_handle();
    let deadline = Instant::now() + ms(6_000);
    while Instant::now() < deadline {
        let _ = term.process_events();
        if handle.contains_output_text(needle) {
            sleep(ms(10));
            let _ = term.process_events();
            return;
        }
        sleep(ms(5));
    }
    panic!("terminal never received expected text {needle:?}");
}

fn home_doc_for(
    term: &Terminal,
    kind: AgentKind,
    tracker: &mut ConversationScrollTracker,
    prev: Option<&ConversationDocument>,
) -> ConversationDocument {
    let snap = extract_grid_snapshot(term, tracker);
    let lines = snap.into_terminal_lines();
    document::build(kind, &lines, prev)
}

fn doc_with_revision(doc: &ConversationDocument, revision: u64) -> ConversationDocument {
    ConversationDocument {
        revision,
        ..doc.clone()
    }
}

fn catalog_for(panels: Vec<(&str, SyncPanelKind, &Terminal)>) -> SyncNodeCatalog {
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd, ws.color_idx) = ("ws-1".into(), "Main".into(), "/home/demo".into(), 1);
    let regs = panels
        .into_iter()
        .map(|(pid, kind, term)| {
            let mut pn = SyncPanelRegistration::new(pid, "ws-1", pid, kind, Some(term.sync_handle()));
            pn.summary.title = pid.into();
            pn
        })
        .collect();
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: regs,
        ..SyncNodeCatalog::default()
    }
}

fn fast_pub_cfg(url: &str, token: &str) -> SyncPublisherConfig {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-home", "node-home", "Home");
    (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (ms(15), ms(40), ms(200));
    cfg.enable_conversation_sync = true;
    cfg
}

fn fast_sub_cfg(url: &str, token: &str, db: std::path::PathBuf, dev_id: &str) -> SyncSubscriberConfig {
    let mut cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::bearer(token),
        db,
        dev_id,
        dev_id,
        SyncDeviceRole::Full,
    );
    (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (ms(15), ms(40), ms(200));
    cfg.enable_conversation_sync = true;
    cfg
}

fn issue_tok(hub: &HubHandle, id: &str, node: &str) -> String {
    hub.with_store(|s| s.issue_device(id, id, SyncDeviceRole::Full, node, unix_now_ms()))
        .expect("issue")
        .bearer_token
        .to_string()
}

fn wait_until<T>(timeout: Duration, desc: &str, mut pred: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(val) = pred() {
            return val;
        }
        sleep(ms(10));
    }
    panic!("condition not met within {timeout:?}: {desc}");
}

fn wait_board_panel(sub: &SyncSubscriber, panel_id: &str) {
    wait_until(Duration::from_secs(10), "board panel", || {
        let b = sub.board_summary()?;
        b.panels.iter().any(|p| p.panel_id == panel_id).then_some(())
    });
}

fn wait_doc(
    sub: &SyncSubscriber,
    panel_id: &str,
    timeout: Duration,
    mut pred: impl FnMut(&ConversationDocument) -> bool,
) -> Arc<ConversationDocument> {
    wait_until(timeout, "remote conversation doc", || {
        let snap = sub.remote_conversation("node-home", panel_id)?;
        match snap.status {
            RemoteConversationStatus::Document(doc) if pred(&doc) => Some(doc),
            _ => None,
        }
    })
}

fn synthetic_history(turns: usize) -> (String, String) {
    let mut out = String::with_capacity(turns * 256);
    for t in 0..turns {
        let _ = write!(
            out,
            "\r\n\u{276f} Prompt {t}: check tide-pool invariant {t}\r\n\r\n\u{23fa} Answer {t}: verified tide-pool module {t}.\r\n"
        );
    }
    let marker = format!("Answer {}: verified tide-pool module {}.", turns - 1, turns - 1);
    (out, marker)
}

fn text_block(id: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

fn doc_with(rev: u64, blocks: Vec<Block>, status: Option<&str>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: status.map(|t| StatusLine { text: t.to_owned() }),
        revision: rev,
        ..ConversationDocument::default()
    }
}

#[test]
fn conversation_qualification_across_clean_weak_cell_train_and_geo_satellite() {
    let dir = tempdir().expect("tempdir");
    let (history, tail_marker) = synthetic_history(24);

    for (idx, profile_name) in [
        ProfileName::Clean,
        ProfileName::WeakCell,
        ProfileName::Train,
        ProfileName::GeoSatellite,
    ]
    .into_iter()
    .enumerate()
    {
        let label = profile_name.as_str();
        let mut term = spawn_cat_terminal(dir.path());
        write_and_wait_text(&mut term, history.as_bytes(), &tail_marker);
        let mut tracker = ConversationScrollTracker::default();
        let expected_init = home_doc_for(&term, AgentKind::Claude, &mut tracker, None);

        let hub = start_hub(&test_hub_config(dir.path().join(format!("hub-{label}.sqlite")))).expect("hub");
        let proxy_cfg = ProxyConfig::for_target(hub.local_addr(), profile_name.profile())
            .with_seed(100 + idx as u64)
            .with_gap(None);
        let proxy = LinkProxy::start(proxy_cfg).expect("proxy");
        let hub_url = format!("ws://{}/sync", hub.local_addr());
        let sub_url = format!("ws://{}/sync", proxy.local_addr());
        let tok_home = issue_tok(&hub, "dev-home", "node-home");
        let tok_away = issue_tok(&hub, "dev-away", "");

        let mut publisher = SyncPublisher::start(fast_pub_cfg(&hub_url, &tok_home)).expect("pub");
        publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));
        let mut sub = SyncSubscriber::start(fast_sub_cfg(
            &sub_url,
            &tok_away,
            dir.path().join(format!("sub-{label}.sqlite")),
            "dev-away",
        ))
        .expect("sub");

        wait_board_panel(&sub, "pa-1");
        sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
        let away_init = wait_doc(&sub, "pa-1", Duration::from_secs(12), |d| {
            doc_with_revision(d, 0) == doc_with_revision(&expected_init, 0)
        });
        assert_eq!(
            doc_with_revision(&away_init, 0),
            doc_with_revision(&expected_init, 0),
            "{label}: initial subscribe document must match home"
        );

        // Stream a new turn and send an away message, verifying exact convergence.
        let marker = format!("QUAL-STREAM-{label}");
        write_and_wait_text(&mut term, format!("\r\n\u{23fa} {marker}\r\n").as_bytes(), &marker);
        publisher.notify_output();

        let in_marker = format!("QUAL-INPUT-{label}");
        let seq = sub
            .enqueue_input(
                "node-home",
                "pa-1",
                ClientInputPayload::RawBytes(format!("\r\n\u{276f} {in_marker}\r\n").into_bytes()),
                DEFAULT_INPUT_TTL_MS,
            )
            .expect("enqueue input");

        wait_until(Duration::from_secs(10), "away input delivered", || {
            sub.input_records()
                .iter()
                .any(|r| r.input_seq == seq && r.outcome == Some(SyncInputOutcome::Delivered))
                .then_some(())
        });

        let handle = term.sync_handle();
        wait_until(Duration::from_secs(6), "home pty echoed input", || {
            let _ = term.process_events();
            handle.contains_output_text(&in_marker).then_some(())
        });
        publisher.notify_output();

        let expected_final = home_doc_for(&term, AgentKind::Claude, &mut tracker, Some(&expected_init));
        let away_final = wait_doc(&sub, "pa-1", Duration::from_secs(12), |d| {
            doc_with_revision(d, 0) == doc_with_revision(&expected_final, 0)
        });
        assert_eq!(
            doc_with_revision(&away_final, 0),
            doc_with_revision(&expected_final, 0),
            "{label}: final document after streaming and input must equal home"
        );

        // Verify stop interrupt (`Esc`) also delivers cleanly without loss.
        let stop_seq = sub
            .enqueue_input(
                "node-home",
                "pa-1",
                ClientInputPayload::RawBytes(b"\x1b".to_vec()),
                DEFAULT_INPUT_TTL_MS,
            )
            .expect("enqueue stop");
        wait_until(Duration::from_secs(10), "stop interrupt delivered", || {
            sub.input_records()
                .iter()
                .any(|r| r.input_seq == stop_seq && r.outcome == Some(SyncInputOutcome::Delivered))
                .then_some(())
        });

        assert!(sub.shutdown(ms(2_000)));
        assert!(publisher.shutdown(ms(2_000)));
        assert!(term.shutdown_with_timeout(ms(2_000)));
    }
}

#[test]
fn conversation_qualification_two_subscribers_isolation_and_many_panels() {
    let dir = tempdir().expect("tempdir");
    let mut terms: Vec<Terminal> = (0..4).map(|_| spawn_cat_terminal(dir.path())).collect();
    let mut trackers: Vec<ConversationScrollTracker> = (0..4).map(|_| ConversationScrollTracker::default()).collect();
    for (idx, term) in terms.iter_mut().enumerate() {
        let marker = format!("PANEL-{idx}-INIT");
        write_and_wait_text(
            term,
            format!("\r\n\u{276f} Start panel {idx}\r\n\r\n\u{23fa} {marker}\r\n").as_bytes(),
            &marker,
        );
    }

    let hub = start_hub(&test_hub_config(dir.path().join("hub-iso.sqlite"))).expect("hub");
    let slow_proxy =
        LinkProxy::start(ProxyConfig::for_target(hub.local_addr(), ProfileName::WeakCell.profile()).with_seed(77))
            .expect("slow proxy");
    let hub_url = format!("ws://{}/sync", hub.local_addr());
    let slow_url = format!("ws://{}/sync", slow_proxy.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", "node-home");
    let tok_fast = issue_tok(&hub, "dev-fast", "");
    let tok_slow = issue_tok(&hub, "dev-slow", "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&hub_url, &tok_home)).expect("pub");
    let panel_ids = ["pa-0", "pa-1", "pa-2", "pa-3"];
    publisher.set_catalog(catalog_for(
        panel_ids
            .iter()
            .zip(terms.iter())
            .map(|(&pid, t)| (pid, SyncPanelKind::Claude, t))
            .collect(),
    ));

    let mut sub_fast = SyncSubscriber::start(fast_sub_cfg(
        &hub_url,
        &tok_fast,
        dir.path().join("sub-fast.sqlite"),
        "dev-fast",
    ))
    .expect("sub fast");
    let mut sub_slow = SyncSubscriber::start(fast_sub_cfg(
        &slow_url,
        &tok_slow,
        dir.path().join("sub-slow.sqlite"),
        "dev-slow",
    ))
    .expect("sub slow");

    let refs: Vec<SyncPanelRef> = panel_ids.iter().map(|p| panel_ref(p)).collect();
    for pid in panel_ids {
        wait_board_panel(&sub_fast, pid);
        wait_board_panel(&sub_slow, pid);
    }
    sub_fast.set_conversation_subscriptions(refs.clone());
    sub_slow.set_conversation_subscriptions(refs);

    for pid in panel_ids {
        let _ = wait_doc(&sub_fast, pid, Duration::from_secs(6), |d| !d.blocks.is_empty());
        let _ = wait_doc(&sub_slow, pid, Duration::from_secs(12), |d| !d.blocks.is_empty());
    }

    // Put the slow away subscriber into a blackout while all 4 panels publish updates;
    // the fast subscriber must keep receiving updates quickly and unaffected.
    slow_proxy.set_blackout(true);
    let t_fast = Instant::now();
    for (idx, term) in terms.iter_mut().enumerate() {
        let marker = format!("PANEL-{idx}-LIVE-DURING-BLACKOUT");
        write_and_wait_text(term, format!("\r\n\u{23fa} {marker}\r\n").as_bytes(), &marker);
    }
    publisher.notify_output();

    let mut expected_docs = Vec::new();
    for (idx, (pid, term)) in panel_ids.iter().zip(terms.iter()).enumerate() {
        let expected = home_doc_for(term, AgentKind::Claude, &mut trackers[idx], None);
        let away = wait_doc(&sub_fast, pid, Duration::from_secs(4), |d| {
            doc_with_revision(d, 0) == doc_with_revision(&expected, 0)
        });
        assert_eq!(doc_with_revision(&away, 0), doc_with_revision(&expected, 0));
        expected_docs.push(expected);
    }
    assert!(
        t_fast.elapsed() < Duration::from_secs(3),
        "fast subscriber must not be slowed by a blacked-out away device (took {:?})",
        t_fast.elapsed()
    );

    // Lift the blackout on the slow subscriber: every panel must converge to exact home equality.
    slow_proxy.set_blackout(false);
    for (pid, expected) in panel_ids.iter().zip(expected_docs.iter()) {
        let away = wait_doc(&sub_slow, pid, Duration::from_secs(15), |d| {
            doc_with_revision(d, 0) == doc_with_revision(expected, 0)
        });
        assert_eq!(
            doc_with_revision(&away, 0),
            doc_with_revision(expected, 0),
            "{pid}: slow subscriber must converge to exact home document after blackout"
        );
    }

    assert!(sub_fast.shutdown(ms(2_000)));
    assert!(sub_slow.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    for mut term in terms {
        assert!(term.shutdown_with_timeout(ms(2_000)));
    }
}

#[test]
fn conversation_qualification_reordering_duplication_and_question_card_state() {
    // 1. Out-of-order chunks, duplicate chunks, duplicate deltas, and cross-epoch frames
    //    must never corrupt state or duplicate blocks.
    let mut rx = RemoteConversationState::new();
    let doc1 = doc_with(
        1,
        vec![text_block(1, "turn 1"), text_block(2, "turn 2")],
        Some("Working"),
    );
    let full1 = conversation_full_chunks_from_document("node-home", "pa-1", 0, 500, &doc1).expect("full1");
    assert!(rx.apply_full(full1[0].clone()).expect("apply full1"));
    assert_eq!(rx.document().as_deref(), Some(&doc1));

    // Duplicate full of the SAME epoch and revision is silently dropped.
    assert!(!rx.apply_full(full1[0].clone()).expect("dup full1"));
    assert!(!rx.needs_resync());

    // Open a question card on revision 2, then close it on revision 3.
    let q_block = Block {
        id: BlockId::new(3),
        body: BlockBody::Question(Question {
            title: "Tide zone".into(),
            prompt: Some("Which zone should we survey?".into()),
            options: vec![
                QuestionOption {
                    label: "High".into(),
                    description: None,
                    selected: false,
                },
                QuestionOption {
                    label: "Low".into(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        }),
    };
    let doc2 = doc_with(
        2,
        vec![text_block(1, "turn 1"), text_block(2, "turn 2"), q_block],
        Some("Waiting"),
    );
    let diff12 = changed_blocks(&doc1, &doc2);
    let delta12 = conversation_delta_from_diff("node-home", "pa-1", 0, 500, &doc1, &doc2, &diff12)
        .expect("d12")
        .expect("fits");

    let doc3 = doc_with(
        3,
        vec![
            text_block(1, "turn 1"),
            text_block(2, "turn 2"),
            text_block(4, "Answered: High."),
        ],
        None,
    );
    let diff23 = changed_blocks(&doc2, &doc3);
    let delta23 = conversation_delta_from_diff("node-home", "pa-1", 0, 500, &doc2, &doc3, &diff23)
        .expect("d23")
        .expect("fits");

    // Reordered delta23 arriving BEFORE delta12 triggers NeedsResync without corrupting doc1.
    assert_eq!(
        rx.apply_delta(delta23.clone()),
        Ok(DeltaApplyOutcome::NeedsResync {
            stream_epoch: 500,
            last_revision: 1,
        })
    );
    assert_eq!(rx.document().as_deref(), Some(&doc1));

    // Applying delta12 then duplicate delta12 then delta23 then duplicate delta23 converges cleanly.
    assert_eq!(rx.apply_delta(delta12.clone()), Ok(DeltaApplyOutcome::Applied));
    assert_eq!(rx.apply_delta(delta12), Ok(DeltaApplyOutcome::Duplicate));
    assert_eq!(rx.apply_delta(delta23.clone()), Ok(DeltaApplyOutcome::Applied));
    assert_eq!(rx.apply_delta(delta23), Ok(DeltaApplyOutcome::Duplicate));
    assert_eq!(rx.document().as_deref(), Some(&doc3));
    assert!(!rx.needs_resync());

    // 2. Fallback (e.g. permission prompt opened) clears epoch; resync with same epoch resumes cleanly.
    rx.apply_fallback(ConversationFallbackReason::Unavailable);
    assert_eq!(rx.fallback_reason(), Some(ConversationFallbackReason::Unavailable));

    let doc4 = doc_with(4, vec![text_block(1, "turn 1"), text_block(5, "after prompt")], None);
    let full4 = conversation_full_chunks_from_document("node-home", "pa-1", 0, 500, &doc4).expect("full4");
    assert!(rx.apply_full(full4[0].clone()).expect("resume full4"));
    assert_eq!(rx.document().as_deref(), Some(&doc4));

    // 3. Simulated 30 s and 5 min blackout recovery: after a new epoch full arrives (e.g. home restart
    //    during a 5 min outage), lower revision 1 in epoch 600 is accepted and equals home.
    let doc_after_5m = doc_with(1, vec![text_block(1, "fresh after 5 min outage")], None);
    let full_5m = conversation_full_chunks_from_document("node-home", "pa-1", 0, 600, &doc_after_5m).expect("full5m");
    assert!(rx.apply_full(full_5m[0].clone()).expect("apply 5m full"));
    assert_eq!(rx.stream_epoch(), 600);
    assert_eq!(rx.document().as_deref(), Some(&doc_after_5m));
}

#[test]
fn conversation_qualification_permission_prompt_refuses_delayed_composer_paste_over_weak_cell() {
    let dir = tempdir().expect("tempdir");
    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        concat!(
            "\r\n\u{276f} Run build\r\n\r\n",
            "\u{23fa} Preparing command.\r\n",
            "────────────────────────────────────────────────────\r\n",
            " Bash command\r\n",
            "\r\n",
            "  cargo test --workspace\r\n",
            "\r\n",
            " Do you want to proceed?\r\n",
            "\u{276f} 1. Yes\r\n",
            "  2. No\r\n",
        )
        .as_bytes(),
        "2. No",
    );

    let hub = start_hub(&test_hub_config(dir.path().join("hub-perm.sqlite"))).expect("hub");
    let proxy =
        LinkProxy::start(ProxyConfig::for_target(hub.local_addr(), ProfileName::WeakCell.profile()).with_seed(91))
            .expect("proxy");
    let hub_url = format!("ws://{}/sync", hub.local_addr());
    let sub_url = format!("ws://{}/sync", proxy.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&hub_url, &tok_home)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));
    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &sub_url,
        &tok_away,
        dir.path().join("sub-perm.sqlite"),
        "dev-away",
    ))
    .expect("sub");

    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    wait_until(Duration::from_secs(10), "permission fallback", || {
        let snap = sub.remote_conversation("node-home", "pa-1")?;
        (snap.status == RemoteConversationStatus::Fallback(ConversationFallbackReason::Unavailable)).then_some(())
    });

    // A bracketed paste composer submit arriving over weak-cell while the permission prompt is open
    // must be refused with zero PTY bytes, while option key `1` passes through.
    let mut paste_bytes = Vec::new();
    paste_bytes.extend_from_slice(BRACKETED_PASTE_START);
    paste_bytes.extend_from_slice(b"DELAYED-COMPOSER-TEXT");
    paste_bytes.extend_from_slice(BRACKETED_PASTE_END);
    let paste_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(paste_bytes),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("paste");
    let enter_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("enter");

    wait_until(Duration::from_secs(10), "refused paste and paired enter", || {
        let recs = sub.input_records();
        let r1 = recs
            .iter()
            .any(|r| r.input_seq == paste_seq && r.outcome == Some(SyncInputOutcome::Refused));
        let r2 = recs
            .iter()
            .any(|r| r.input_seq == enter_seq && r.outcome == Some(SyncInputOutcome::Refused));
        (r1 && r2).then_some(())
    });

    let _ = term.process_events();
    assert!(
        !term.sync_handle().contains_output_text("DELAYED-COMPOSER-TEXT"),
        "refused composer submit must write zero bytes to home PTY"
    );

    // Explicit option digit `1` still passes through on the home PTY.
    let opt_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(b"1".to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("option 1");
    wait_until(Duration::from_secs(10), "option key delivered", || {
        sub.input_records()
            .iter()
            .any(|r| r.input_seq == opt_seq && r.outcome == Some(SyncInputOutcome::Delivered))
            .then_some(())
    });

    assert!(sub.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    assert!(term.shutdown_with_timeout(ms(2_000)));
}
